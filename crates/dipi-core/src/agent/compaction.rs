use super::*;

impl AgentSession {
    /// Start a background compaction without waiting for the summarization
    /// request. Returns immediately with an error only when compaction is
    /// already running; progress/completion flow through events and `LiveState`.
    pub fn start_compaction(
        self: &Arc<Self>,
        custom_instructions: Option<String>,
        force_if_empty: bool,
    ) -> Result<(), String> {
        if self.is_compacting.swap(true, Ordering::SeqCst) {
            return Err("Compaction already in progress".into());
        }
        let cancel = dipi_ai::CancelToken::new();
        *self.compaction_abort_slot.lock().unwrap() = Some(cancel.clone());
        let this = self.clone();
        tokio::spawn(async move {
            while this.is_streaming() {
                this.signal_turn_abort();
                let notified = this.idle_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !this.is_streaming() {
                    break;
                }
                let _ = tokio::time::timeout(std::time::Duration::from_millis(10), notified).await;
            }
            let _ = this
                .run_compaction_internal_marked(
                    "manual",
                    custom_instructions.as_deref(),
                    force_if_empty,
                    cancel,
                )
                .await;
            this.resume_pending_after_compaction().await;
        });
        Ok(())
    }

    pub(crate) async fn resume_pending_after_compaction(self: &Arc<Self>) {
        let _dispatch = self.dispatch_lock.lock().await;
        if self.is_streaming() || self.is_compacting.load(Ordering::SeqCst) {
            return;
        }
        if self.pending_count().await == 0 {
            return;
        }
        if self
            .is_streaming
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let prompts = self.drain_continuation_queue().await;
        if prompts.is_empty() {
            self.is_streaming.store(false, Ordering::SeqCst);
            self.notify_idle();
            return;
        }
        let cancel = self.install_run_cancel_token();
        let clone = self.clone();
        drop(_dispatch);
        tokio::spawn(async move {
            clone.run_loop_with_prompts(prompts, cancel).await;
        });
    }

    pub async fn run_compaction_internal(
        &self,
        reason: &str,
        custom_instructions: Option<&str>,
        force_if_empty: bool,
    ) -> Result<CompactionResult, String> {
        if self.is_compacting.swap(true, Ordering::SeqCst) {
            return Err("Compaction already in progress".into());
        }
        let cancel = dipi_ai::CancelToken::new();
        *self.compaction_abort_slot.lock().unwrap() = Some(cancel.clone());
        self.run_compaction_internal_marked(reason, custom_instructions, force_if_empty, cancel)
            .await
    }

