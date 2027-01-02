use super::*;

fn is_parallel_safe_tool(name: &str) -> bool {
    matches!(
        name,
        "read" | "grep" | "find" | "ls" | "ask_user" | "mcp_get_prompt"
    )
}

impl AgentSession {
    pub async fn submit(
        self: &Arc<Self>,
        raw_text: String,
        mut images: Vec<ContentBlock>,
        behavior: Option<StreamingBehavior>,
    ) -> Result<String, String> {
        let (text, extra_images) = self.resolve_input(&raw_text).await?;
        images.extend(extra_images);
        let prompt = QueuedPrompt::new(text, images);
        loop {
            let dispatch = self.dispatch_lock.lock().await;
            if self.is_streaming.load(Ordering::SeqCst) {
                return match behavior {
                    Some(StreamingBehavior::Steer) => {
                        self.try_push_steering_locked(prompt)
                            .await
                            .map_err(|_| self.queue_full_error())?;
                        Ok("queued".into())
                    }
                    Some(StreamingBehavior::FollowUp) => {
                        self.try_push_follow_up_locked(prompt)
                            .await
                            .map_err(|_| self.queue_full_error())?;
                        Ok("queued".into())
                    }
                    None => Err(
                        "Agent is streaming. Use streamingBehavior: \"steer\" or \"followUp\"."
                            .into(),
                    ),
                };
            }
            if self.is_compacting.load(Ordering::SeqCst) {
                drop(dispatch);
                let notified = self.idle_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.is_compacting.load(Ordering::SeqCst) {
                    notified.await;
                }
                continue;
            }
            if self
                .is_streaming
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                let cancel = self.install_run_cancel_token();
                let clone = self.clone();
                tokio::spawn(async move {
                    clone.run_loop_with_prompt(Some(prompt), Some(cancel)).await;
                });
                return Ok("started".into());
            }
        }
    }

    /// Control-plane send with explicit target-state semantics:
    /// - auto: idle->prompt, streaming->steer, compacting->wait for compaction then start
    /// - prompt: refuse streaming, wait for compaction
    /// - steer/follow_up: refuse when not streaming (never strand a queued prompt)
    pub async fn send_with_mode(
        self: &Arc<Self>,
        prompt: QueuedPrompt,
        mode: PromptSendMode,
    ) -> Result<PromptSendOutcome, String> {
        let _dispatch = self.dispatch_lock.lock().await;
        let streaming = self.is_streaming();
        let compacting = self.is_compacting.load(Ordering::SeqCst);
        if streaming {
            return match mode {
                PromptSendMode::Auto | PromptSendMode::Steer => {
                    self.try_push_steering_locked(prompt).await?;
                    Ok(PromptSendOutcome::Steered)
                }
                PromptSendMode::FollowUp => {
                    self.try_push_follow_up_locked(prompt).await?;
                    Ok(PromptSendOutcome::Queued)
                }
                PromptSendMode::Prompt => Err("already_streaming".into()),
            };
        }
        match mode {
            PromptSendMode::Steer | PromptSendMode::FollowUp => Err("not_streaming".into()),
            PromptSendMode::Prompt | PromptSendMode::Auto => {
                if compacting {
                    self.try_push_follow_up_locked(prompt).await?;
                    return Ok(PromptSendOutcome::WaitingCompaction);
                }
                if self
                    .is_streaming
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return Err("already_streaming".into());
                }
                let cancel = self.install_run_cancel_token();
                let clone = self.clone();
                tokio::spawn(async move {
                    clone.run_loop_with_prompt(Some(prompt), Some(cancel)).await;
                });
                Ok(PromptSendOutcome::Started)
            }
        }
    }

    /// Atomically start a prompt only when the target is live and idle.
    /// Used by `session_ask` and durable request dispatch.
    pub async fn try_start_if_idle(self: &Arc<Self>, prompt: QueuedPrompt) -> Result<(), String> {
        let _dispatch = self.dispatch_lock.lock().await;
        if self.is_streaming() {
            return Err("busy_streaming".into());
        }
        if self.is_compacting.load(Ordering::SeqCst) {
            return Err("busy_compacting".into());
        }
        if self
            .is_streaming
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("busy_streaming".into());
        }
        let cancel = self.install_run_cancel_token();
        let clone = self.clone();
        tokio::spawn(async move {
            clone.run_loop_with_prompt(Some(prompt), Some(cancel)).await;
        });
        Ok(())
    }

    /// Run a prompt to completion and return the generated messages.
    pub async fn prompt(
        self: &Arc<Self>,
        raw_text: String,
        images: Vec<ContentBlock>,
    ) -> PromptRunResult {
        let (text, extra_images) = match self.resolve_input(&raw_text).await {
            Ok(v) => v,
            Err(e) => {
                let model = self.model.read().await.clone();
                return PromptRunResult {
                    messages: Vec::new(),
                    last_assistant: Some(dipi_ai::types::AssistantMessage::error(
                        &model,
                        e.clone(),
                    )),
                    aborted: false,
                    error: Some(e),
                };
            }
        };
        let mut images = images;
        images.extend(extra_images);
        let prompt = QueuedPrompt::new(text, images);
        let run_cancel;
        loop {
            let dispatch = self.dispatch_lock.lock().await;
            if self.is_compacting.load(Ordering::SeqCst) {
                drop(dispatch);
                let notified = self.idle_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.is_compacting.load(Ordering::SeqCst) {
                    notified.await;
                }
                continue;
            }
            if self
                .is_streaming
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                run_cancel = self.install_run_cancel_token();
                drop(dispatch);
                break;
            }
            if self
                .try_push_follow_up_locked(prompt.clone())
                .await
                .is_err()
            {
                let model = self.model.read().await.clone();
                let err = self.queue_full_error();
                return PromptRunResult {
                    messages: Vec::new(),
                    last_assistant: Some(dipi_ai::types::AssistantMessage::error(
                        &model,
                        err.clone(),
                    )),
                    aborted: false,
                    error: Some(err),
                };
            }
            drop(dispatch);
            self.wait_until_idle().await;
            return PromptRunResult::default();
        }
        self.run_loop_with_prompt(Some(prompt), Some(run_cancel))
            .await
    }

    /// Signal cancellation to the active run/compaction/bash tool without
    /// waiting for it to settle. Callers that need quiescence await
    /// [`AgentSession::wait_until_idle`] or use [`AgentSession::abort`].
    pub fn signal_abort(&self) {
        if let Some(token) = self.abort_slot.lock().unwrap().clone() {
            token.cancel();
        }
        if let Some(token) = self.compaction_abort_slot.lock().unwrap().clone() {
            token.cancel();
        }
        for token in self.bash_abort_tokens.lock().unwrap().values() {
            token.cancel();
        }
        if let Some(token) = self.abort_retry_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    /// Cancel only the active turn (including its tools/retry); no-op when
    /// no turn is running. Unlike compaction scope this never relies on a
    /// shared all-cancel behavior.
    pub fn signal_turn_abort(&self) {
        if !self.is_streaming() {
            return;
        }
        if let Some(token) = self.abort_slot.lock().unwrap().clone() {
            token.cancel();
        }
        for token in self.bash_abort_tokens.lock().unwrap().values() {
            token.cancel();
        }
        if let Some(token) = self.abort_retry_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    /// Cancel only a running compaction; leaves a normal turn running.
    pub fn signal_compaction_abort(&self) {
        if !self.is_compacting.load(Ordering::SeqCst) {
            return;
        }
        if let Some(token) = self.compaction_abort_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    pub async fn abort(&self) {
        self.signal_abort();
        // Wait for the active run (or compaction) to settle. Register the
        // waiter before re-checking so a concurrent completion cannot be lost.
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_streaming() && !self.is_compacting.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }

    pub fn abort_retry(&self) {
        if let Some(token) = self.abort_retry_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    /// Discard queued prompts before stopping the active turn so session
    /// replacement does not first drain and execute queued continuations.
    pub(crate) async fn discard_queue_and_abort(&self) {
        let _ = self.clear_queue().await;
        self.abort().await;
        let _ = self.clear_queue().await;
    }

    /// Install a fresh cancel token for a run while the caller still holds the
    /// dispatch lock so an abort arriving immediately after acceptance is not lost.
    pub(crate) fn install_run_cancel_token(&self) -> dipi_ai::CancelToken {
        let cancel = dipi_ai::CancelToken::new();
        *self.abort_slot.lock().unwrap() = Some(cancel.clone());
        cancel
    }

    pub(crate) async fn run_loop_with_prompt(
        &self,
        initial_prompt: Option<QueuedPrompt>,
        cancel: Option<dipi_ai::CancelToken>,
    ) -> PromptRunResult {
        let cancel = cancel.unwrap_or_else(|| self.install_run_cancel_token());
        self.run_loop_with_prompts(initial_prompt.into_iter().collect(), cancel)
            .await
    }

    pub(crate) async fn run_loop_with_prompts(
        &self,
        initial_prompts: Vec<QueuedPrompt>,
        cancel: dipi_ai::CancelToken,
    ) -> PromptRunResult {
        let mut cancel = cancel;
        *self.abort_slot.lock().unwrap() = Some(cancel.clone());
        let mut result = PromptRunResult::default();
        let mut new_messages: Vec<AgentMessage> = Vec::new();
        if let Ok(mut last) = self.last_run.lock() {
            *last = LastRunSummary::default();
        }
        let run_request_id = initial_prompts.iter().find_map(|prompt| {
            prompt
                .origin
                .as_ref()
                .and_then(|origin| origin.request_id.clone())
        });
        let mut initial_prompts = Some(initial_prompts);
        let run_aborted = Arc::new(AtomicBool::new(false));
        let mut any_aborted = false;
        self.emit(SessionEvent::AgentStart);
        self.emit(SessionEvent::TurnStart);

        let mut needs_system_message = true;
        let mut turn_count: u32 = 0;
        let max_turns = self.settings.max_turns();
        let mut keep_running = true;
        let mut fatal_persistence_error = false;
        'run: loop {
            while keep_running {
                if needs_system_message {
                    if let Err(err) = self.ensure_system_message().await {
                        self.emit_startup_failure_assistant(&mut result, err).await;
                        break;
                    }
                    needs_system_message = false;
                }
                if let Some(prompts) = initial_prompts.take() {
                    let mut startup_error = None;
                    for prompt in &prompts {
                        if let Err(err) = self.append_and_emit_user(prompt, &mut new_messages).await
                        {
                            startup_error = Some(err);
                            break;
                        }
                    }
                    if let Some(err) = startup_error {
                        self.emit_startup_failure_assistant(&mut result, err).await;
                        break;
                    }
                }
                if cancel.is_cancelled() {
                    any_aborted = true;
                    run_aborted.store(true, Ordering::SeqCst);
                    if self.is_compacting.load(Ordering::SeqCst) {
                        break;
                    }
                    let continuation = self.drain_continuation_queue().await;
                    if continuation.is_empty() {
                        break;
                    }
                    cancel = dipi_ai::CancelToken::new();
                    *self.abort_slot.lock().unwrap() = Some(cancel.clone());
                    run_aborted.store(false, Ordering::SeqCst);
                    result.error = None;
                    self.emit(SessionEvent::TurnStart);
                    if !self
                        .append_queued_prompts(continuation, &mut new_messages, &mut result)
                        .await
                    {
                        fatal_persistence_error = true;
                        break;
                    }
                    continue;
                }
                turn_count = turn_count.saturating_add(1);
                if let Some(max_turns) = max_turns
                    && turn_count > max_turns
                {
                    let model = self.model.read().await.clone();
                    let assistant = AssistantMessage::error(
                        &model,
                        format!("Maximum turns ({max_turns}) reached"),
                    );
                    let max_error = format!("Maximum turns ({max_turns}) reached");
                    let persist_error = self
                        .persist_and_emit_assistant_final(&assistant, false, &mut new_messages)
                        .await
                        .err();
                    result.last_assistant = Some(assistant.clone());
                    if let Some(err) = persist_error {
                        fatal_persistence_error = true;
                        result.error = Some(err.clone());
                        self.emit_persistence_error(&err).await;
                    } else {
                        result.error = Some(max_error);
                    }
                    self.emit(SessionEvent::TurnEnd {
                        message: AgentMessage::Assistant(assistant),
                        tool_results: vec![],
                    });
                    break;
                }

                // Automatic compaction before the next assistant request.
                if self.auto_compaction_enabled.load(Ordering::SeqCst) {
                    let model = self.model.read().await.clone();
                    let reserve = self.settings.compaction_reserve(&model.provider, &model.id);
                    let threshold = self
                        .settings
                        .compaction_threshold_percent(&model.provider, &model.id);
                    let tokens = self.session.lock().await.estimate_context_tokens_fast();
                    if should_auto_compact(tokens, model.context_window, reserve, threshold) {
                        let _ = self.run_compaction_internal("threshold", None, false).await;
                        if cancel.is_cancelled() {
                            continue;
                        }
                    }
                }

                // If this is not the first iteration, messages queued before the request are delivered here.
                if turn_count > 1 {
                    let steering = self.drain_queue(true).await;
                    if !self
                        .append_queued_prompts(steering, &mut new_messages, &mut result)
                        .await
                    {
                        fatal_persistence_error = true;
                        break;
                    }
                }

                let (assistant_message, attempt_outcome) = self
                    .run_assistant_with_retries(&cancel, &run_aborted, &new_messages)
                    .await;
                let assistant_message = match assistant_message {
                    Some(m) => m,
                    None => break,
                };
                result.last_assistant = Some(assistant_message.clone());
                let persist_error = self
                    .persist_and_emit_assistant_final_full(
                        &assistant_message,
                        attempt_outcome.started,
                        attempt_outcome.finished,
                        &mut new_messages,
                    )
                    .await
                    .err();
                if let Some(err) = persist_error {
                    fatal_persistence_error = true;
                    result.error = Some(err.clone());
                    self.emit_persistence_error(&err).await;
                    self.emit(SessionEvent::TurnEnd {
                        message: AgentMessage::Assistant(assistant_message),
                        tool_results: vec![],
                    });
                    break;
                }

                if matches!(
                    assistant_message.stop_reason,
                    StopReason::Error | StopReason::Aborted
                ) {
                    let aborted = assistant_message.stop_reason == StopReason::Aborted
                        || cancel.is_cancelled();
                    if aborted {
                        any_aborted = true;
                        run_aborted.store(true, Ordering::SeqCst);
                    }
                    result.error = assistant_message.error_message.clone();
                    self.emit(SessionEvent::TurnEnd {
                        message: AgentMessage::Assistant(assistant_message),
                        tool_results: vec![],
                    });
                    if !self.is_compacting.load(Ordering::SeqCst) {
                        let continuation = self.drain_continuation_queue().await;
                        if !continuation.is_empty() {
                            // Queued steering/follow-up prompts continue after an
                            // aborted or failed turn so user prompts are not stranded.
                            cancel = dipi_ai::CancelToken::new();
                            *self.abort_slot.lock().unwrap() = Some(cancel.clone());
                            run_aborted.store(false, Ordering::SeqCst);
                            result.error = None;
                            self.emit(SessionEvent::TurnStart);
                            if !self
                                .append_queued_prompts(continuation, &mut new_messages, &mut result)
                                .await
                            {
                                fatal_persistence_error = true;
                                break;
                            }
                            continue;
                        }
                    }
                    break;
                }

                // Process tool calls.
                let tool_calls: Vec<(String, String, Value)> = assistant_message
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => Some((id.clone(), name.clone(), arguments.clone())),
                        _ => None,
                    })
                    .collect();

                let mut tool_result_messages: Vec<AgentMessage> = Vec::new();
                let mut persistence_failed = false;
                if !tool_calls.is_empty() {
                    if assistant_message.stop_reason == StopReason::Length {
                        for (id, name, args) in &tool_calls {
                            self.emit(SessionEvent::ToolExecutionStart {
                                tool_call_id: id.clone(),
                                tool_name: name.clone(),
                                args: args.clone(),
                            });
                            let message = "Tool call \"{name}\" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments.".replace("{name}", name);
                            let tool_result = ToolResult::error(message);
                            self.emit_tool_end(id, name, &tool_result, 0);
                            let tr = AgentMessage::ToolResult(dipi_ai::types::ToolResultMessage {
                                tool_call_id: id.clone(),
                                tool_name: name.clone(),
                                content: tool_result.content.clone(),
                                details: Some(json!({})),
                                usage: None,
                                nested_calls: None,
                                is_error: true,
                                duration_ms: Some(0),
                                timestamp: now_ms(),
                            });
                            if let Err(err) = self.persist_and_emit_tool_result(&tr).await {
                                result.error = Some(err.clone());
                                self.emit_persistence_error(&err).await;
                                persistence_failed = true;
                            }
                            tool_result_messages.push(tr);
                        }
                    } else {
                        let outcomes = self.execute_tool_batch(&tool_calls, &cancel).await;
                        for outcome in outcomes {
                            let message = AgentMessage::ToolResult(outcome);
                            if let Err(err) = self.persist_and_emit_tool_result(&message).await {
                                result.error = Some(err.clone());
                                self.emit_persistence_error(&err).await;
                                persistence_failed = true;
                            }
                            tool_result_messages.push(message);
                        }
                    }
                    new_messages.extend(tool_result_messages.clone());
                }

                self.emit(SessionEvent::TurnEnd {
                    message: AgentMessage::Assistant(assistant_message.clone()),
                    tool_results: tool_result_messages.clone(),
                });

                if persistence_failed {
                    fatal_persistence_error = true;
                    break;
                }

                if !tool_calls.is_empty() {
                    // Continue; steering messages are drained at the top of the next iteration.
                    continue;
                }

                // Check steering first, then follow-up queue.
                let steering_pending = !self.steering.lock().await.is_empty();
                if steering_pending {
                    // Loop top drains steering.
                    continue;
                }
                let follow_up_pending = !self.follow_up.lock().await.is_empty();
                if follow_up_pending {
                    let prompts = self.drain_queue(false).await;
                    if !self
                        .append_queued_prompts(prompts, &mut new_messages, &mut result)
                        .await
                    {
                        fatal_persistence_error = true;
                        break;
                    }
                    // Next loop iteration must not drain steering unnecessarily; continue to LLM.
                    // Mark by ensuring turn_count increment path works.
                    continue;
                }
                keep_running = false;
            }

            // Re-check pending queues while holding the dispatch lock. This closes
            // the window between the loop's queue checks and clearing is_streaming:
            // a concurrent send/steer cannot enqueue into an already-finished run.
            let mut dispatch = Some(self.dispatch_lock.lock().await);
            let has_pending = !fatal_persistence_error
                && !self.is_compacting.load(Ordering::SeqCst)
                && (!self.steering.lock().await.is_empty()
                    || !self.follow_up.lock().await.is_empty());
            if has_pending {
                let mut continuation = self.drain_queue(true).await;
                if continuation.is_empty() {
                    continuation = self.drain_queue(false).await;
                }
                if !continuation.is_empty() {
                    self.emit(SessionEvent::TurnStart);
                    let appended = self
                        .append_queued_prompts(continuation, &mut new_messages, &mut result)
                        .await;
                    if appended {
                        cancel = dipi_ai::CancelToken::new();
                        *self.abort_slot.lock().unwrap() = Some(cancel.clone());
                        run_aborted.store(false, Ordering::SeqCst);
                        result.error = None;
                        keep_running = true;
                        drop(dispatch.take());
                        continue 'run;
                    }
                }
            }

            let aborted = any_aborted || run_aborted.load(Ordering::SeqCst);
            self.finish_run_summary(&result, aborted, new_messages.len(), run_request_id);
            self.emit(SessionEvent::AgentEnd {
                messages: new_messages.clone(),
                will_retry: false,
            });
            result.messages = new_messages;
            result.aborted = aborted;
            *self.abort_slot.lock().unwrap() = None;
            // Clear streaming state before notifying clients: a client that reacts to
            // `AgentSettled` by immediately sending the next prompt must not observe a
            // stale `is_streaming=true` race ("Agent is streaming").
            self.is_streaming.store(false, Ordering::SeqCst);
            self.emit(SessionEvent::AgentSettled { aborted });
            self.notify_idle();
            drop(dispatch.take());
            return result;
        }
    }

    pub(crate) async fn append_and_emit_user(
        &self,
        prompt: &QueuedPrompt,
        new_messages: &mut Vec<AgentMessage>,
    ) -> Result<(), String> {
        let mut user = user_message_from_prompt(&prompt.text, &prompt.images);
        user.source = prompt
            .origin
            .as_ref()
            .and_then(|origin| serde_json::to_value(origin).ok());
        let message = AgentMessage::User(user);
        if let Ok(mut current) = self.active_origin.lock() {
            *current = prompt.origin.clone();
        }
        {
            let mut session = self.session.lock().await;
            session.append_message(&message)?;
        }
        self.emit(SessionEvent::MessageStart {
            message: message.clone(),
        });
        self.emit(SessionEvent::MessageEnd {
            message: message.clone(),
        });
        new_messages.push(message);
        Ok(())
    }

    async fn emit_startup_failure_assistant(&self, result: &mut PromptRunResult, err: String) {
        let model = self.model.read().await.clone();
        let assistant = AssistantMessage::error(&model, err.clone());
        result.error = Some(err);
        result.last_assistant = Some(assistant.clone());
        self.emit(SessionEvent::MessageStart {
            message: AgentMessage::Assistant(assistant.clone()),
        });
        self.emit(SessionEvent::MessageEnd {
            message: AgentMessage::Assistant(assistant.clone()),
        });
        self.emit(SessionEvent::TurnEnd {
            message: AgentMessage::Assistant(assistant),
            tool_results: vec![],
        });
    }

    pub(crate) async fn emit_persistence_error(&self, err: &str) {
        let model = self.model.read().await.clone();
        let assistant =
            AssistantMessage::error(&model, format!("Session persistence failed: {err}"));
        self.emit(SessionEvent::MessageStart {
            message: AgentMessage::Assistant(assistant.clone()),
        });
        self.emit(SessionEvent::MessageEnd {
            message: AgentMessage::Assistant(assistant),
        });
    }

    pub(crate) async fn append_queued_prompts(
        &self,
        mut prompts: Vec<QueuedPrompt>,
        new_messages: &mut Vec<AgentMessage>,
        result: &mut PromptRunResult,
    ) -> bool {
        while !prompts.is_empty() {
            let prompt = prompts.remove(0);
            if let Err(err) = self.append_and_emit_user(&prompt, new_messages).await {
                result.error = Some(err.clone());
                self.emit_persistence_error(&err).await;
                prompts.insert(0, prompt);
                self.requeue_prompts(prompts).await;
                return false;
            }
        }
        true
    }

    pub(crate) async fn persist_and_emit_assistant_final(
        &self,
        assistant: &AssistantMessage,
        started: bool,
        new_messages: &mut Vec<AgentMessage>,
    ) -> Result<(), String> {
        self.persist_and_emit_assistant_final_full(assistant, started, false, new_messages)
            .await
    }

    pub(crate) async fn persist_and_emit_assistant_final_full(
        &self,
        assistant: &AssistantMessage,
        started: bool,
        already_finished: bool,
        new_messages: &mut Vec<AgentMessage>,
    ) -> Result<(), String> {
        let message = AgentMessage::Assistant(assistant.clone());
        let persisted = {
            let mut session = self.session.lock().await;
            session.append_message(&message)
        };
        if !already_finished {
            if !started {
                self.emit(SessionEvent::MessageStart {
                    message: message.clone(),
                });
            }
            self.emit(SessionEvent::MessageEnd {
                message: message.clone(),
            });
        }
        new_messages.push(message);
        persisted.map(|_| ())
    }

    pub(crate) async fn persist_and_emit_tool_result(
        &self,
        message: &AgentMessage,
    ) -> Result<(), String> {
        let persisted = {
            let mut session = self.session.lock().await;
            session.append_message(message)
        };
        self.emit(SessionEvent::MessageStart {
            message: message.clone(),
        });
        self.emit(SessionEvent::MessageEnd {
            message: message.clone(),
        });
        persisted.map(|_| ())
    }

    pub(crate) fn emit_tool_end(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        result: &ToolResult,
        duration_ms: u64,
    ) {
        let result_json = tool_result_to_event_json(
            &result.content,
            &result.details,
            &result.structured_content,
            result.is_error,
        );
        self.emit(SessionEvent::ToolExecutionEnd {
            tool_call_id: tool_call_id.to_string(),
            tool_name: tool_name.to_string(),
            result: result_json,
            is_error: result.is_error,
            duration_ms: Some(duration_ms),
        });
    }

    pub(crate) async fn execute_tool_batch(
        &self,
        tool_calls: &[(String, String, Value)],
        cancel: &dipi_ai::CancelToken,
    ) -> Vec<dipi_ai::types::ToolResultMessage> {
        let session = self.session.lock().await;
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let origin = self.current_origin();
        let ctx = ToolContext {
            cwd: session.cwd.clone(),
            session_id: Some(session.session_id.clone()),
            session_file: session.session_file.clone(),
            provider: Some(model.provider.clone()),
            model: Some(model.id.clone()),
            thinking_level: Some(thinking.as_str().to_string()),
            shell_path: self.settings.shell_path.clone(),
            shell_command_prefix: self.settings.shell_command_prefix.clone(),
            model_supports_images: model.supports_images(),
            session_control: self.session_control(),
            origin_chain: origin.as_ref().map(|o| o.chain.clone()).unwrap_or_default(),
            origin_depth: origin.as_ref().map(|o| o.depth).unwrap_or(0),
            callback_hops: origin.as_ref().map(|o| o.callback_hops).unwrap_or(0),
            active_request_id: origin.as_ref().and_then(|o| o.request_id.clone()),
            tool_call_id: None,
        };
        drop(session);
        let event_bus = self.events.lock().unwrap().clone();
        for (id, name, args) in tool_calls {
            self.emit(SessionEvent::ToolExecutionStart {
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                args: args.clone(),
            });
        }
        // Mutating tools must execute in request order so concurrent edits to
        // the same file, cwd changes, and commands see a deterministic state.
        // Purely read-only tool batches remain parallel.
        let has_sequential_tool = tool_calls
            .iter()
            .any(|(_, name, _)| !is_parallel_safe_tool(name));
        let results = if has_sequential_tool {
            let mut results = Vec::with_capacity(tool_calls.len());
            for (index, (id, name, args)) in tool_calls.iter().enumerate() {
                let mut call_ctx = ctx.clone();
                call_ctx.cwd = self.cwd.read().await.clone();
                results.push(
                    self.execute_single_tool(
                        index,
                        (id.clone(), name.clone(), args.clone()),
                        call_ctx,
                        cancel.clone(),
                        event_bus.clone(),
                    )
                    .await,
                );
            }
            results
        } else {
            let futures = tool_calls
                .iter()
                .enumerate()
                .map(|(index, (id, name, args))| {
                    self.execute_single_tool(
                        index,
                        (id.clone(), name.clone(), args.clone()),
                        ctx.clone(),
                        cancel.clone(),
                        event_bus.clone(),
                    )
                });
            join_all(futures).await
        };
        let mut messages = Vec::new();
        for (index, id, name, result, duration) in results {
            if tool_calls.get(index).is_none() {
                continue;
            }
            let mut r = result.clone();
            if r.details.is_none() && r.is_error {
                r.details = Some(json!({}));
            }
            self.emit_tool_end(&id, &name, &r, duration);
            messages.push(dipi_ai::types::ToolResultMessage {
                tool_call_id: id,
                tool_name: name,
                content: r.content,
                details: r.details.or(Some(json!({}))),
                usage: None,
                nested_calls: None,
                is_error: r.is_error,
                duration_ms: Some(duration),
                timestamp: now_ms(),
            });
        }
        messages
    }

    async fn execute_single_tool(
        &self,
        index: usize,
        call: (String, String, Value),
        mut ctx: ToolContext,
        cancel: dipi_ai::CancelToken,
        event_bus: EventBus,
    ) -> (usize, String, String, ToolResult, u64) {
        let (id, name, args) = call;
        ctx.tool_call_id = Some(id.clone());
        let update_bus = event_bus.clone();
        let update_id = id.clone();
        let update_name = name.clone();
        let update_args = args.clone();
        let update: UpdateCallback = Arc::new(move |partial: ToolResult| {
            let partial_json = tool_result_to_event_json(
                &partial.content,
                &partial.details,
                &partial.structured_content,
                partial.is_error,
            );
            update_bus.emit(SessionEvent::ToolExecutionUpdate {
                tool_call_id: update_id.clone(),
                tool_name: update_name.clone(),
                args: update_args.clone(),
                partial_result: partial_json,
            });
        });
        let started = std::time::Instant::now();
        let mcp = self.mcp_handle();
        let outcome = if name == "ask_user" {
            if cancel.is_cancelled() {
                ToolResult::error("Operation aborted")
            } else {
                self.execute_ask_user_tool(&id, args, cancel.clone()).await
            }
        } else if name == "cd" {
            if cancel.is_cancelled() {
                ToolResult::error("Operation aborted")
            } else {
                self.execute_cd_tool(args).await
            }
        } else if name == "mcp_get_prompt" {
            if cancel.is_cancelled() {
                ToolResult::error("Operation aborted")
            } else {
                self.execute_mcp_get_prompt_tool(args, cancel.clone()).await
            }
        } else if mcp.tool(&name).is_some() {
            if cancel.is_cancelled() {
                ToolResult::error("Operation aborted")
            } else {
                let (content, is_error) = mcp
                    .call_tool_as_result_with_cancel(&name, args, Some(&cancel))
                    .await;
                ToolResult {
                    content,
                    details: Some(json!({})),
                    structured_content: None,
                    is_error,
                }
            }
        } else if cancel.is_cancelled() {
            ToolResult::error("Operation aborted")
        } else {
            self.tool_registry
                .execute(&name, args, &ctx, cancel.clone(), Some(update))
                .await
        };
        // Millisecond truncation: genuinely sub-millisecond calls record 0ms
        // (the TUI renders 0 as `<1ms`).
        let duration = started.elapsed().as_millis() as u64;
        (index, id, name, outcome, duration)
    }

    pub(crate) async fn run_assistant_with_retries(
        &self,
        cancel: &dipi_ai::CancelToken,
        run_aborted: &Arc<AtomicBool>,
        new_messages: &[AgentMessage],
    ) -> (Option<AssistantMessage>, AttemptOutcome) {
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let max_retries = self.settings.retry_max_retries();
        let base_delay = self.settings.retry_base_delay_ms();
        let max_delay = self.settings.retry_max_agent_delay_ms();
        let mut attempt: u32 = 0;
        let mut overflow_attempted = false;
        let mut retried_attempt: Option<u32> = None;
        loop {
            if cancel.is_cancelled() {
                run_aborted.store(true, Ordering::SeqCst);
                if let Some(attempt) = retried_attempt.take() {
                    self.emit(SessionEvent::AutoRetryEnd {
                        success: false,
                        attempt,
                        final_error: Some("Request was aborted".into()),
                    });
                }
                return (
                    None,
                    AttemptOutcome {
                        started: false,
                        finished: false,
                    },
                );
            }
            let messages = {
                let session = self.session.lock().await;
                session.build_session_context(None).messages
            };
            let llm_messages = convert_to_llm(&messages);
            let tools = self.build_tool_definitions().await;
            let resolved = match self.registry.resolve_for_stream(&model) {
                Ok(r) => r,
                Err(e) => {
                    let assistant = AssistantMessage::error(
                        &model,
                        dipi_ai::redact::redact_sensitive(&e.message),
                    );
                    if let Some(attempt) = retried_attempt.take() {
                        self.emit(SessionEvent::AutoRetryEnd {
                            success: false,
                            attempt,
                            final_error: assistant.error_message.clone(),
                        });
                    }
                    return (
                        Some(assistant),
                        AttemptOutcome {
                            started: false,
                            finished: false,
                        },
                    );
                }
            };
            let request = StreamRequest {
                model: model.clone(),
                messages: llm_messages,
                tools,
                thinking_level: thinking,
                thinking_budgets: self.settings.thinking_budgets(),
                api_key: resolved.api_key,
                headers: resolved.headers,
                timeout_ms: self.settings.provider_timeout_ms(),
                max_tokens: None,
                sampling_params: None,
                session_id: Some(self.session_id().await),
                signal: cancel.clone(),
            };
            let (mut assistant, started) = self.stream_attempt(request, cancel).await;
            let mut message_closed = false;
            if assistant.stop_reason == StopReason::Error
                && assistant
                    .error_message
                    .as_deref()
                    .is_none_or(|message| message.trim().is_empty())
            {
                assistant.error_message = Some("Provider returned an error response".into());
            }
            // Overflow recovery
            if assistant.stop_reason == StopReason::Error
                && !overflow_attempted
                && self.auto_compaction_enabled.load(Ordering::SeqCst)
                && is_context_overflow(assistant.error_message.as_deref().unwrap_or(""))
            {
                overflow_attempted = true;
                if !message_closed {
                    if !started {
                        self.emit(SessionEvent::MessageStart {
                            message: AgentMessage::Assistant(assistant.clone()),
                        });
                    }
                    self.emit(SessionEvent::MessageEnd {
                        message: AgentMessage::Assistant(assistant.clone()),
                    });
                    message_closed = true;
                }
                let compaction = self.run_compaction_internal("overflow", None, false).await;
                if compaction.is_ok() {
                    continue;
                }
            }
            if assistant.stop_reason == StopReason::Error {
                let message = assistant.error_message.clone().unwrap_or_default();
                // Provider errors carry an explicit retryable flag propagated
                // from ProviderError; never re-enable retries from message text
                // so permanent 4xx/validation failures fail immediately.
                let retryable = assistant.retryable;
                if self.auto_retry_enabled.load(Ordering::SeqCst)
                    && retryable
                    && !cancel.is_cancelled()
                    && attempt < max_retries
                {
                    attempt += 1;
                    retried_attempt = Some(attempt);
                    let backoff = base_delay
                        .saturating_mul(1u64 << (attempt - 1).min(10))
                        .min(max_delay.max(base_delay));
                    let delay = backoff.max(
                        assistant
                            .retry_after_ms
                            .unwrap_or(0)
                            .min(max_delay.max(base_delay)),
                    );
                    // Publish the abort-retry token before emitting events so a
                    // client reacting immediately to AgentEnd/AutoRetryStart
                    // cannot have its abort_retry call lost.
                    let retry_cancel = dipi_ai::CancelToken::new();
                    *self.abort_retry_slot.lock().unwrap() = Some(retry_cancel.clone());
                    // End the failed message event before retrying.
                    if !message_closed {
                        if !started {
                            self.emit(SessionEvent::MessageStart {
                                message: AgentMessage::Assistant(assistant.clone()),
                            });
                        }
                        self.emit(SessionEvent::MessageEnd {
                            message: AgentMessage::Assistant(assistant.clone()),
                        });
                    }
                    self.emit(SessionEvent::AgentEnd {
                        messages: new_messages.to_vec(),
                        will_retry: true,
                    });
                    self.emit(SessionEvent::AutoRetryStart {
                        attempt,
                        max_attempts: max_retries,
                        delay_ms: delay,
                        error_message: message.clone(),
                    });
                    let sleep = tokio::time::sleep(std::time::Duration::from_millis(delay));
                    futures_util::pin_mut!(sleep);
                    let cancel_wait = cancel.cancelled();
                    let retry_wait = retry_cancel.cancelled();
                    futures_util::pin_mut!(cancel_wait);
                    futures_util::pin_mut!(retry_wait);
                    let combined = async {
                        futures_util::future::select(cancel_wait, retry_wait).await;
                    };
                    futures_util::pin_mut!(combined);
                    futures_util::future::select(sleep, combined).await;
                    if cancel.is_cancelled() || retry_cancel.is_cancelled() {
                        self.emit(SessionEvent::AutoRetryEnd {
                            success: false,
                            attempt,
                            final_error: Some(if cancel.is_cancelled() {
                                "Request was aborted".into()
                            } else {
                                "Retry aborted".into()
                            }),
                        });
                        *self.abort_retry_slot.lock().unwrap() = None;
                        if cancel.is_cancelled() {
                            run_aborted.store(true, Ordering::SeqCst);
                        }
                        // Both session abort and abort_retry complete the
                        // already-emitted failed assistant without emitting a
                        // duplicate message.
                        return (
                            Some(assistant),
                            AttemptOutcome {
                                started,
                                finished: true,
                            },
                        );
                    }
                    *self.abort_retry_slot.lock().unwrap() = None;
                    self.emit(SessionEvent::AgentStart);
                    self.emit(SessionEvent::TurnStart);
                    continue;
                } else if let Some(attempt) = retried_attempt.take() {
                    self.emit(SessionEvent::AutoRetryEnd {
                        success: false,
                        attempt,
                        final_error: Some(message.clone()),
                    });
                }
            } else if assistant.stop_reason == StopReason::Aborted {
                if let Some(attempt) = retried_attempt.take() {
                    self.emit(SessionEvent::AutoRetryEnd {
                        success: false,
                        attempt,
                        final_error: Some(
                            assistant
                                .error_message
                                .clone()
                                .unwrap_or_else(|| "Request was aborted".into()),
                        ),
                    });
                }
            } else if let Some(attempt) = retried_attempt.take() {
                self.emit(SessionEvent::AutoRetryEnd {
                    success: true,
                    attempt,
                    final_error: None,
                });
            }
            return (
                Some(assistant),
                AttemptOutcome {
                    started,
                    finished: message_closed,
                },
            );
        }
    }

    pub(crate) async fn stream_attempt(
        &self,
        request: StreamRequest,
        _cancel: &dipi_ai::CancelToken,
    ) -> (AssistantMessage, bool) {
        let (tx, mut rx) = mpsc::unbounded_channel::<AssistantStreamEvent>();
        let sink = EventSink::new(Some(tx));
        let handle = tokio::spawn(async move { stream_model(request, sink).await });
        let mut started = false;
        while let Some(event) = rx.recv().await {
            match &event {
                AssistantStreamEvent::Start { partial } => {
                    started = true;
                    self.emit(SessionEvent::MessageStart {
                        message: AgentMessage::Assistant(partial.clone()),
                    });
                }
                AssistantStreamEvent::Done { .. } | AssistantStreamEvent::Error { .. } => {}
                _ => {
                    if let Some(partial) = event.partial() {
                        self.emit(SessionEvent::MessageUpdate {
                            message: partial.clone(),
                            event: event.clone(),
                        });
                    }
                }
            }
        }
        match handle.await {
            Ok(message) => (message, started),
            Err(e) => {
                let model = self.model.read().await.clone();
                let mut message =
                    AssistantMessage::error(&model, format!("Provider task failed: {e}"));
                message.retryable = true;
                (message, started)
            }
        }
    }
}
