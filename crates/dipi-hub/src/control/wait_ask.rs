use super::records::*;
use super::*;

impl Hub {
    pub(crate) async fn control_wait(
        &self,
        req: &Requester,
        wait: WaitRequest,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<WaitResult, ControlError> {
        self.policy_action_allowed(req, "wait")?;
        if wait.targets.is_empty() {
            return Err(ControlError::invalid_argument(
                "At least one target is required",
            ));
        }
        let max_targets = self.inner.policy.max_watch_targets_per_watch();
        if wait.targets.len() > max_targets {
            return Err(ControlError::new(
                "too_many_targets",
                format!("Too many wait targets (max {max_targets})"),
            ));
        }
        let mut unique_targets = Vec::new();
        let mut seen_targets = HashSet::new();
        for target in &wait.targets {
            if seen_targets.insert(target.session_id.clone()) {
                unique_targets.push(target.clone());
            }
        }
        let (_, quorum) = parse_aggregate_targets(
            &unique_targets,
            wait.mode,
            wait.quorum,
            unique_targets.len(),
        )?;
        let timeout_ms = parse_timeout(
            wait.timeout_ms,
            dipi_session_api::SESSION_WAIT_DEFAULT_TIMEOUT_MS,
            self.inner.policy.max_wait_ms(),
            "timeoutMs",
        )?;
        let on_error = OnTargetError::parse(
            wait.on_target_error.map(|v| match v {
                OnTargetError::FailFast => "fail_fast",
                OnTargetError::Continue => "continue",
            }),
            unique_targets.len(),
        )?;
        let mut targets = Vec::new();
        let mut guards: Vec<crate::hub::LeaseGuard> = Vec::new();
        for target in &unique_targets {
            let (entry, state) = self
                .check_target(req, "wait", &target.session_id, true)
                .await?;
            let summary = self.live_summary(&entry).await;
            let rev = entry.session.revision();
            let baseline_message_count = summary
                .get("messageCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            guards.push(entry.lease());
            let condition = target_condition(
                wait.until,
                target,
                &summary,
                entry.session.is_streaming(),
                entry
                    .session
                    .is_compacting
                    .load(std::sync::atomic::Ordering::SeqCst),
                entry.session.pending_count().await,
                rev,
                rev,
                baseline_message_count,
            );
            targets.push(WatchTargetRecord {
                session_id: target.session_id.clone(),
                session_file: state
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                session_cwd: state
                    .get("cwd")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                baseline_revision: rev,
                baseline_message_count: summary
                    .get("messageCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                baseline_error_seq: entry.session.error_seq(),
                baseline_abort_seq: entry.session.abort_seq(),
                since_revision: target.since_revision,
                since_message_count: target.since_message_count,
                status: if condition {
                    "satisfied".into()
                } else {
                    "active".into()
                },
                revision: rev,
                state: summary.clone(),
                last_assistant_text_preview: summary
                    .get("lastAssistantTextPreview")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                error: None,
                aborted: false,
                abnormal_notified: false,
            });
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut cancel = cancel;
        let status: Option<String>;
        loop {
            // Evaluate fresh.
            for target in targets
                .iter_mut()
                .filter(|t| matches!(t.status.as_str(), "" | "active"))
            {
                let Some((entry, _)) = self.resolve_live(&target.session_id).await else {
                    target.status = "targetClosed".into();
                    target.error = Some("target_not_live".into());
                    continue;
                };
                let summary = self.live_summary(&entry).await;
                let rev = entry.session.revision();
                target.revision = rev;
                target.state = summary.clone();
                target.last_assistant_text_preview = summary
                    .get("lastAssistantTextPreview")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if entry.session.abort_seq() > target.baseline_abort_seq {
                    target.status = "targetAborted".into();
                    target.aborted = true;
                    target.error = Some("target_aborted".into());
                } else if entry.session.error_seq() > target.baseline_error_seq {
                    target.status = "targetError".into();
                    target.error = Some("target_error".into());
                } else {
                    let since = TargetSpec {
                        session_id: target.session_id.clone(),
                        since_revision: target.since_revision,
                        since_message_count: target.since_message_count,
                    };
                    let cond = target_condition(
                        wait.until,
                        &since,
                        &summary,
                        entry.session.is_streaming(),
                        entry
                            .session
                            .is_compacting
                            .load(std::sync::atomic::Ordering::SeqCst),
                        entry.session.pending_count().await,
                        rev,
                        target.baseline_revision,
                        target.baseline_message_count,
                    );
                    if cond {
                        target.status = "satisfied".into();
                    }
                }
            }
            let abnormal: Vec<FailedTarget> = targets
                .iter()
                .filter(|t| {
                    matches!(
                        t.status.as_str(),
                        "targetAborted" | "targetError" | "targetClosed"
                    )
                })
                .map(|t| FailedTarget {
                    session_id: t.session_id.clone(),
                    status: t.status.clone(),
                    error: t.error.clone(),
                    aborted: t.aborted,
                })
                .collect();
            if !abnormal.is_empty() && on_error == OnTargetError::FailFast {
                status = Some(abnormal[0].status.clone());
                for t in &mut targets {
                    if matches!(t.status.as_str(), "" | "active") {
                        t.status = "cancelled".into();
                    }
                }
                break;
            }
            let satisfied = targets.iter().filter(|t| t.status == "satisfied").count();
            let active = targets
                .iter()
                .filter(|t| matches!(t.status.as_str(), "" | "active"))
                .count();
            let failed = targets.len().saturating_sub(satisfied + active);
            let aggregate = match wait.mode {
                AggregateMode::All => {
                    if active == 0 {
                        Some(if failed == 0 {
                            "satisfied".to_string()
                        } else if satisfied == 0 {
                            "failed".to_string()
                        } else {
                            "partialFailure".to_string()
                        })
                    } else {
                        None
                    }
                }
                AggregateMode::Any => {
                    if satisfied > 0 {
                        Some("satisfied".to_string())
                    } else if active == 0 {
                        Some("failed".to_string())
                    } else {
                        None
                    }
                }
                AggregateMode::Quorum => {
                    let q = quorum.unwrap_or(targets.len());
                    if satisfied >= q {
                        Some(if failed == 0 {
                            "satisfied".into()
                        } else {
                            "partialFailure".into()
                        })
                    } else if satisfied + active < q {
                        Some("failed".into())
                    } else {
                        None
                    }
                }
            };
            if let Some(st) = aggregate {
                status = Some(st);
                break;
            }
            if std::time::Instant::now() >= deadline {
                status = Some("timedOut".into());
                break;
            }
            if let Some(rx) = cancel.as_mut()
                && *rx.borrow()
            {
                status = Some("cancelled".into());
                break;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let sleep = tokio::time::sleep(remaining.min(Duration::from_millis(50)));
            tokio::pin!(sleep);
            if let Some(rx) = cancel.as_mut() {
                let changed = rx.changed();
                tokio::pin!(changed);
                tokio::select! {
                    _ = inner_notify(self) => {},
                    _ = sleep => {},
                    _ = changed => {},
                }
            } else {
                tokio::select! {
                    _ = inner_notify(self) => {},
                    _ = sleep => {},
                }
            }
        }
        drop(guards);
        let status = status.unwrap_or_else(|| "pending".to_string());
        Ok(WatchResult {
            status,
            watch_id: None,
            mode: wait.mode,
            satisfied_count: targets.iter().filter(|t| t.status == "satisfied").count(),
            targets: targets
                .iter()
                .map(|t| WatchTargetResult {
                    session_id: t.session_id.clone(),
                    status: t.status.clone(),
                    state: t.state.clone(),
                    revision: t.revision,
                    last_assistant_text_preview: t.last_assistant_text_preview.clone(),
                    error: t.error.clone(),
                    aborted: t.aborted,
                })
                .collect(),
            failed_targets: targets
                .iter()
                .filter(|t| {
                    matches!(
                        t.status.as_str(),
                        "targetAborted" | "targetError" | "targetClosed" | "failed"
                    )
                })
                .map(|t| FailedTarget {
                    session_id: t.session_id.clone(),
                    status: t.status.clone(),
                    error: t.error.clone(),
                    aborted: t.aborted,
                })
                .collect(),
            revision: targets.iter().map(|t| t.revision).max().unwrap_or(0),
        })
    }

    pub(crate) async fn control_ask(
        &self,
        req: &Requester,
        target: &TargetSpec,
        msg: OutgoingMessage,
        timeout_ms: Option<u64>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<AskResult, ControlError> {
        self.policy_action_allowed(req, "ask")?;
        let (entry, state) = self
            .check_target(req, "ask", &target.session_id, true)
            .await?;
        if msg.message.trim().is_empty() {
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
        let (chain, depth, base_hops) = if req.is_agent() {
            self.check_sync_chain(req, &target.session_id, "ask")
                .await?
        } else {
            (Vec::new(), 0, 0)
        };
        if entry.session.is_streaming() {
            return Err(ControlError::new(
                "already_streaming",
                "Target is streaming",
            ));
        }
        if entry
            .session
            .is_compacting
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(ControlError::new("busy_compacting", "Target is compacting"));
        }
        let timeout_ms = parse_timeout(
            timeout_ms,
            dipi_session_api::SESSION_ASK_DEFAULT_TIMEOUT_MS,
            self.inner.policy.max_wait_ms(),
            "timeoutMs",
        )?;
        let header = self.source_header(req).await;
        let request_id = uuid::Uuid::new_v4().to_string();
        let group_id = uuid::Uuid::new_v4().to_string();
        let envelope = format!(
            "[dipi ask {request_id} from {header}]\nThis is a synchronous question from another session. Answer normally; the server captures your final assistant text, or call session_reply with requestId \"{request_id}\" for a structured result.\n\n{}",
            msg.message
        );
        let (expanded, extra_images) = entry
            .session
            .resolve_input(&envelope)
            .await
            .map_err(ControlError::invalid_argument)?;
        let mut images: Vec<dipi_ai::types::ContentBlock> = msg
            .images
            .iter()
            .map(|img| dipi_ai::types::ContentBlock::image(img.data.clone(), img.mime_type.clone()))
            .collect();
        images.extend(extra_images);
        let now = now_ms();
        let deadline = now + timeout_ms as i64;
        let source_session_id = match req {
            Requester::Agent { session_id, .. } => session_id.clone(),
            Requester::User => "user".into(),
        };
        let origin = {
            let mut o = prompt_origin(
                source_session_id.clone(),
                None,
                chain.clone(),
                depth,
                base_hops,
                "session_ask",
            );
            o.source_tool_call_id = req.source_tool_call_id().map(str::to_string);
            o.request_id = Some(request_id.clone());
            o.group_id = Some(group_id.clone());
            o
        };
        let prompt = QueuedPrompt::new(expanded, images).with_origin(origin);
        let _control = self.inner.control_lock.lock().await;
        if entry.session.is_streaming() {
            return Err(ControlError::new(
                "already_streaming",
                "Target is streaming",
            ));
        }
        if entry
            .session
            .is_compacting
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(ControlError::new("busy_compacting", "Target is compacting"));
        }
        // Persist durable record as active before dispatch.
        self.inner.store.mutate(|store| {
            if let Requester::Agent { session_id, .. } = req {
                let pending = store
                    .requests
                    .values()
                    .filter(|r| {
                        r.requester_session_id.as_deref() == Some(session_id.as_str())
                            && !r.is_terminal()
                    })
                    .count();
                if pending >= self.inner.policy.max_pending_requests_per_session() {
                    return Err(ControlError::new(
                        "request_limit",
                        format!(
                            "Pending request limit reached (max {})",
                            self.inner.policy.max_pending_requests_per_session()
                        ),
                    ));
                }
            }
            let seq = crate::store::ControlStore::next_seq(store);
            let request = RequestRecord {
                request_id: request_id.clone(),
                group_id: group_id.clone(),
                owner_session_id: None,
                requester_session_id: req.session_id().map(str::to_string),
                source_tool_call_id: req.source_tool_call_id().map(str::to_string),
                target_session_id: target.session_id.clone(),
                target_session_file: state
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                target_cwd: state
                    .get("cwd")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                message: msg.message.clone(),
                envelope: envelope.clone(),
                chain: chain.clone(),
                depth,
                callback_hops: base_hops,
                notify: NotifyMode::None,
                status: "active".into(),
                slot_active: true,
                seq,
                created_at: now,
                deadline,
                started_at: Some(now),
                finished_at: None,
                explicit_reply: None,
                result: None,
                result_text: None,
                error: None,
                aborted: false,
                failure_reason: None,
                inbox_id: None,
                prompt_written: false,
                duplicate_reply_seen: false,
                ephemeral: true,
            };
            let group = GroupRecord {
                group_id: group_id.clone(),
                owner_session_id: None,
                requester_session_id: req.session_id().map(str::to_string),
                mode: "all".into(),
                quorum: None,
                notify: NotifyMode::None,
                on_target_error: None,
                idempotency_key: None,
                request_ids: vec![request_id.clone()],
                status: "pending".into(),
                created_at: now,
                deadline,
                finished_at: None,
                result: None,
                result_text: None,
                inbox_id: None,
                notified: false,
                cancelled: false,
            };
            store.requests.insert(request_id.clone(), request);
            store.groups.insert(group_id.clone(), group);
            Ok(())
        })?;
        match entry.session.try_start_if_idle(prompt).await {
            Ok(()) => {
                self.inner.store.mutate(|store| {
                    if let Some(r) = store.requests.get_mut(&request_id) {
                        r.prompt_written = true;
                    }
                    Ok(())
                })?;
            }
            Err(err) => {
                let _ = self.inner.store.mutate(|store| {
                    if let Some(r) = store.requests.get_mut(&request_id) {
                        r.status = "cancelled".into();
                        r.slot_active = false;
                        r.failure_reason = Some("busy".into());
                        r.finished_at = Some(now_ms());
                    }
                    if let Some(g) = store.groups.get_mut(&group_id) {
                        g.status = "cancelled".into();
                        g.finished_at = Some(now_ms());
                        g.cancelled = true;
                        g.notified = true;
                    }
                    Ok(())
                });
                drop(_control);
                return Err(match err.as_str() {
                    "busy_compacting" => {
                        ControlError::new("busy_compacting", "Target is compacting")
                    }
                    "busy_streaming" => {
                        ControlError::new("already_streaming", "Target is streaming")
                    }
                    _ => control_err_from_send(err),
                });
            }
        }
        drop(_control);
        self.notify_control();
        let mut cancel = cancel;
        let mut timed_out = false;
        let mut cancelled = false;
        let mut final_status = "pending".to_string();
        let mut final_text = String::new();
        let mut final_error = None;
        let mut final_aborted = false;
        loop {
            let snapshot = self.inner.store.snapshot();
            if let Some(req) = snapshot.requests.get(&request_id)
                && req.is_terminal()
            {
                final_status = req.status.clone();
                final_text = req.result_text.clone().unwrap_or_default();
                final_error = req.error.clone();
                final_aborted = req.aborted;
                if final_status == "timed_out" {
                    timed_out = true;
                } else if final_status == "cancelled" {
                    cancelled = true;
                }
                break;
            }
            if std::time::Instant::now() >= deadline_inst(now, timeout_ms) {
                timed_out = true;
                break;
            }
            if let Some(rx) = cancel.as_mut()
                && *rx.borrow()
            {
                cancelled = true;
                break;
            }
            let sleep = tokio::time::sleep(Duration::from_millis(25));
            tokio::pin!(sleep);
            if let Some(rx) = cancel.as_mut() {
                let changed = rx.changed();
                tokio::pin!(changed);
                tokio::select! {
                    _ = self.inner.control_notify.notified() => {},
                    _ = sleep => {},
                    _ = changed => {},
                }
            } else {
                tokio::select! {
                    _ = self.inner.control_notify.notified() => {},
                    _ = sleep => {},
                }
            }
        }
        if timed_out || cancelled {
            self.cancel_internal_request(&request_id).await;
        }
        let (message_count, revision, last_preview) =
            if let Some((live, _)) = self.resolve_live(&target.session_id).await {
                let (messages, _) = live.session.get_messages_and_live_state().await;
                let preview = messages.iter().rev().find_map(|m| match m {
                    dipi_ai::types::AgentMessage::Assistant(a) => Some(a.text()),
                    _ => None,
                });
                (
                    messages.len(),
                    live.session.revision(),
                    preview.unwrap_or_default(),
                )
            } else {
                (0, 0, String::new())
            };
        let raw_text = if !final_text.is_empty() {
            final_text
        } else if timed_out || cancelled {
            last_preview
        } else {
            String::new()
        };
        let truncated = raw_text.len() > self.inner.policy.max_inline_result_bytes();
        let last_assistant_text =
            truncate_text(&raw_text, self.inner.policy.max_inline_result_bytes());
        let status = if timed_out || final_status == "timed_out" {
            "timedOut".into()
        } else if cancelled || final_status == "cancelled" {
            "cancelled".into()
        } else {
            match final_status.as_str() {
                "completed" => "completed",
                "aborted" => "targetAborted",
                "error" | "failed" => "targetError",
                "closed" => "targetClosed",
                other => other,
            }
            .to_string()
        };
        let aborted = final_aborted || status == "targetAborted";
        Ok(AskResult {
            session_id: target.session_id.clone(),
            status,
            timed_out,
            aborted,
            error_message: final_error,
            last_assistant_text,
            truncated,
            message_count,
            revision,
        })
    }
}
