use super::*;

pub struct AgentSession {
    pub paths: AppPaths,
    pub cwd: RwLock<PathBuf>,
    pub settings: Settings,
    pub registry: Arc<ModelRegistry>,
    pub resources: Mutex<ResourceLoader>,
    pub session: Mutex<SessionManager>,
    pub model: RwLock<Model>,
    pub thinking_level: RwLock<ThinkingLevel>,
    pub tool_registry: ToolRegistry,
    pub selection: RwLock<ToolSelection>,
    pub mcp: StdRwLock<Arc<McpManager>>,
    pub events: StdMutex<EventBus>,
    pub live: StdMutex<LiveState>,
    pub(crate) pending_question: StdMutex<Option<PendingQuestion>>,
    pub is_streaming: AtomicBool,
    pub is_compacting: AtomicBool,
    pub abort_slot: StdMutex<Option<dipi_ai::CancelToken>>,
    pub compaction_abort_slot: StdMutex<Option<dipi_ai::CancelToken>>,
    pub bash_abort_tokens: StdMutex<std::collections::HashMap<String, dipi_ai::CancelToken>>,
    pub abort_retry_slot: StdMutex<Option<dipi_ai::CancelToken>>,
    pub idle_notify: Notify,
    pub dispatch_lock: Mutex<()>,
    pub active_origin: StdMutex<Option<PromptOrigin>>,
    pub session_control: StdMutex<Option<Arc<dyn dipi_session_api::SessionControl>>>,
    pub last_run: StdMutex<LastRunSummary>,
    pub request_summaries: StdMutex<VecDeque<(String, LastRunSummary)>>,
    pub event_revision: std::sync::atomic::AtomicU64,
    pub error_seq: std::sync::atomic::AtomicU64,
    pub abort_seq: std::sync::atomic::AtomicU64,
    pub max_pending_prompts: std::sync::atomic::AtomicUsize,
    pub steering: Mutex<VecDeque<QueuedPrompt>>,
    pub follow_up: Mutex<VecDeque<QueuedPrompt>>,
    pub steering_mode: StdMutex<String>,
    pub follow_up_mode: StdMutex<String>,
    pub auto_compaction_enabled: AtomicBool,
    pub auto_retry_enabled: AtomicBool,
    pub extensions: Arc<dyn ExtensionHost>,
    pub cli_tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub no_builtin_tools: bool,
    pub no_tools: bool,
    pub no_mcp: bool,
}

impl AgentSession {
    pub async fn new(config: AgentSessionConfig) -> Arc<Self> {
        let auto_compaction_enabled = config.settings.compaction_enabled();
        let auto_retry_enabled = config.settings.retry_enabled();
        let steering_mode = config.settings.steering_mode().to_string();
        let follow_up_mode = config.settings.follow_up_mode().to_string();
        let thinking_level = config.model.clamp_thinking(config.thinking_level);
        let initial_cwd = config.paths.cwd.clone();
        let initial_live = LiveState {
            compaction: latest_persisted_compaction(&config.session),
            ..Default::default()
        };
        Arc::new(Self {
            paths: config.paths,
            cwd: RwLock::new(initial_cwd),
            settings: config.settings,
            registry: config.registry,
            resources: Mutex::new(config.resources),
            session: Mutex::new(config.session),
            model: RwLock::new(config.model),
            thinking_level: RwLock::new(thinking_level),
            tool_registry: ToolRegistry::new(),
            selection: RwLock::new(config.selection),
            mcp: StdRwLock::new(config.mcp),
            events: StdMutex::new(config.events),
            live: StdMutex::new(initial_live),
            pending_question: StdMutex::new(None),
            is_streaming: AtomicBool::new(false),
            is_compacting: AtomicBool::new(false),
            abort_slot: StdMutex::new(None),
            compaction_abort_slot: StdMutex::new(None),
            bash_abort_tokens: StdMutex::new(std::collections::HashMap::new()),
            abort_retry_slot: StdMutex::new(None),
            idle_notify: Notify::new(),
            dispatch_lock: Mutex::new(()),
            active_origin: StdMutex::new(None),
            session_control: StdMutex::new(None),
            last_run: StdMutex::new(LastRunSummary::default()),
            request_summaries: StdMutex::new(VecDeque::new()),
            event_revision: std::sync::atomic::AtomicU64::new(0),
            error_seq: std::sync::atomic::AtomicU64::new(0),
            abort_seq: std::sync::atomic::AtomicU64::new(0),
            max_pending_prompts: std::sync::atomic::AtomicUsize::new(5),
            steering: Mutex::new(VecDeque::new()),
            follow_up: Mutex::new(VecDeque::new()),
            steering_mode: StdMutex::new(steering_mode),
            follow_up_mode: StdMutex::new(follow_up_mode),
            auto_compaction_enabled: AtomicBool::new(auto_compaction_enabled),
            auto_retry_enabled: AtomicBool::new(auto_retry_enabled),
            extensions: config.extensions,
            cli_tools: config.cli_tools,
            exclude_tools: config.exclude_tools,
            no_builtin_tools: config.no_builtin_tools,
            no_tools: config.no_tools,
            no_mcp: config.no_mcp,
        })
    }

