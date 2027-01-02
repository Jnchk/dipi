use super::records::*;
use super::*;

impl Hub {
    pub(crate) async fn control_list(
        &self,
        req: &Requester,
        filter: ListFilter,
    ) -> Result<Value, ControlError> {
        self.list_sessions_internal(req, filter, None, None).await
    }

    pub(crate) async fn control_inspect(
        &self,
        req: &Requester,
        target: &TargetSpec,
    ) -> Result<Value, ControlError> {
        let (entry, mut state) = self
            .check_target(req, "inspect", &target.session_id, false)
            .await?;
        let (messages, live) = entry.session.get_messages_and_live_state().await;
        let last_preview = messages.iter().rev().find_map(|m| match m {
            dipi_ai::types::AgentMessage::Assistant(a) => Some(truncate_text(&a.text(), 2048)),
            _ => None,
        });
        if let Some(obj) = state.as_object_mut() {
            obj.insert("live".into(), json!(true));
            obj.insert("revision".into(), json!(entry.session.revision()));
            obj.insert(
                "steeringItems".into(),
                serde_json::to_value(&live.steering_items).unwrap_or(json!([])),
            );
            obj.insert(
                "followUpItems".into(),
                serde_json::to_value(&live.follow_up_items).unwrap_or(json!([])),
            );
            obj.insert(
                "question".into(),
                serde_json::to_value(&live.question).unwrap_or(Value::Null),
            );
            obj.insert("lastAssistantTextPreview".into(), json!(last_preview));
            obj.insert(
                "pendingMessageCount".into(),
                json!(live.steering_items.len() + live.follow_up_items.len()),
            );
        }
        Ok(state)
    }

    pub(crate) async fn control_messages(
        &self,
        req: &Requester,
        target: &TargetSpec,
        page: MessagePage,
    ) -> Result<Value, ControlError> {
        let (entry, _) = self
            .check_target(req, "messages", &target.session_id, false)
            .await?;
        let (messages, live) = entry.session.get_messages_and_live_state().await;
        let total = messages.len();
        let limit = page
            .limit
            .unwrap_or(DEFAULT_MESSAGE_PAGE)
            .min(MAX_MESSAGE_PAGE);
        let offset = if page.tail {
            total.saturating_sub(limit)
        } else {
            page.offset.unwrap_or(0).min(total)
        };
        let paged: Vec<Value> = messages
            .into_iter()
            .skip(offset)
            .take(limit)
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect();
        let has_more = offset.saturating_add(paged.len()) < total;
        Ok(json!({
            "messages": paged,
            "liveState": serde_json::to_value(&live).unwrap_or(Value::Null),
            "isStreaming": entry.session.is_streaming(),
            "total": total,
            "offset": offset,
            "hasMore": has_more,
        }))
    }

    pub(crate) async fn control_send(
        &self,
        req: &Requester,
        target: &TargetSpec,
        msg: OutgoingMessage,
        mode: SendMode,
    ) -> Result<SendReceipt, ControlError> {
        let (entry, state) = self
            .check_target(req, "send", &target.session_id, true)
            .await?;
        if msg.message.trim().is_empty() && msg.images.is_empty() {
            return Err(ControlError::invalid_argument("message is required"));
        }
        if msg.message.len() > self.inner.policy.max_message_bytes() {
            return Err(ControlError::new(
                "payload_too_large",
                format!(
                    "Message exceeds maximum size of {} bytes",
                    self.inner.policy.max_message_bytes()
                ),
            ));
        }
        validate_outgoing_payload(&msg)?;
        let (chain, depth, hops) = if req.is_agent() {
            self.check_sync_chain(req, &target.session_id, "send")
                .await?
        } else {
            (Vec::new(), 0, 0)
        };
        // Cross-session Agent messages carry a visible source header; local user
        // prompts are ordinary user input and must stay verbatim (the TUI also
        // reconciles optimistic prompts against this text).
        let text = if req.is_agent() {
            let header = self.source_header(req).await;
            format!("{header}\n\n{}", msg.message)
        } else {
            msg.message.clone()
        };
        let (expanded, extra_images) = entry
            .session
            .resolve_input(&text)
            .await
            .map_err(ControlError::invalid_argument)?;
        let mut images: Vec<dipi_ai::types::ContentBlock> = msg
            .images
            .iter()
            .map(|img| dipi_ai::types::ContentBlock::image(img.data.clone(), img.mime_type.clone()))
            .collect();
        images.extend(extra_images);
        let (source_session_id, source_session_name) = match req {
            Requester::Agent { session_id, .. } => {
                let name = self.resolve_live(session_id).await.and_then(|(_, st)| {
                    st.get("sessionName")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                });
                (session_id.clone(), name)
            }
            Requester::User => ("user".to_string(), Some("user".to_string())),
        };
        let mut prompt = QueuedPrompt::new(expanded, images);
        let queue_id = prompt.id.clone();
        let mut origin = prompt_origin(
            source_session_id,
            source_session_name,
            chain,
            depth,
            hops,
            "session_send",
        );
        origin.source_tool_call_id = req.source_tool_call_id().map(str::to_string);
        origin.client_op_id = msg.client_op_id.clone();
        prompt = prompt.with_origin(origin);
        let core_mode = match mode {
            SendMode::Auto => PromptSendMode::Auto,
            SendMode::Prompt => PromptSendMode::Prompt,
            SendMode::Steer => PromptSendMode::Steer,
            SendMode::FollowUp => PromptSendMode::FollowUp,
        };
        let outcome = entry
            .session
            .send_with_mode(prompt, core_mode)
            .await
            .map_err(control_err_from_send)?;
        let pending = entry.session.pending_count().await;
        let _ = state;
        Ok(SendReceipt {
            session_id: target.session_id.clone(),
            disposition: outcome.disposition().to_string(),
            queue_id: if matches!(
                outcome,
                dipi_core::agent::PromptSendOutcome::Steered
                    | dipi_core::agent::PromptSendOutcome::Queued
                    | dipi_core::agent::PromptSendOutcome::WaitingCompaction
            ) {
                Some(queue_id)
            } else {
                None
            },
            pending,
            revision: entry.session.revision(),
        })
    }

