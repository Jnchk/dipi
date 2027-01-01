use crate::engine::{finalize_request_in_state, watch_result};
use crate::hub::{Hub, make_target_spec, parse_aggregate_targets, truncate_text};
use crate::store::{
    GroupRecord, InboxRecord, RequestRecord, WatchRecord, WatchTargetRecord, now_ms,
};
use async_trait::async_trait;
use dipi_core::agent::{PromptOrigin, PromptSendMode, QueuedPrompt};
use dipi_session_api::{
    AbortReceipt, AbortScope, AckReceipt, AggregateMode, AskResult, CancelWatchReceipt,
    ClearedQueueItem, CompactReceipt, ControlError, FailedTarget, InboxFilter, InboxMessage,
    InboxPage, InboxSummary, ListFilter, MessagePage, NotifyMode, OnTargetError, OutgoingMessage,
    QueueAction, QueueReceipt, ReplyReceipt, ReplySubmission, RequestCancelReceipt, RequestReceipt,
    RequestSpec, RequestStatusQuery, Requester, SendMode, SendReceipt, SessionControl, TargetSpec,
    WaitRequest, WaitResult, WatchFilter, WatchRequest, WatchResult, WatchSummary,
    WatchTargetResult,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const DEFAULT_LIST_LIMIT: usize = 50;
const MAX_LIST_LIMIT: usize = 200;
const MAX_MESSAGE_PAGE: usize = 500;
const DEFAULT_MESSAGE_PAGE: usize = 200;

fn control_err_from_send(err: String) -> ControlError {
    match err.as_str() {
        "queue_full" => ControlError::new("queue_full", "Target pending prompt limit reached"),
        "already_streaming" => ControlError::new("already_streaming", "Target is streaming"),
        "not_streaming" => ControlError::new("not_streaming", "Target is not streaming"),
        other => ControlError::invalid_argument(other),
    }
}

fn mode_str(mode: AggregateMode) -> &'static str {
    match mode {
        AggregateMode::All => "all",
        AggregateMode::Any => "any",
        AggregateMode::Quorum => "quorum",
    }
}

fn parse_timeout(
    raw: Option<u64>,
    default_ms: u64,
    max_ms: u64,
    label: &str,
) -> Result<u64, ControlError> {
    let value = raw.unwrap_or(default_ms);
    if value == 0 {
        return Err(ControlError::invalid_argument(format!(
            "{label} must be greater than 0"
        )));
    }
    Ok(value.min(max_ms.max(1)))
}

fn prompt_origin(
    session_id: String,
    session_name: Option<String>,
    chain: Vec<String>,
    depth: u32,
    callback_hops: u32,
    kind: &str,
) -> PromptOrigin {
    let mut origin = PromptOrigin::new(session_id);
    origin.session_name = session_name;
    origin.chain = chain;
    origin.depth = depth;
    origin.callback_hops = callback_hops;
    origin.kind = Some(kind.to_string());
    origin
}

fn request_json(req: &RequestRecord, state: &crate::store::StoreState) -> Value {
    let group = state.groups.get(&req.group_id);
    let delivery = group
        .and_then(|g| g.inbox_id.as_ref())
        .and_then(|id| state.inbox.iter().find(|m| &m.inbox_id == id))
        .map(|m| {
            json!({
                "inboxId": m.inbox_id,
                "delivered": m.delivered,
                "unread": m.unread,
                "acked": m.acked,
                "deliveryStatus": m.delivery_status,
            })
        });
    json!({
        "requestId": req.request_id,
        "groupId": req.group_id,
        "sessionId": req.target_session_id,
        "targetSessionId": req.target_session_id,
        "ownerSessionId": req.owner_session_id,
        "status": req.status,
        "active": req.status == "active",
        "slotActive": req.slot_active,
        "createdAt": req.created_at,
        "deadline": req.deadline,
        "startedAt": req.started_at,
        "finishedAt": req.finished_at,
        "result": req.result,
        "resultText": req.result_text,
        "error": req.error,
        "aborted": req.aborted,
        "failureReason": req.failure_reason,
        "inboxId": group.and_then(|g| g.inbox_id.clone()),
        "groupStatus": group.map(|g| g.status.clone()),
        "delivery": delivery,
    })
}

fn group_json(group: &GroupRecord, state: &crate::store::StoreState) -> Value {
    let requests: Vec<Value> = group
        .request_ids
        .iter()
        .filter_map(|id| state.requests.get(id))
        .map(|r| request_json(r, state))
        .collect();
    let delivery = group
        .inbox_id
        .as_ref()
        .and_then(|id| state.inbox.iter().find(|m| &m.inbox_id == id))
        .map(|m| {
            json!({
                "inboxId": m.inbox_id,
                "delivered": m.delivered,
                "unread": m.unread,
                "acked": m.acked,
                "deliveryStatus": m.delivery_status,
            })
        });
    json!({
        "groupId": group.group_id,
        "mode": group.mode,
        "status": group.status,
        "notified": group.notified,
        "cancelled": group.cancelled,
        "createdAt": group.created_at,
        "deadline": group.deadline,
        "finishedAt": group.finished_at,
        "result": group.result,
        "resultText": group.result_text,
        "inboxId": group.inbox_id,
        "requests": requests,
        "delivery": delivery,
    })
}

fn inbox_summary(m: &InboxRecord) -> InboxSummary {
    InboxSummary {
        inbox_id: m.inbox_id.clone(),
        kind: m.kind.clone(),
        owner_session_id: m.owner_session_id.clone(),
        from_session_id: m.from_session_id.clone(),
        request_id: m.request_id.clone(),
        group_id: m.group_id.clone(),
        watch_id: m.watch_id.clone(),
        status: m.status.clone(),
        preview: m.preview.clone(),
        truncated: m.truncated,
        unread: m.unread,
        acked: m.acked,
        delivered: m.delivered,
        created_at: m.created_at,
    }
}