    pub fn set_events(&self, events: EventBus) {
        *self.events.lock().unwrap() = events;
    }

    pub(crate) fn finish_run_summary(
        &self,
        result: &PromptRunResult,
        aborted: bool,
        message_count: usize,
        origin_request_id: Option<String>,
    ) {
        let last_text = result
            .last_assistant
            .as_ref()
            .map(|a| a.text())
            .unwrap_or_default();
        let error_message = result.error.clone();
        if aborted {
            self.abort_seq.fetch_add(1, Ordering::SeqCst);
        } else if error_message.is_some() {
            self.error_seq.fetch_add(1, Ordering::SeqCst);
        }
        let summary = LastRunSummary {
            last_assistant_text: last_text,
            error_message,
            aborted,
            finished: true,
            message_count,
            origin_request_id: origin_request_id.clone(),
        };
        if let Ok(mut last) = self.last_run.lock() {
            *last = summary.clone();
        }
        if let Some(request_id) = origin_request_id
            && let Ok(mut summaries) = self.request_summaries.lock()
        {
            summaries.push_back((request_id, summary));
            while summaries.len() > 64 {
                summaries.pop_front();
            }
        }
        if let Ok(mut origin) = self.active_origin.lock() {
            *origin = None;
        }
    }

    /// Take the completion summary produced by the run started for `request_id`.
    pub fn take_request_summary(&self, request_id: &str) -> Option<LastRunSummary> {
        let mut summaries = self.request_summaries.lock().ok()?;
        let pos = summaries.iter().position(|(id, _)| id == request_id)?;
        summaries.remove(pos).map(|(_, summary)| summary)
    }

    pub(crate) fn reset_live_state(&self, compaction: Option<CompactionStatus>) {
        if let Ok(mut live) = self.live.lock() {
            *live = LiveState {
                compaction,
                ..Default::default()
            };
        }
        if let Ok(mut pending) = self.pending_question.lock() {
            *pending = None;
        }
        if let Ok(mut origin) = self.active_origin.lock() {
            *origin = None;
        }
    }

    pub fn set_session_control(&self, control: Option<Arc<dyn dipi_session_api::SessionControl>>) {
        *self.session_control.lock().unwrap() = control;
    }

    pub fn session_control(&self) -> Option<Arc<dyn dipi_session_api::SessionControl>> {
        self.session_control.lock().unwrap().clone()
    }

    pub fn emit(&self, event: SessionEvent) {
        self.event_revision.fetch_add(1, Ordering::SeqCst);
        self.record_live_event(&event);
        if let Ok(bus) = self.events.lock() {
            bus.emit(event);
        }
    }