    pub(crate) async fn control_abort(
        &self,
        req: &Requester,
        target: &TargetSpec,
        scope: AbortScope,
    ) -> Result<AbortReceipt, ControlError> {
        let (entry, _) = self
            .check_target(req, "abort", &target.session_id, true)
            .await?;
        match scope {
            AbortScope::All => entry.session.signal_abort(),
            AbortScope::Turn => entry.session.signal_turn_abort(),
            AbortScope::Compaction => entry.session.signal_compaction_abort(),
            AbortScope::Bash => entry.session.abort_bash(),
            AbortScope::Retry => entry.session.abort_retry(),
        }
        Ok(AbortReceipt {
            session_id: target.session_id.clone(),
            accepted: true,
        })
    }

    pub(crate) async fn control_queue(
        &self,
        req: &Requester,
        target: &TargetSpec,
        action: QueueAction,
    ) -> Result<QueueReceipt, ControlError> {
        let (entry, _) = self
            .check_target(req, "queue", &target.session_id, true)
            .await?;
        match action {
            QueueAction::Clear { kind } => {
                if !matches!(
                    kind.as_str(),
                    "steer" | "follow_up" | "followUp" | "queue" | "all"
                ) {
                    return Err(ControlError::invalid_argument(format!(
                        "Invalid queue kind: {kind}"
                    )));
                }
                let max_text_bytes = self.inner.policy.max_inline_result_bytes();
                let cleared = entry
                    .session
                    .clear_queue_items(&kind)
                    .await
                    .into_iter()
                    .map(|(item_kind, p)| {
                        let text = truncate_text(&p.text, max_text_bytes);
                        let truncated = text != p.text;
                        let origin = p.origin.and_then(|o| serde_json::to_value(o).ok());
                        ClearedQueueItem {
                            id: p.id,
                            kind: item_kind,
                            text,
                            truncated,
                            origin,
                        }
                    })
                    .collect();
                Ok(QueueReceipt {
                    session_id: target.session_id.clone(),
                    removed: false,
                    cleared,
                })
            }
            QueueAction::Cancel { kind, id } => {
                let steering = match kind.as_str() {
                    "steer" => true,
                    "queue" | "follow_up" | "followUp" => false,
                    other => {
                        return Err(ControlError::invalid_argument(format!(
                            "Invalid queue kind: {other}"
                        )));
                    }
                };
                let removed = entry
                    .session
                    .cancel_queued_by_id(steering, &id)
                    .await
                    .is_some();
                Ok(QueueReceipt {
                    session_id: target.session_id.clone(),
                    removed,
                    cleared: Vec::new(),
                })
            }
        }
    }

    pub(crate) async fn control_compact(
        &self,
        req: &Requester,
        target: &TargetSpec,
        instructions: Option<String>,
    ) -> Result<CompactReceipt, ControlError> {
        let (entry, _) = self
            .check_target(req, "compact", &target.session_id, true)
            .await?;
        if entry
            .session
            .is_compacting
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(ControlError::new(
                "already_compacting",
                "Compaction already in progress",
            ));
        }
        match entry.session.start_compaction(instructions, true) {
            Ok(()) => Ok(CompactReceipt {
                session_id: target.session_id.clone(),
                started: true,
            }),
            Err(e) if e.to_lowercase().contains("already") => Err(ControlError::new(
                "already_compacting",
                "Compaction already in progress",
            )),
            Err(e) => Err(ControlError::invalid_argument(e)),
        }
    }
}
