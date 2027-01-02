use super::*;

pub(crate) fn control_err_from_send(err: String) -> ControlError {
    match err.as_str() {
        "queue_full" => ControlError::new("queue_full", "Target pending prompt limit reached"),
        "already_streaming" => ControlError::new("already_streaming", "Target is streaming"),
        "not_streaming" => ControlError::new("not_streaming", "Target is not streaming"),
        other => ControlError::invalid_argument(other),
    }
}

pub(crate) fn mode_str(mode: AggregateMode) -> &'static str {
    match mode {
        AggregateMode::All => "all",
        AggregateMode::Any => "any",
        AggregateMode::Quorum => "quorum",
    }
}

pub(crate) fn parse_timeout(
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

pub(crate) fn prompt_origin(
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

pub(crate) fn request_json(req: &RequestRecord, state: &crate::store::StoreState) -> Value {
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

pub(crate) fn group_json(group: &GroupRecord, state: &crate::store::StoreState) -> Value {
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

pub(crate) fn inbox_summary(m: &InboxRecord) -> InboxSummary {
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

pub(crate) fn inbox_message(m: &InboxRecord) -> InboxMessage {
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

pub(crate) fn validate_outgoing_payload(msg: &OutgoingMessage) -> Result<(), ControlError> {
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
                obj.insert(
                    "firstMessage".into(),
                    live.get("firstMessage")
                        .cloned()
                        .unwrap_or_else(|| json!("")),
                );
                obj.insert(
                    "isCompacting".into(),
                    live.get("isCompacting").cloned().unwrap_or(json!(false)),
                );
            }
            sessions.push(summary);
        }
        if !filter.live_only {
            for info in dipi_session::list_sessions_in_dir(&session_dir) {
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
    pub(crate) fn make_request_records(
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
            idempotency_key: spec
                .idempotency_key
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_string),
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

pub(crate) struct RequestSource {
    pub(crate) header_body: String,
    pub(crate) target_info: HashMap<String, (Option<String>, String)>,
}

impl RequestSource {
    pub(crate) fn target_file_for(&self, sid: &str) -> Option<String> {
        self.target_info.get(sid).and_then(|(f, _)| f.clone())
    }
    pub(crate) fn target_cwd_for(&self, sid: &str) -> String {
        self.target_info
            .get(sid)
            .map(|(_, c)| c.clone())
            .unwrap_or_default()
    }
}