fn inbox_message(m: &InboxRecord) -> InboxMessage {
    InboxMessage {
        inbox_id: m.inbox_id.clone(),
        kind: m.kind.clone(),
        owner_session_id: m.owner_session_id.clone(),
        from_session_id: m.from_session_id.clone(),
        request_id: m.request_id.clone(),
        group_id: m.group_id.clone(),
        watch_id: m.watch_id.clone(),
        status: m.status.clone(),
        result_text: m.result_text.clone(),
        result: m.result.clone(),
        truncated: m.truncated,
        full_ref: m.full_ref.clone(),
        unread: m.unread,
        acked: m.acked,
        delivered: m.delivered,
        created_at: m.created_at,
    }
}

fn validate_outgoing_payload(msg: &OutgoingMessage) -> Result<(), ControlError> {
    let images = Value::Array(
        msg.images
            .iter()
            .map(|img| {
                json!({
                    "data": img.data,
                    "mimeType": img.mime_type,
                })
            })
            .collect(),
    );
    dipi_client::presentation::attachments::validate_prompt_payload(&msg.message, Some(&images))
        .map_err(|e| ControlError::new("payload_too_large", e))
}

impl Hub {
    pub(crate) async fn list_sessions_internal(
        &self,
        req: &Requester,
        filter: ListFilter,
        launch_options: Option<&dipi_client::cli::CliArgs>,
        launch_cwd: Option<&std::path::Path>,
    ) -> Result<Value, ControlError> {
        self.policy_action_allowed(req, "list")?;
        let (agent_dir, custom_session_dir, _cwd) = self.launch_dirs(launch_options, launch_cwd);
        let session_dir = custom_session_dir.unwrap_or_else(|| agent_dir.join("sessions"));
        let live_values = self.list_live_values().await;
        let mut sessions: Vec<Value> = Vec::new();
        let mut live_ids = HashSet::new();
        let mut live_files = HashSet::new();
        for live in &live_values {
            let id = live.get("sessionId").and_then(Value::as_str).unwrap_or("");
            let file = live
                .get("sessionFile")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !id.is_empty() {
                live_ids.insert(id.to_string());
            }
            if !file.is_empty() {
                live_files.insert(file.to_string());
            }
            let cwd = live.get("cwd").and_then(Value::as_str).unwrap_or("");
            if !self.policy_target_allowed(req, id, cwd) {
                continue;
            }
            let mut summary = live.clone();
            if let Some(obj) = summary.as_object_mut() {
                obj.insert("live".into(), json!(true));
                obj.insert("id".into(), json!(id));
                obj.insert("path".into(), json!(file));
                obj.insert(
                    "name".into(),
                    live.get("sessionName").cloned().unwrap_or(Value::Null),
                );
                obj.insert(
                    "streaming".into(),
                    live.get("isStreaming").cloned().unwrap_or(json!(false)),
                );
                obj.insert("firstMessage".into(), json!(""));
                obj.insert(
                    "isCompacting".into(),
                    live.get("isCompacting").cloned().unwrap_or(json!(false)),
                );
            }
            sessions.push(summary);
        }
        if !filter.live_only {
            for info in dipi_core::session::list_sessions_in_dir(&session_dir) {
                if live_ids.contains(&info.id)
                    || live_files.contains(&info.path.to_string_lossy().to_string())
                {
                    continue;
                }
                if !self.policy_target_allowed(req, &info.id, &info.cwd) {
                    continue;
                }
                sessions.push(json!({
                    "sessionId": info.id,
                    "sessionFile": info.path.to_string_lossy(),
                    "sessionName": info.name,
                    "workspaceName": info.workspace_name,
                    "cwd": info.cwd,
                    "created": info.created,
                    "live": false,
                    "isStreaming": false,
                    "isCompacting": false,
                    "messageCount": info.message_count,
                    "pendingMessageCount": 0,
                    "id": info.id,
                    "path": info.path.to_string_lossy(),
                    "name": info.name,
                    "workspaceName": info.workspace_name,
                    "streaming": false,
                    "firstMessage": info.first_message,
                    "messageCount": info.message_count,
                    "createdAt": info.created,
                }));
            }
        }
        if let Some(query) = filter
            .filter
            .as_deref()
            .map(|q| q.trim().to_lowercase())
            .filter(|q| !q.is_empty())
        {
            sessions.retain(|s| {
                let mut hay = String::new();
                for key in [
                    "sessionId",
                    "sessionFile",
                    "sessionName",
                    "workspaceName",
                    "cwd",
                    "firstMessage",
                    "id",
                    "path",
                    "name",
                ] {
                    if let Some(v) = s.get(key).and_then(Value::as_str) {
                        hay.push_str(v);
                        hay.push(' ');
                    }
                }
                hay.to_lowercase().contains(&query)
            });
        }
        let total = sessions.len();
        let limit = filter
            .limit
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .min(MAX_LIST_LIMIT);
        let offset = filter.offset.unwrap_or(0);
        let page: Vec<Value> = sessions.into_iter().skip(offset).take(limit).collect();
        let has_more = offset.saturating_add(page.len()) < total;
        Ok(json!({
            "sessions": page,
            "total": total,
            "offset": offset,
            "hasMore": has_more,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn make_request_records(
        &self,
        state: &mut crate::store::StoreState,
        req: &Requester,
        spec: &RequestSpec,
        owner: Option<String>,
        chain: Vec<String>,
        depth: u32,
        callback_hops: u32,
        deadline: i64,
        source_header: &str,
        source: &RequestSource,
    ) -> Result<(GroupRecord, Vec<RequestRecord>), ControlError> {
        let group_id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let mode = spec.mode;
        let quorum = match mode {
            AggregateMode::Quorum => spec.quorum.or(Some(spec.requests.len())),
            _ => None,
        };
        let mut requests = Vec::new();
        for target in &spec.requests {
            let request_id = uuid::Uuid::new_v4().to_string();
            let seq = crate::store::ControlStore::next_seq(state);
            let envelope = format!(
                "[dipi request {request_id} from {source_label}]\nThis is a request from another session. Reply normally with your final answer (the server captures your final assistant text), or call session_reply with requestId \"{request_id}\" and result to submit a structured result.\n\n{}",
                target.message,
                source_label = source.header_body
            );
            let _ = source_header;
            requests.push(RequestRecord {
                request_id: request_id.clone(),
                group_id: group_id.clone(),
                owner_session_id: owner.clone(),
                requester_session_id: req.session_id().map(str::to_string),
                source_tool_call_id: req.source_tool_call_id().map(str::to_string),
                target_session_id: target.session_id.clone(),
                target_session_file: source.target_file_for(&target.session_id),
                target_cwd: source.target_cwd_for(&target.session_id),
                message: target.message.clone(),
                envelope,
                chain: chain.clone(),
                depth,
                callback_hops,
                notify: spec.notify,
                status: "queued".into(),
                slot_active: false,
                seq,
                created_at: now,
                deadline,
                started_at: None,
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
                ephemeral: false,
            });
        }
        let group = GroupRecord {
            group_id: group_id.clone(),
            owner_session_id: owner,
            requester_session_id: req.session_id().map(str::to_string),
            mode: mode_str(mode).to_string(),
            quorum,
            notify: spec.notify,
            on_target_error: spec.on_target_error.map(|v| match v {
                OnTargetError::FailFast => "fail_fast".into(),
                OnTargetError::Continue => "continue".into(),
            }),
            idempotency_key: spec.idempotency_key.clone(),
            request_ids: requests.iter().map(|r| r.request_id.clone()).collect(),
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
        Ok((group, requests))
    }
}

struct RequestSource {
    header_body: String,
    target_info: HashMap<String, (Option<String>, String)>,
}

impl RequestSource {
    fn target_file_for(&self, sid: &str) -> Option<String> {
        self.target_info.get(sid).and_then(|(f, _)| f.clone())
    }
    fn target_cwd_for(&self, sid: &str) -> String {
        self.target_info
            .get(sid)
            .map(|(_, c)| c.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl SessionControl for Hub {
    async fn list(&self, req: &Requester, filter: ListFilter) -> Result<Value, ControlError> {
        self.list_sessions_internal(req, filter, None, None).await
    }

    async fn inspect(&self, req: &Requester, target: &TargetSpec) -> Result<Value, ControlError> {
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

    async fn messages(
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

    async fn send(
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
        let header = self.source_header(req).await;
        let text = format!("{header}\n\n{}", msg.message);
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
            ) {
                Some(queue_id)
            } else {
                None
            },
            pending,
            revision: entry.session.revision(),
        })
    }

    async fn abort(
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

    async fn queue(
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

    async fn compact(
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

    async fn request(
        &self,
        req: &Requester,
        spec: RequestSpec,
    ) -> Result<RequestReceipt, ControlError> {
        self.policy_action_allowed(req, "request")?;
        if spec.requests.is_empty() {
            return Err(ControlError::invalid_argument(
                "session_request requires at least one target",
            ));
        }
        let max_targets = self.inner.policy.max_request_group_targets();
        if spec.requests.len() > max_targets {
            return Err(ControlError::new(
                "too_many_targets",
                format!("Too many request targets (max {max_targets})"),
            ));
        }
        let mut seen = HashSet::new();
        for target in &spec.requests {
            if !seen.insert(target.session_id.clone()) {
                return Err(ControlError::invalid_argument(format!(
                    "Duplicate request target: {}",
                    target.session_id
                )));
            }
            if target.message.trim().is_empty() {
                return Err(ControlError::invalid_argument(
                    "Request message cannot be empty",
                ));
            }
            if target.message.len() > self.inner.policy.max_message_bytes() {
                return Err(ControlError::new(
                    "payload_too_large",
                    format!(
                        "Request message exceeds maximum size of {} bytes",
                        self.inner.policy.max_message_bytes()
                    ),
                ));
            }
        }
        let (_, quorum) = parse_aggregate_targets(
            &spec
                .requests
                .iter()
                .map(|r| make_target_spec(&r.session_id))
                .collect::<Vec<_>>(),
            spec.mode,
            spec.quorum,
            spec.requests.len(),
        )?;
        let timeout_ms = parse_timeout(
            spec.timeout_ms,
            300_000,
            self.inner.policy.max_request_ms(),
            "timeoutMs",
        )?;
        let timeout_ms = timeout_ms.min(self.inner.policy.max_request_ms());
        let _ = quorum;
        let owner = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = spec.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden(
                        "Agent cannot specify a different ownerSessionId",
                    ));
                }
                Some(session_id.clone())
            }
            Requester::User => {
                if let Some(owner) = spec.owner_session_id.as_deref() {
                    let Some((_, state)) = self.resolve_live(owner).await else {
                        return Err(ControlError::new(
                            "session_not_live",
                            format!("Owner session is not live: {owner}"),
                        ));
                    };
                    let cwd = state.get("cwd").and_then(Value::as_str).unwrap_or("");
                    if !self.policy_target_allowed(req, owner, cwd) {
                        return Err(ControlError::forbidden("Owner session is not allowed"));
                    }
                }
                spec.owner_session_id.clone()
            }
        };
        let mut target_info = HashMap::new();
        let mut chain = Vec::new();
        let mut depth = 0u32;
        let mut base_hops = 0u32;
        for (idx, target) in spec.requests.iter().enumerate() {
            let (entry, state) = self
                .check_target(req, "request", &target.session_id, true)
                .await?;
            if idx == 0 && req.is_agent() {
                let (c, d, h) = self
                    .check_sync_chain(req, &target.session_id, "request")
                    .await?;
                chain = c;
                depth = d;
                base_hops = h;
            } else if req.is_agent() {
                // Target-specific cycle check while keeping the same root chain.
                let _ = self
                    .check_sync_chain(req, &target.session_id, "request")
                    .await?;
            }
            let file = state
                .get("sessionFile")
                .and_then(Value::as_str)
                .map(str::to_string);
            let cwd = state
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            target_info.insert(target.session_id.clone(), (file, cwd));
            let _ = entry;
        }
        let idempotency_key = spec.idempotency_key.as_ref().map(|key| match req {
            Requester::Agent { session_id, .. } => format!("agent:{session_id}:{key}"),
            Requester::User => format!("user:{key}"),
        });
        if let Some(key) = &idempotency_key {
            let snapshot = self.inner.store.snapshot();
            if let Some(group_id) = snapshot.dedup_idempotency.get(key)
                && let Some(group) = snapshot.groups.get(group_id)
            {
                let requests: Vec<dipi_session_api::RequestItemReceipt> = group
                    .request_ids
                    .iter()
                    .filter_map(|id| snapshot.requests.get(id))
                    .map(|r| dipi_session_api::RequestItemReceipt {
                        session_id: r.target_session_id.clone(),
                        request_id: r.request_id.clone(),
                        status: r.status.clone(),
                    })
                    .collect();
                return Ok(RequestReceipt {
                    group_id: group.group_id.clone(),
                    mode: spec.mode,
                    status: "accepted".into(),
                    requests,
                    created_at: group.created_at,
                    deadline: group.deadline,
                    revision: 0,
                });
            }
        }
        let header_body = match req {
            Requester::User => "user".to_string(),
            Requester::Agent { session_id, .. } => {
                let name = self
                    .resolve_live(session_id)
                    .await
                    .and_then(|(_, st)| {
                        st.get("sessionName")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "session".into());
                format!("session {name} ({session_id})")
            }
        };
        let source = RequestSource {
            header_body,
            target_info,
        };
        let source_header = self.source_header(req).await;
        let deadline = now_ms() + timeout_ms as i64;
        let created_at = now_ms();
        let receipt = self.inner.store.mutate(|state| {
            if let Some(key) = &idempotency_key
                && let Some(group_id) = state.dedup_idempotency.get(key).cloned()
                && let Some(group) = state.groups.get(&group_id)
            {
                let requests: Vec<dipi_session_api::RequestItemReceipt> = group
                    .request_ids
                    .iter()
                    .filter_map(|id| state.requests.get(id))
                    .map(|r| dipi_session_api::RequestItemReceipt {
                        session_id: r.target_session_id.clone(),
                        request_id: r.request_id.clone(),
                        status: r.status.clone(),
                    })
                    .collect();
                return Ok(RequestReceipt {
                    group_id: group.group_id.clone(),
                    mode: spec.mode,
                    status: "accepted".into(),
                    requests,
                    created_at: group.created_at,
                    deadline: group.deadline,
                    revision: 0,
                });
            }
            if let Requester::Agent { session_id, .. } = req {
                let pending = state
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
            let (group, requests) = self.make_request_records(
                state,
                req,
                &spec,
                owner.clone(),
                chain.clone(),
                depth,
                base_hops.saturating_add(1),
                deadline,
                &source_header,
                &source,
            )?;
            // Store caller callback_hops base separately for prompt propagation:
            // request prompt sees caller's hops; reply notification adds +1.
            for mut r in requests {
                r.callback_hops = base_hops;
                state.requests.insert(r.request_id.clone(), r);
            }
            let mut group = group;
            group.deadline = deadline;
            group.created_at = created_at;
            if let Some(key) = &idempotency_key {
                state
                    .dedup_idempotency
                    .insert(key.clone(), group.group_id.clone());
                state.dedup_created_at.insert(key.clone(), created_at);
            }
            let receipt = RequestReceipt {
                group_id: group.group_id.clone(),
                mode: spec.mode,
                status: "accepted".into(),
                requests: group
                    .request_ids
                    .iter()
                    .filter_map(|id| state.requests.get(id))
                    .map(|r| dipi_session_api::RequestItemReceipt {
                        session_id: r.target_session_id.clone(),
                        request_id: r.request_id.clone(),
                        status: "queued".into(),
                    })
                    .collect(),
                created_at: group.created_at,
                deadline: group.deadline,
                revision: 0,
            };
            state.groups.insert(group.group_id.clone(), group);
            Ok(receipt)
        })?;
        self.notify_control();
        self.sync_leases().await;
        Ok(receipt)
    }

    async fn request_status(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<Value, ControlError> {
        let snapshot = self.inner.store.snapshot();
        if let Some(id) = query.request_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(request) = snapshot.requests.get(id) else {
                return Err(ControlError::new("request_not_found", "Request not found"));
            };
            if let Requester::Agent { session_id, .. } = req
                && request.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request belongs to another session",
                ));
            }
            return Ok(request_json(request, &snapshot));
        }
        if let Some(id) = query.group_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(group) = snapshot.groups.get(id) else {
                return Err(ControlError::new(
                    "request_not_found",
                    "Request group not found",
                ));
            };
            if let Requester::Agent { session_id, .. } = req
                && group.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request group belongs to another session",
                ));
            }
            return Ok(group_json(group, &snapshot));
        }
        Err(ControlError::invalid_argument(
            "session_request_status requires requestId or groupId",
        ))
    }

    async fn request_cancel(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<RequestCancelReceipt, ControlError> {
        let snapshot = self.inner.store.snapshot();
        if let Some(request_id) = query.request_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(request) = snapshot.requests.get(request_id) else {
                return Err(ControlError::new("request_not_found", "Request not found"));
            };
            if let Requester::Agent { session_id, .. } = req
                && request.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request belongs to another session",
                ));
            }
            let cancelled = self.inner.store.mutate(|state| {
                let Some(r) = state.requests.get_mut(request_id) else {
                    return Ok(false);
                };
                if r.is_terminal() {
                    return Ok(r.status == "cancelled");
                }
                r.status = "cancelled".into();
                r.failure_reason = Some("cancelled".into());
                r.finished_at = Some(now_ms());
                let gid = r.group_id.clone();
                if let Some(g) = state.groups.get_mut(&gid) {
                    let all_cancelled = g.request_ids.iter().all(|id| {
                        state
                            .requests
                            .get(id)
                            .is_some_and(|rr| rr.status == "cancelled")
                    });
                    if g.status == "pending" && all_cancelled {
                        g.status = "cancelled".into();
                        g.finished_at = Some(now_ms());
                        g.cancelled = true;
                        g.notified = true;
                    }
                }
                Ok(true)
            })?;
            self.notify_control();
            return Ok(RequestCancelReceipt {
                request_id: Some(request_id.to_string()),
                group_id: None,
                cancelled,
                affected: if cancelled {
                    vec![request_id.to_string()]
                } else {
                    Vec::new()
                },
            });
        }
        if let Some(group_id) = query.group_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(group) = snapshot.groups.get(group_id) else {
                return Err(ControlError::new(
                    "request_not_found",
                    "Request group not found",
                ));
            };
            if let Requester::Agent { session_id, .. } = req
                && group.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request group belongs to another session",
                ));
            }
            let affected = self.inner.store.mutate(|state| {
                let mut affected = Vec::new();
                let ids = state
                    .groups
                    .get(group_id)
                    .map(|g| g.request_ids.clone())
                    .unwrap_or_default();
                for id in ids {
                    if let Some(r) = state.requests.get_mut(&id)
                        && !r.is_terminal()
                    {
                        r.status = "cancelled".into();
                        r.failure_reason = Some("cancelled".into());
                        r.finished_at = Some(now_ms());
                        affected.push(id);
                    }
                }
                if let Some(g) = state.groups.get_mut(group_id)
                    && g.status == "pending"
                {
                    g.status = "cancelled".into();
                    g.finished_at = Some(now_ms());
                    g.cancelled = true;
                    g.notified = true;
                }
                Ok(affected)
            })?;
            self.notify_control();
            return Ok(RequestCancelReceipt {
                request_id: None,
                group_id: Some(group_id.to_string()),
                cancelled: true,
                affected,
            });
        }
        Err(ControlError::invalid_argument(
            "session_request_cancel requires requestId or groupId",
        ))
    }

    async fn reply(
        &self,
        req: &Requester,
        submission: ReplySubmission,
    ) -> Result<ReplyReceipt, ControlError> {
        let Requester::Agent { session_id, .. } = req else {
            return Err(ControlError::forbidden(
                "Users cannot submit session_reply for a target session",
            ));
        };
        let request_id = submission.request_id.trim();
        if request_id.is_empty() {
            return Err(ControlError::invalid_argument("requestId is required"));
        }
        let raw_result = match &submission.result {
            Value::String(s) => s.clone(),
            other => serde_json::to_string(other).unwrap_or_default(),
        };
        if raw_result.len() > self.inner.policy.max_stored_result_bytes() {
            return Err(ControlError::new(
                "payload_too_large",
                format!(
                    "Reply result exceeds maximum size of {} bytes",
                    self.inner.policy.max_stored_result_bytes()
                ),
            ));
        }
        let mut duplicate = false;
        self.inner.store.mutate(|state| {
            let Some(request) = state.requests.get(request_id).cloned() else {
                return Err(ControlError::new("request_not_found", "Request not found"));
            };
            if request.target_session_id != *session_id {
                return Err(ControlError::forbidden(
                    "Only the active target session may reply to this request",
                ));
            }
            if let Some(existing) = &request.explicit_reply {
                if existing == &submission.result {
                    duplicate = true;
                    return Ok(());
                }
                return Err(ControlError::new(
                    "request_already_finalized",
                    "Request already finalized with a different result",
                ));
            }
            if request.is_terminal() {
                return Err(ControlError::new(
                    "request_already_finalized",
                    "Request already finalized",
                ));
            }
            if !request.slot_active || request.status != "active" {
                return Err(ControlError::new(
                    "request_not_active",
                    "Request is not active on this target",
                ));
            }
            if let Some(r) = state.requests.get_mut(request_id) {
                r.explicit_reply = Some(submission.result.clone());
            }
            finalize_request_in_state(
                state,
                &self.inner.policy,
                request_id,
                "completed",
                Some(submission.result.clone()),
                None,
                false,
                None,
                Some(raw_result.clone()),
                false,
                false,
            );
            Ok(())
        })?;
        self.notify_control();
        Ok(ReplyReceipt {
            request_id: request_id.to_string(),
            accepted: true,
            duplicate,
        })
    }

    async fn inbox_list(
        &self,
        req: &Requester,
        filter: InboxFilter,
    ) -> Result<InboxPage, ControlError> {
        self.policy_action_allowed(req, "inbox")?;
        let owner_filter = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = filter.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden("Inbox belongs to another session"));
                }
                Some(session_id.clone())
            }
            // Authenticated User callers may inspect the whole inbox or
            // explicitly filter to one owner; Agent callers are always pinned
            // to their own session above.
            Requester::User => filter.owner_session_id.clone(),
        };
        let snapshot = self.inner.store.snapshot();
        let filtered: Vec<&InboxRecord> = snapshot
            .inbox
            .iter()
            .filter(|m| {
                if let Some(owner) = &owner_filter
                    && m.owner_session_id.as_deref() != Some(owner.as_str())
                {
                    return false;
                }
                if owner_filter.is_none() && m.owner_session_id.is_none() {
                    return false;
                }
                !filter.unread_only || m.unread
            })
            .collect();
        let total = filtered.len();
        let limit = filter.limit.unwrap_or(50).min(200);
        let offset = filter.offset.unwrap_or(0);
        let messages: Vec<InboxSummary> = filtered
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(inbox_summary)
            .collect();
        let has_more = offset.saturating_add(messages.len()) < total;
        Ok(InboxPage {
            messages,
            total,
            has_more,
        })
    }

    async fn inbox_read(
        &self,
        req: &Requester,
        inbox_id: &str,
    ) -> Result<InboxMessage, ControlError> {
        self.policy_action_allowed(req, "inbox")?;
        // Read and mark unread=false atomically.
        self.inner.store.mutate(|state| {
            let Some(pos) = state.inbox.iter().position(|m| m.inbox_id == inbox_id) else {
                return Err(ControlError::new(
                    "inbox_not_found",
                    "Inbox message not found",
                ));
            };
            let owner = state.inbox[pos].owner_session_id.clone();
            if let Requester::Agent { session_id, .. } = req
                && owner.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Inbox message belongs to another session",
                ));
            }
            state.inbox[pos].unread = false;
            Ok(inbox_message(&state.inbox[pos]))
        })
    }

    async fn inbox_ack(&self, req: &Requester, inbox_id: &str) -> Result<AckReceipt, ControlError> {
        self.policy_action_allowed(req, "inbox")?;
        self.inner.store.mutate(|state| {
            let Some(msg) = state.inbox.iter_mut().find(|m| m.inbox_id == inbox_id) else {
                return Err(ControlError::new(
                    "inbox_not_found",
                    "Inbox message not found",
                ));
            };
            if let Requester::Agent { session_id, .. } = req
                && msg.owner_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Inbox message belongs to another session",
                ));
            }
            msg.acked = true;
            msg.unread = false;
            if !msg.delivered {
                // Acking a queued/offline notification archives it permanently;
                // it must not be auto-injected later when the owner becomes live.
                msg.delivery_status = "acked".into();
            }
            Ok(())
        })?;
        self.notify_control();
        Ok(AckReceipt {
            inbox_id: inbox_id.to_string(),
            acked: true,
        })
    }

    async fn watch(
        &self,
        req: &Requester,
        request: WatchRequest,
    ) -> Result<WatchResult, ControlError> {
        self.policy_action_allowed(req, "watch")?;
        if request.targets.is_empty() {
            return Err(ControlError::invalid_argument(
                "session_watch requires at least one target",
            ));
        }
        let max_targets = self.inner.policy.max_watch_targets_per_watch();
        if request.targets.len() > max_targets {
            return Err(ControlError::new(
                "too_many_targets",
                format!("Too many watch targets (max {max_targets})"),
            ));
        }
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for target in &request.targets {
            if !seen.insert(target.session_id.clone()) {
                continue;
            }
            unique.push(target.clone());
        }
        let (_, quorum) =
            parse_aggregate_targets(&unique, request.mode, request.quorum, unique.len())?;
        let timeout_ms = parse_timeout(
            request.timeout_ms,
            300_000,
            self.inner.policy.max_watch_ms(),
            "timeoutMs",
        )?;
        let on_error = OnTargetError::parse(
            request.on_target_error.map(|v| match v {
                OnTargetError::FailFast => "fail_fast",
                OnTargetError::Continue => "continue",
            }),
            unique.len(),
        )?;
        let owner = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = request.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden(
                        "Agent cannot specify a different notifySessionId",
                    ));
                }
                Some(session_id.clone())
            }
            Requester::User => request.owner_session_id.clone(),
        };
        if let Some(owner_id) = owner.as_deref() {
            if let Some((_, st)) = self.resolve_live(owner_id).await {
                let cwd = st.get("cwd").and_then(Value::as_str).unwrap_or("");
                if !self.policy_target_allowed(req, owner_id, cwd) {
                    return Err(ControlError::forbidden("Notify session is not allowed"));
                }
            } else if request.owner_session_id.is_some() {
                return Err(ControlError::new(
                    "session_not_live",
                    format!("Notify session is not live: {owner_id}"),
                ));
            }
        }
        let (_, _, caller_hops) = self.caller_origin(req).await;
        if req.is_agent() && caller_hops >= self.inner.policy.max_callback_hops() {
            return Err(ControlError::new(
                "max_callback_hops_exceeded",
                format!(
                    "Callback hops exceed maximum {}",
                    self.inner.policy.max_callback_hops()
                ),
            ));
        }
        let mut targets = Vec::new();
        for target in &unique {
            let (entry, state) = self
                .check_target(req, "watch", &target.session_id, true)
                .await?;
            let summary = self.live_summary(&entry).await;
            let baseline_revision = entry.session.revision();
            let baseline_message_count = summary
                .get("messageCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let condition = target_condition(
                request.until,
                target,
                &summary,
                entry.session.is_streaming(),
                entry
                    .session
                    .is_compacting
                    .load(std::sync::atomic::Ordering::SeqCst),
                entry.session.pending_count().await,
                baseline_revision,
                baseline_revision,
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
                baseline_revision,
                baseline_message_count,
                baseline_error_seq: entry.session.error_seq(),
                baseline_abort_seq: entry.session.abort_seq(),
                since_revision: target.since_revision,
                since_message_count: target.since_message_count,
                status: if condition {
                    "satisfied".into()
                } else {
                    "active".into()
                },
                revision: baseline_revision,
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
        let satisfied = targets.iter().filter(|t| t.status == "satisfied").count();
        let active = targets.len().saturating_sub(satisfied);
        let immediate = match request.mode {
            AggregateMode::All => satisfied == targets.len(),
            AggregateMode::Any => satisfied > 0,
            AggregateMode::Quorum => satisfied >= quorum.unwrap_or(unique.len()),
        };
        let watch_id = uuid::Uuid::new_v4().to_string();
        if immediate {
            let result = WatchResult {
                status: "satisfied".into(),
                watch_id: None,
                mode: request.mode,
                satisfied_count: satisfied,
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
                failed_targets: Vec::new(),
                revision: targets.iter().map(|t| t.revision).max().unwrap_or(0),
            };
            return Ok(result);
        }
        let now = now_ms();
        let timeout_norm = timeout_ms as i64;
        let record = WatchRecord {
            watch_id: watch_id.clone(),
            owner_session_id: owner,
            targets,
            mode: mode_str(request.mode).to_string(),
            quorum,
            until: match request.until {
                dipi_session_api::WaitUntil::Idle => "idle",
                dipi_session_api::WaitUntil::Settled => "settled",
                dipi_session_api::WaitUntil::CompactionDone => "compaction_done",
                dipi_session_api::WaitUntil::RevisionChanged => "revision_changed",
                dipi_session_api::WaitUntil::QuestionPending => "question_pending",
            }
            .to_string(),
            timeout_ms,
            notify: request.notify,
            on_target_error: Some(match on_error {
                OnTargetError::FailFast => "fail_fast".into(),
                OnTargetError::Continue => "continue".into(),
            }),
            callback_hops: caller_hops.saturating_add(1),
            status: "pending".into(),
            created_at: now,
            deadline: now + timeout_norm,
            completed_at: None,
            expires_at: now + timeout_norm + 5 * 60 * 1000,
            result: None,
            inbox_id: None,
            final_notified: false,
        };
        let result_for_return = WatchResult {
            status: "pending".into(),
            watch_id: Some(watch_id.clone()),
            mode: request.mode,
            satisfied_count: satisfied,
            targets: record
                .targets
                .iter()
                .map(|t| WatchTargetResult {
                    session_id: t.session_id.clone(),
                    status: t.status.clone(),
                    state: t.state.clone(),
                    revision: t.revision,
                    last_assistant_text_preview: t.last_assistant_text_preview.clone(),
                    error: None,
                    aborted: false,
                })
                .collect(),
            failed_targets: Vec::new(),
            revision: record.targets.iter().map(|t| t.revision).max().unwrap_or(0),
        };
        let _ = active;
        self.inner.store.mutate(|state| {
            let owner_id = record.owner_session_id.as_deref();
            let owner_pending = state
                .watches
                .values()
                .filter(|w| {
                    w.is_pending()
                        && owner_id.is_some_and(|o| w.owner_session_id.as_deref() == Some(o))
                })
                .count();
            if owner_id.is_some() && owner_pending >= self.inner.policy.max_watches_per_session() {
                return Err(ControlError::new(
                    "watch_limit",
                    format!(
                        "Active watch limit reached for session (max {})",
                        self.inner.policy.max_watches_per_session()
                    ),
                ));
            }
            let global_pending = state.watches.values().filter(|w| w.is_pending()).count();
            if global_pending >= self.inner.policy.max_watches_global() {
                return Err(ControlError::new(
                    "watch_limit",
                    format!(
                        "Global active watch limit reached (max {})",
                        self.inner.policy.max_watches_global()
                    ),
                ));
            }
            state.watches.insert(watch_id.clone(), record);
            Ok(())
        })?;
        self.notify_control();
        self.sync_leases().await;
        Ok(result_for_return)
    }

    async fn watch_cancel(
        &self,
        req: &Requester,
        watch_id: &str,
    ) -> Result<CancelWatchReceipt, ControlError> {
        self.policy_action_allowed(req, "watch_cancel")?;
        let snapshot = self.inner.store.snapshot();
        let Some(watch) = snapshot.watches.get(watch_id) else {
            return Err(ControlError::new("watch_not_found", "Watch not found"));
        };
        if let Requester::Agent { session_id, .. } = req
            && watch.owner_session_id.as_deref() != Some(session_id.as_str())
        {
            return Err(ControlError::forbidden("Watch belongs to another session"));
        }
        let cancelled = self.inner.store.mutate(|state| {
            let Some(w) = state.watches.get_mut(watch_id) else {
                return Ok(false);
            };
            if !w.is_pending() {
                return Ok(true);
            }
            let result = watch_result(w, &w.targets, "cancelled");
            w.status = "cancelled".into();
            w.completed_at = Some(now_ms());
            w.expires_at = now_ms() + 5 * 60 * 1000;
            w.result = Some(result);
            w.final_notified = true;
            Ok(true)
        })?;
        self.notify_control();
        Ok(CancelWatchReceipt {
            watch_id: watch_id.to_string(),
            cancelled,
        })
    }

    async fn watch_list(
        &self,
        req: &Requester,
        filter: WatchFilter,
    ) -> Result<Value, ControlError> {
        self.policy_action_allowed(req, "watch_list")?;
        let owner_filter = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = filter.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden("Watch belongs to another session"));
                }
                Some(session_id.clone())
            }
            Requester::User => filter.owner_session_id.clone(),
        };
        let snapshot = self.inner.store.snapshot();
        let mut watches: Vec<&WatchRecord> = snapshot
            .watches
            .values()
            .filter(|w| {
                if let Some(owner) = &owner_filter {
                    w.owner_session_id.as_deref() == Some(owner.as_str())
                } else {
                    true
                }
            })
            .collect();
        watches.sort_by_key(|w| std::cmp::Reverse(w.created_at));
        let limit = filter.limit.unwrap_or(50).min(200);
        let total = watches.len();
        let list: Vec<WatchSummary> = watches
            .into_iter()
            .take(limit)
            .map(|w| WatchSummary {
                watch_id: w.watch_id.clone(),
                owner_session_id: w.owner_session_id.clone(),
                targets: w.targets.iter().map(|t| t.session_id.clone()).collect(),
                mode: AggregateMode::parse(Some(&w.mode)).unwrap_or_default(),
                until: dipi_session_api::WaitUntil::parse(Some(&w.until))
                    .unwrap_or(dipi_session_api::WaitUntil::Idle),
                status: w.status.clone(),
                created_at: w.created_at,
                expires_at: w.expires_at,
                result_summary: w
                    .result
                    .as_ref()
                    .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null),
            })
            .collect();
        Ok(json!({ "watches": list, "total": total }))
    }

    async fn wait(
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
        let (_, quorum) =
            parse_aggregate_targets(&wait.targets, wait.mode, wait.quorum, wait.targets.len())?;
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
            wait.targets.len(),
        )?;
        let mut targets = Vec::new();
        let mut guards: Vec<crate::hub::LeaseGuard> = Vec::new();
        for target in &wait.targets {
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

    async fn ask(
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

fn inner_notify(hub: &Hub) -> impl std::future::Future<Output = ()> + '_ {
    hub.inner.control_notify.notified()
}

fn deadline_inst(created_ms: i64, timeout_ms: u64) -> std::time::Instant {
    let now = now_ms();
    let remaining = (created_ms + timeout_ms as i64 - now).max(0) as u64;
    std::time::Instant::now() + Duration::from_millis(remaining)
}

impl Hub {
    async fn cancel_internal_request(&self, request_id: &str) {
        let _ = self.inner.store.mutate(|state| {
            if let Some(r) = state.requests.get_mut(request_id)
                && !r.is_terminal()
            {
                r.status = "cancelled".into();
                r.failure_reason = Some("ask_cancelled".into());
                r.finished_at = Some(now_ms());
                let gid = r.group_id.clone();
                if let Some(g) = state.groups.get_mut(&gid)
                    && g.status == "pending"
                {
                    g.status = "cancelled".into();
                    g.finished_at = Some(now_ms());
                    g.cancelled = true;
                    g.notified = true;
                }
            }
            Ok(())
        });
        self.notify_control();
    }
}

#[allow(clippy::too_many_arguments)]
fn target_condition(
    until: dipi_session_api::WaitUntil,
    target: &TargetSpec,
    summary: &Value,
    streaming: bool,
    compacting: bool,
    pending_count: usize,
    revision: u64,
    baseline_revision: u64,
    baseline_message_count: u64,
) -> bool {
    match until {
        dipi_session_api::WaitUntil::Idle => !streaming && !compacting,
        dipi_session_api::WaitUntil::Settled => !streaming && !compacting && pending_count == 0,
        dipi_session_api::WaitUntil::CompactionDone => {
            !compacting
                && summary
                    .get("compaction")
                    .and_then(|c| c.get("status"))
                    .and_then(Value::as_str)
                    .is_none_or(|s| matches!(s, "done" | "cancelled" | "error"))
        }
        dipi_session_api::WaitUntil::RevisionChanged => {
            let revision_baseline = target.since_revision.unwrap_or(baseline_revision);
            let message_baseline = target.since_message_count.unwrap_or(baseline_message_count);
            let message_count = summary
                .get("messageCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            revision > revision_baseline || message_count > message_baseline
        }
        dipi_session_api::WaitUntil::QuestionPending => summary
            .get("questionPending")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;
    use dipi_session_api::{NotifyMode, RequestSpec, RequestTarget, SessionControlPolicy};
    use std::sync::Arc;

    async fn test_hub(policy: SessionControlPolicy) -> (Arc<Hub>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .policy(policy)
            .build()
            .await
            .unwrap();
        (hub, root)
    }

    async fn create_live(hub: &Arc<Hub>, cwd: &std::path::Path) -> String {
        let (entry, state, _) = hub
            .create_session(serde_json::json!({}), cwd.to_string_lossy().into_owned())
            .await
            .unwrap();
        let _ = entry;
        state["sessionId"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn concurrent_request_idempotency_returns_same_group_without_duplicate_error() {
        let (hub, root) = test_hub(SessionControlPolicy::default()).await;
        let target = create_live(&hub, root.path()).await;
        let requester = create_live(&hub, root.path()).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let hub = hub.clone();
            let requester = requester.clone();
            let target = target.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                hub.request(
                    &Requester::agent(requester),
                    RequestSpec {
                        requests: vec![RequestTarget {
                            session_id: target,
                            message: "hello".into(),
                        }],
                        mode: dipi_session_api::AggregateMode::All,
                        quorum: None,
                        timeout_ms: Some(5_000),
                        notify: NotifyMode::None,
                        on_target_error: None,
                        idempotency_key: Some("same-key".into()),
                        owner_session_id: None,
                    },
                )
                .await
            }));
        }
        let mut group_ids = Vec::new();
        for task in tasks {
            let result = task
                .await
                .unwrap()
                .expect("idempotent request should succeed");
            group_ids.push(result.group_id);
        }
        assert!(group_ids.windows(2).all(|w| w[0] == w[1]), "{group_ids:?}");
        assert_eq!(hub.control_store().snapshot().groups.len(), 1);
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn concurrent_watch_creation_enforces_global_limit() {
        let policy = SessionControlPolicy {
            max_watches_global: Some(1),
            ..Default::default()
        };
        let (hub, root) = test_hub(policy).await;
        let target = create_live(&hub, root.path()).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let hub = hub.clone();
            let target = target.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                hub.watch(
                    &Requester::User,
                    WatchRequest {
                        targets: vec![TargetSpec {
                            session_id: target,
                            since_revision: None,
                            since_message_count: None,
                        }],
                        mode: dipi_session_api::AggregateMode::All,
                        quorum: None,
                        until: dipi_session_api::WaitUntil::RevisionChanged,
                        timeout_ms: Some(5_000),
                        notify: NotifyMode::None,
                        on_target_error: None,
                        owner_session_id: None,
                    },
                )
                .await
            }));
        }
        let mut ok = 0usize;
        let mut limited = 0usize;
        for task in tasks {
            match task.await.unwrap() {
                Ok(result) if result.watch_id.is_some() => ok += 1,
                Err(e) if e.code == "watch_limit" => limited += 1,
                other => panic!("unexpected watch result: {other:?}"),
            }
        }
        assert_eq!(ok, 1, "only one active watch should be allowed");
        assert_eq!(limited, 7);
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}