    pub(crate) async fn run_compaction_internal_marked(
        &self,
        reason: &str,
        custom_instructions: Option<&str>,
        force_if_empty: bool,
        cancel: dipi_ai::CancelToken,
    ) -> Result<CompactionResult, String> {
        self.emit(SessionEvent::CompactionStart {
            reason: reason.to_string(),
        });
        let compaction_session_id = self.session_id().await;
        if cancel.is_cancelled() {
            let msg = "Compaction cancelled".to_string();
            self.emit(SessionEvent::CompactionEnd {
                reason: reason.to_string(),
                result: None,
                aborted: true,
                will_retry: false,
                error_message: Some(msg.clone()),
            });
            self.abort_seq.fetch_add(1, Ordering::SeqCst);
            if let Err(err) = self
                .persist_latest_compaction_status(&compaction_session_id)
                .await
            {
                eprintln!(
                    "Warning: failed to persist compaction status: {}",
                    dipi_ai::redact::redact_sensitive(&err)
                );
                self.emit_persistence_error(&err).await;
            }
            *self.compaction_abort_slot.lock().unwrap() = None;
            self.is_compacting.store(false, Ordering::SeqCst);
            self.notify_idle();
            return Err(msg);
        }
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let resolved = match self.registry.resolve_for_stream(&model) {
            Ok(r) => r,
            Err(e) => {
                let msg = format!(
                    "Compaction failed: {}",
                    dipi_ai::redact::redact_sensitive(&e.message)
                );
                self.error_seq.fetch_add(1, Ordering::SeqCst);
                self.emit(SessionEvent::CompactionEnd {
                    reason: reason.to_string(),
                    result: None,
                    aborted: false,
                    will_retry: false,
                    error_message: Some(msg.clone()),
                });
                if let Err(err) = self
                    .persist_latest_compaction_status(&compaction_session_id)
                    .await
                {
                    eprintln!(
                        "Warning: failed to persist compaction status: {}",
                        dipi_ai::redact::redact_sensitive(&err)
                    );
                    self.emit_persistence_error(&err).await;
                }
                *self.compaction_abort_slot.lock().unwrap() = None;
                self.is_compacting.store(false, Ordering::SeqCst);
                self.notify_idle();
                return Err(msg);
            }
        };
        let preparation = {
            let session = self.session.lock().await;
            prepare_compaction(&session, &self.settings, &model, force_if_empty)
        };
        let mut cancelled = false;
        let result = match preparation {
            None => Err("Compaction failed: Nothing to compact (session too small)".to_string()),
            Some(prep) => {
                // Run the summarization HTTP request without holding the session
                // mutex, so stats/state/messages RPCs stay responsive and the TUI
                // keeps rendering while compaction is in progress. Transient provider
                // failures are retried with the same backoff settings as the main loop.
                let max_retries = self.settings.retry_max_retries();
                let base_delay = self.settings.retry_base_delay_ms();
                let max_delay = self.settings.retry_max_agent_delay_ms();
                let mut retry_attempt = 0u32;
                let thinking_budgets = self.settings.thinking_budgets();
                let outcome = loop {
                    let attempt_outcome = generate_summary(
                        &prep,
                        &model,
                        &resolved,
                        thinking,
                        &thinking_budgets,
                        custom_instructions,
                        cancel.clone(),
                        Some(&compaction_session_id),
                    )
                    .await;
                    let retryable_error = match &attempt_outcome {
                        Err(err) => Some(err.clone()),
                        Ok(_) => None,
                    };
                    if let Some(err) = retryable_error
                        && !cancel.is_cancelled()
                        && retry_attempt < max_retries
                        && err.retryable
                    {
                        retry_attempt += 1;
                        let delay = crate::compaction::compaction_retry_delay_ms(
                            retry_attempt,
                            base_delay,
                            max_delay,
                            err.retry_after_ms,
                        );
                        self.emit(SessionEvent::SummarizationRetryScheduled {
                            attempt: retry_attempt,
                            max_attempts: max_retries,
                            delay_ms: delay,
                            error_message: err.message.clone(),
                        });
                        let sleep = tokio::time::sleep(std::time::Duration::from_millis(delay));
                        let cancel_wait = cancel.cancelled();
                        futures_util::pin_mut!(sleep);
                        futures_util::pin_mut!(cancel_wait);
                        if matches!(
                            futures_util::future::select(sleep, cancel_wait).await,
                            futures_util::future::Either::Right((_, _))
                        ) {
                            break Err(crate::compaction::SummarizationError::cancelled(
                                "Compaction cancelled",
                            ));
                        }
                        self.emit(SessionEvent::SummarizationRetryAttemptStart {
                            source: "compaction".into(),
                            reason: Some(err.message),
                        });
                        continue;
                    }
                    break attempt_outcome;
                };
                if retry_attempt > 0 {
                    self.emit(SessionEvent::SummarizationRetryFinished);
                }
                match outcome {
                    Ok(outcome) => {
                        let mut session = self.session.lock().await;
                        if session.session_id != compaction_session_id {
                            Err(
                                "Compaction failed: active session changed during compaction"
                                    .into(),
                            )
                        } else {
                            finalize_compaction(&mut session, &prep, outcome)
                        }
                    }
                    Err(e) => {
                        cancelled = e.cancelled;
                        Err(e.message)
                    }
                }
            }
        };
        match &result {
            Ok(res) => self.emit(SessionEvent::CompactionEnd {
                reason: reason.to_string(),
                result: Some(res.clone()),
                aborted: false,
                will_retry: false,
                error_message: None,
            }),
            Err(err) => self.emit(SessionEvent::CompactionEnd {
                reason: reason.to_string(),
                result: None,
                aborted: cancelled,
                will_retry: false,
                error_message: Some(err.clone()),
            }),
        }
        match &result {
            Ok(_) => {}
            Err(_) if cancelled => {
                self.abort_seq.fetch_add(1, Ordering::SeqCst);
            }
            Err(_) => {
                self.error_seq.fetch_add(1, Ordering::SeqCst);
            }
        }
        if let Err(err) = self
            .persist_latest_compaction_status(&compaction_session_id)
            .await
        {
            eprintln!(
                "Warning: failed to persist compaction status: {}",
                dipi_ai::redact::redact_sensitive(&err)
            );
            self.emit_persistence_error(&err).await;
        }
        *self.compaction_abort_slot.lock().unwrap() = None;
        self.is_compacting.store(false, Ordering::SeqCst);
        self.notify_idle();
        result
    }

    pub(crate) async fn persist_latest_compaction_status(
        &self,
        session_id: &str,
    ) -> Result<(), String> {
        let status = self
            .live
            .lock()
            .ok()
            .and_then(|live| live.compaction.clone());
        let Some(status) = status else {
            return Ok(());
        };
        let value = serde_json::to_value(&status)
            .map_err(|e| format!("serialize compaction status: {e}"))?;
        let mut session = self.session.lock().await;
        if session.session_id != session_id {
            return Ok(());
        }
        let mut fields = serde_json::Map::new();
        fields.insert("compaction".into(), value);
        session.append_raw("compaction_result", fields)?;
        Ok(())
    }
}
