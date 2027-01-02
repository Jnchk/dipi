use super::params::*;
use super::*;

struct CancelBridge {
    rx: tokio::sync::watch::Receiver<bool>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl CancelBridge {
    fn new(cancel: &dipi_ai::CancelToken) -> Self {
        let (tx, rx) = tokio::sync::watch::channel(false);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let cancel = cancel.clone();
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = tx.send(true);
                }
                _ = stop_rx => {}
            }
        });
        Self {
            rx,
            stop: Some(stop_tx),
            task,
        }
    }

    fn receiver(&self) -> tokio::sync::watch::Receiver<bool> {
        self.rx.clone()
    }
}

impl Drop for CancelBridge {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.task.abort();
    }
}

pub(crate) async fn handle(
    hub: &Arc<Hub>,
    requester: &Requester,
    launch: &RpcLaunchContext,
    id: Option<Value>,
    command: String,
    value: Value,
    cancel: Option<&dipi_ai::CancelToken>,
) -> Value {
    let err = |code: &str, message: String| -> Value {
        response_error(id.clone(), &command, Some(code), message)
    };
    let err_control = |e: ControlError| -> Value {
        response_error(id.clone(), &command, Some(&e.code), e.message)
    };
    let _ = (
        hub,
        requester,
        launch,
        &id,
        &command,
        &value,
        &err,
        &err_control,
    );
    match command.as_str() {
        "session_watch" => {
            let targets = match parse_targets(&value, "targets") {
                Ok(t) => t,
                Err(e) => return err_control(e),
            };
            let mode = match parse_mode(&value, "mode") {
                Ok(m) => m,
                Err(e) => return err_control(e),
            };
            let quorum = as_u64(&value, "quorum").map(|v| v as usize);
            if let Err(e) = parse_aggregate_targets(&targets, mode, quorum, targets.len()) {
                return err_control(e);
            }
            let until = match parse_until(&value) {
                Ok(u) => u,
                Err(e) => return err_control(e),
            };
            let notify = match parse_notify(&value) {
                Ok(n) => n,
                Err(e) => return err_control(e),
            };
            let on_target_error = match parse_on_target_error(&value, targets.len()) {
                Ok(v) => v,
                Err(e) => return err_control(e),
            };
            let request = WatchRequest {
                targets,
                mode,
                quorum,
                until,
                timeout_ms: as_u64(&value, "timeoutMs"),
                notify,
                on_target_error,
                owner_session_id: as_str(&value, "notifySessionId").map(str::to_string),
            };
            match hub.watch(requester, request).await {
                Ok(result) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(result).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_watch_cancel" => {
            let Some(watch_id) = as_str(&value, "watchId") else {
                return err(
                    "invalid_argument",
                    "session_watch_cancel requires watchId".into(),
                );
            };
            match hub.watch_cancel(requester, watch_id).await {
                Ok(r) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(r).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_watch_list" => {
            let filter = WatchFilter {
                owner_session_id: as_str(&value, "ownerSessionId").map(str::to_string),
                limit: as_u64(&value, "limit").map(|v| v as usize),
            };
            match hub.watch_list(requester, filter).await {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_wait" => {
            let targets = match parse_targets(&value, "targets") {
                Ok(t) => t,
                Err(e) => return err_control(e),
            };
            let mode = match parse_mode(&value, "mode") {
                Ok(m) => m,
                Err(e) => return err_control(e),
            };
            let quorum = as_u64(&value, "quorum").map(|v| v as usize);
            let until = match parse_until(&value) {
                Ok(u) => u,
                Err(e) => return err_control(e),
            };
            let on_target_error = match parse_on_target_error(&value, targets.len()) {
                Ok(v) => v,
                Err(e) => return err_control(e),
            };
            let request = WaitRequest {
                targets,
                mode,
                quorum,
                until,
                timeout_ms: as_u64(&value, "timeoutMs"),
                on_target_error,
            };
            let bridge = cancel.map(CancelBridge::new);
            match hub
                .wait(
                    requester,
                    request,
                    bridge.as_ref().map(CancelBridge::receiver),
                )
                .await
            {
                Ok(result) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(result).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_request" => {
            let targets: Vec<dipi_session_api::RequestTarget> =
                if let Some(array) = value.get("requests").and_then(Value::as_array) {
                    let mut out = Vec::new();
                    for item in array {
                        let sid = item.get("sessionId").and_then(Value::as_str).unwrap_or("");
                        let message = item.get("message").and_then(Value::as_str).unwrap_or("");
                        if sid.is_empty() || message.trim().is_empty() {
                            return err(
                                "invalid_argument",
                                "Each request needs sessionId and message".into(),
                            );
                        }
                        out.push(dipi_session_api::RequestTarget {
                            session_id: sid.to_string(),
                            message: message.to_string(),
                        });
                    }
                    out
                } else if let (Some(sid), Some(message)) =
                    (as_str(&value, "sessionId"), as_str(&value, "message"))
                {
                    vec![dipi_session_api::RequestTarget {
                        session_id: sid.to_string(),
                        message: message.to_string(),
                    }]
                } else {
                    return err(
                        "invalid_argument",
                        "session_request requires requests or sessionId+message".into(),
                    );
                };
            let mode = match parse_mode(&value, "mode") {
                Ok(m) => m,
                Err(e) => return err_control(e),
            };
            let quorum = as_u64(&value, "quorum").map(|v| v as usize);
            if let Err(e) = parse_aggregate_targets(
                &targets
                    .iter()
                    .map(|t| TargetSpec {
                        session_id: t.session_id.clone(),
                        since_revision: None,
                        since_message_count: None,
                    })
                    .collect::<Vec<_>>(),
                mode,
                quorum,
                targets.len(),
            ) {
                return err_control(e);
            }
            let notify = match parse_notify(&value) {
                Ok(n) => n,
                Err(e) => return err_control(e),
            };
            let on_target_error = match parse_on_target_error(&value, targets.len()) {
                Ok(v) => v,
                Err(e) => return err_control(e),
            };
            let spec = RequestSpec {
                requests: targets,
                mode,
                quorum,
                timeout_ms: as_u64(&value, "timeoutMs"),
                notify,
                on_target_error,
                idempotency_key: as_str(&value, "idempotencyKey").map(str::to_string),
                owner_session_id: as_str(&value, "ownerSessionId").map(str::to_string),
            };
            match hub.request(requester, spec).await {
                Ok(r) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(r).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_reply" => {
            let Some(request_id) = as_str(&value, "requestId") else {
                return err(
                    "invalid_argument",
                    "session_reply requires requestId".into(),
                );
            };
            let result = value.get("result").cloned().unwrap_or(Value::Null);
            match hub
                .reply(
                    requester,
                    dipi_session_api::ReplySubmission {
                        request_id: request_id.to_string(),
                        result,
                    },
                )
                .await
            {
                Ok(r) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(r).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_request_status" => {
            let query = RequestStatusQuery {
                request_id: as_str(&value, "requestId").map(str::to_string),
                group_id: as_str(&value, "groupId").map(str::to_string),
            };
            match hub.request_status(requester, query).await {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_request_cancel" => {
            let query = RequestStatusQuery {
                request_id: as_str(&value, "requestId").map(str::to_string),
                group_id: as_str(&value, "groupId").map(str::to_string),
            };
            match hub.request_cancel(requester, query).await {
                Ok(r) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(r).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_inbox_list" => {
            let filter = InboxFilter {
                owner_session_id: as_str(&value, "ownerSessionId").map(str::to_string),
                unread_only: as_bool(&value, "unreadOnly"),
                limit: as_u64(&value, "limit").map(|v| v as usize),
                offset: as_u64(&value, "offset").map(|v| v as usize),
            };
            match hub.inbox_list(requester, filter).await {
                Ok(page) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(page).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_inbox_read" => {
            let Some(inbox_id) = as_str(&value, "inboxId") else {
                return err(
                    "invalid_argument",
                    "session_inbox_read requires inboxId".into(),
                );
            };
            match hub.inbox_read(requester, inbox_id).await {
                Ok(msg) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(msg).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_inbox_ack" => {
            let Some(inbox_id) = as_str(&value, "inboxId") else {
                return err(
                    "invalid_argument",
                    "session_inbox_ack requires inboxId".into(),
                );
            };
            match hub.inbox_ack(requester, inbox_id).await {
                Ok(r) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(r).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_ask" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => return err("invalid_argument", "session_ask requires sessionId".into()),
            };
            let Some(message) = as_str(&value, "message").map(str::to_string) else {
                return err("invalid_argument", "session_ask requires message".into());
            };
            if let Err(e) = dipi_client::presentation::attachments::validate_prompt_payload(
                &message,
                value.get("images"),
            ) {
                return err("payload_too_large", e);
            }
            let images = match json_image_attachments(&value) {
                Ok(images) => images,
                Err(e) => return err_control(e),
            };
            let bridge = cancel.map(CancelBridge::new);
            match hub
                .ask(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    OutgoingMessage {
                        message,
                        images,
                        client_op_id: None,
                    },
                    as_u64(&value, "timeoutMs"),
                    bridge.as_ref().map(CancelBridge::receiver),
                )
                .await
            {
                Ok(result) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(result).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        other => err("invalid_argument", format!("Unknown command: {other}")),
    }
}