    pub(crate) fn record_live_event(&self, event: &SessionEvent) {
        let Ok(mut live) = self.live.lock() else {
            return;
        };
        match event {
            SessionEvent::AgentStart => {
                let compaction = live.compaction.take();
                *live = LiveState {
                    streaming: true,
                    compaction,
                    ..Default::default()
                };
            }
            SessionEvent::TurnStart => {
                live.streaming = true;
            }
            SessionEvent::AgentSettled { .. } => {
                let compaction = live.compaction.take();
                *live = LiveState {
                    compaction,
                    ..Default::default()
                };
            }
            SessionEvent::MessageStart { message } => match message {
                AgentMessage::Assistant(a) => {
                    live.streaming = true;
                    live.assistant = Some(a.clone());
                }
                AgentMessage::ToolResult(r) => {
                    live.tools.retain(|t| t.tool_call_id != r.tool_call_id);
                }
                _ => {}
            },
            SessionEvent::MessageUpdate { message, .. } => {
                live.streaming = true;
                live.assistant = Some(message.clone());
            }
            SessionEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(_) => {
                    live.assistant = None;
                }
                AgentMessage::ToolResult(r) => {
                    live.tools.retain(|t| t.tool_call_id != r.tool_call_id);
                }
                _ => {}
            },
            SessionEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => {
                if let Some(tool) = live
                    .tools
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tool.tool_name = tool_name.clone();
                    tool.args = args.clone();
                    tool.output = Value::Null;
                    tool.status = "running".into();
                    tool.is_error = false;
                    tool.duration_ms = None;
                } else {
                    live.tools.push(LiveToolState {
                        tool_call_id: tool_call_id.clone(),
                        tool_name: tool_name.clone(),
                        args: args.clone(),
                        output: Value::Null,
                        status: "running".into(),
                        is_error: false,
                        duration_ms: None,
                    });
                }
            }
            SessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => {
                if let Some(tool) = live
                    .tools
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tool.output = partial_result.clone();
                }
            }
            SessionEvent::QuestionAsked {
                question_id,
                question,
                options,
            } => {
                live.question = Some(LiveQuestion {
                    question_id: question_id.clone(),
                    question: question.clone(),
                    options: options.clone(),
                });
            }
            SessionEvent::QuestionAnswered { question_id, .. } => {
                if live
                    .question
                    .as_ref()
                    .is_some_and(|q| q.question_id == *question_id)
                {
                    live.question = None;
                }
            }
            SessionEvent::CompactionStart { reason } => {
                live.compaction = Some(CompactionStatus {
                    id: CompactionStatus::new_id(),
                    reason: reason.clone(),
                    status: "running".into(),
                    tokens_before: None,
                    tokens_after: None,
                    error_message: None,
                });
            }
            SessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                error_message,
                ..
            } => {
                let id = live
                    .compaction
                    .as_ref()
                    .map(|c| c.id.clone())
                    .unwrap_or_else(CompactionStatus::new_id);
                let status = if result.is_some() {
                    "done"
                } else if *aborted {
                    "cancelled"
                } else {
                    "error"
                };
                live.compaction = Some(CompactionStatus {
                    id,
                    reason: reason.clone(),
                    status: status.into(),
                    tokens_before: result.as_ref().map(|r| r.tokens_before),
                    tokens_after: result.as_ref().and_then(|r| r.estimated_tokens_after),
                    error_message: error_message.clone(),
                });
            }
            SessionEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                duration_ms,
                ..
            } => {
                if let Some(tool) = live
                    .tools
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tool.output = result.clone();
                    tool.status = if *is_error {
                        "error".into()
                    } else {
                        "done".into()
                    };
                    tool.is_error = *is_error;
                    tool.duration_ms = *duration_ms;
                }
            }
            _ => {}
        }
    }

    pub async fn get_messages_and_live_state(&self) -> (Vec<AgentMessage>, LiveState) {
        let session = self.session.lock().await;
        let messages = session.build_session_context(None).messages;
        let mut live = self.live.lock().unwrap().clone();
        // A final persisted assistant can briefly overlap the live assistant
        // between persistence and the MessageEnd event; de-duplicate it.
        if let Some(live_assistant) = &live.assistant
            && let Some(last) = messages.iter().rev().find_map(|m| match m {
                AgentMessage::Assistant(a) => Some(a),
                _ => None,
            })
            && last.timestamp == live_assistant.timestamp
        {
            live.assistant = None;
        }
        drop(session);
        live.steering_items = self
            .steering
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        live.follow_up_items = self
            .follow_up
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        (messages, live)
    }

    pub async fn model(&self) -> Model {
        self.model.read().await.clone()
    }

    pub async fn thinking_level(&self) -> ThinkingLevel {
        *self.thinking_level.read().await
    }

    pub async fn session_file(&self) -> Option<String> {
        self.session.lock().await.path_string()
    }

    pub async fn session_id(&self) -> String {
        self.session.lock().await.session_id.clone()
    }

    pub async fn cwd(&self) -> PathBuf {
        self.cwd.read().await.clone()
    }

    pub fn is_streaming(&self) -> bool {
        self.is_streaming.load(Ordering::SeqCst)
    }

    pub fn has_pending_question(&self) -> bool {
        self.pending_question
            .lock()
            .map(|pending| pending.is_some())
            .unwrap_or(false)
    }

    pub async fn wait_until_idle(&self) {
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

    pub(crate) fn notify_idle(&self) {
        self.idle_notify.notify_waiters();
    }

    pub fn revision(&self) -> u64 {
        self.event_revision.load(Ordering::SeqCst)
    }

    pub fn error_seq(&self) -> u64 {
        self.error_seq.load(Ordering::SeqCst)
    }

    pub fn abort_seq(&self) -> u64 {
        self.abort_seq.load(Ordering::SeqCst)
    }

    pub fn current_origin(&self) -> Option<PromptOrigin> {
        self.active_origin.lock().ok().and_then(|o| o.clone())
    }

    pub fn last_run_summary(&self) -> LastRunSummary {
        self.last_run.lock().unwrap().clone()
    }

    pub fn mcp_handle(&self) -> Arc<McpManager> {
        self.mcp.read().unwrap().clone()
    }

    pub async fn fetch_mcp_prompt(
        &self,
        server: &str,
        name: &str,
        args_text: &str,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> Result<McpPromptResult, String> {
        let arguments = parse_prompt_arguments(args_text)?;
        self.mcp_handle()
            .get_prompt_with_cancel(server, name, Some(arguments), cancel)
            .await
    }

    pub async fn resolve_input(
        &self,
        raw_text: &str,
    ) -> Result<(String, Vec<ContentBlock>), String> {
        if let Some(rest) = raw_text.trim_start().strip_prefix("/mcp:") {
            let (target, args) = match rest.find(char::is_whitespace) {
                Some(idx) => (&rest[..idx], rest[idx..].trim()),
                None => (rest, ""),
            };
            let (server, name) = target
                .split_once(':')
                .filter(|(s, n)| !s.trim().is_empty() && !n.trim().is_empty())
                .ok_or_else(|| {
                    "Usage: /mcp:<server>:<prompt> [key=value ... | JSON object]".to_string()
                })?;
            let result = self
                .fetch_mcp_prompt(server.trim(), name.trim(), args, None)
                .await?;
            let (mut text, images) = prompt_result_parts(&result);
            if text.trim().is_empty() && images.is_empty() {
                text = "[MCP prompt returned no content]".into();
            }
            let image_blocks = images
                .into_iter()
                .map(|(data, mime)| ContentBlock::image(data, mime))
                .collect();
            return Ok((text, image_blocks));
        }
        Ok((
            self.resources.lock().await.expand_input(raw_text),
            Vec::new(),
        ))
    }

    pub async fn expand_input(&self, text: &str) -> String {
        match self.resolve_input(text).await {
            Ok((resolved, _)) => resolved,
            Err(e) => format!("MCP prompt error: {e}"),
        }
    }
}
