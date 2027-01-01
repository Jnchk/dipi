use crate::broadcaster::ViewSink;
use crate::hub::{Hub, SessionEntry, parse_aggregate_targets};
use dipi_client::cli::CliArgs;
use dipi_client::modes;
use dipi_session_api::{
    AbortScope, AggregateMode, ControlError, InboxFilter, ListFilter, MessagePage, NotifyMode,
    OnTargetError, OutgoingMessage, QueueAction, RequestSpec, RequestStatusQuery, Requester,
    SendMode, SessionControl, TargetSpec, WaitRequest, WatchFilter, WatchRequest,
};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct RpcLaunchContext {
    pub options: Option<CliArgs>,
    pub cwd: Option<PathBuf>,
}

fn response_success(id: Option<Value>, command: &str, data: Option<Value>) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("type".into(), json!("response"));
    map.insert("command".into(), json!(command));
    map.insert("success".into(), json!(true));
    if let Some(data) = data {
        map.insert("data".into(), data);
    }
    Value::Object(map)
}

fn response_error(
    id: Option<Value>,
    command: &str,
    code: Option<&str>,
    error: impl Into<String>,
) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("type".into(), json!("response"));
    map.insert("command".into(), json!(command));
    map.insert("success".into(), json!(false));
    map.insert("error".into(), json!(error.into()));
    if let Some(code) = code {
        map.insert("errorCode".into(), json!(code));
    }
    Value::Object(map)
}

fn rewrite_response(mut response: Value, original_command: &str) -> Value {
    if let Some(obj) = response.as_object_mut() {
        obj.insert("command".into(), json!(original_command));
        if obj.get("success").and_then(Value::as_bool) != Some(true) {
            obj.entry("errorCode".to_string())
                .or_insert_with(|| json!("invalid_argument"));
        }
    }
    response
}

fn as_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn as_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

fn as_bool(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn require_session_id(value: &Value) -> Result<String, Value> {
    as_str(value, "sessionId")
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| response_error(None, "", Some("invalid_argument"), "sessionId is required"))
}

async fn live_entry(
    hub: &Arc<Hub>,
    session_id: &str,
    launch: &RpcLaunchContext,
) -> Result<Arc<SessionEntry>, ControlError> {
    if let Some((entry, _)) = hub.resolve_live(session_id).await {
        return Ok(entry);
    }
    let (agent_dir, custom_session_dir, cwd) =
        hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
    if dipi_core::session::resolve_session_path(
        session_id,
        &agent_dir,
        custom_session_dir.as_deref(),
        &cwd,
    )
    .is_some()
    {
        return Err(ControlError::not_live(session_id));
    }
    Err(ControlError::not_found(session_id))
}

async fn local_command(
    entry: &Arc<SessionEntry>,
    old_command: &str,
    mut args: Value,
    original_command: &str,
    id: Option<Value>,
) -> Value {
    if !args.is_object() {
        args = json!({});
    }
    if let Some(obj) = args.as_object_mut() {
        obj.insert("type".into(), json!(old_command));
        if let Some(id) = id.clone() {
            obj.insert("id".into(), id);
        }
    }
    let response = match modes::dispatch_command(&entry.session, args).await {
        Ok(response) | Err(response) => response,
    };
    rewrite_response(response, original_command)
}

fn parse_targets(value: &Value, key: &str) -> Result<Vec<TargetSpec>, ControlError> {
    let Some(array) = value.get(key).and_then(Value::as_array) else {
        return Err(ControlError::invalid_argument(format!(
            "{key} must be an array"
        )));
    };
    let mut out = Vec::new();
    for item in array {
        if let Some(sid) = item.as_str() {
            out.push(TargetSpec {
                session_id: sid.to_string(),
                since_revision: None,
                since_message_count: None,
            });
        } else if item.is_object() {
            let sid = item
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if sid.is_empty() {
                return Err(ControlError::invalid_argument(
                    "target sessionId is required",
                ));
            }
            out.push(TargetSpec {
                session_id: sid,
                since_revision: item.get("sinceRevision").and_then(Value::as_u64),
                since_message_count: item.get("sinceMessageCount").and_then(Value::as_u64),
            });
        } else {
            return Err(ControlError::invalid_argument(
                "target must be a sessionId or object",
            ));
        }
    }
    Ok(out)
}

fn parse_mode(value: &Value, key: &str) -> Result<AggregateMode, ControlError> {
    AggregateMode::parse(as_str(value, key))
}

fn parse_until(value: &Value) -> Result<dipi_session_api::WaitUntil, ControlError> {
    dipi_session_api::WaitUntil::parse(as_str(value, "until"))
}

fn parse_notify(value: &Value) -> Result<NotifyMode, ControlError> {
    NotifyMode::parse(as_str(value, "notify"))
}

fn parse_on_target_error(
    value: &Value,
    targets: usize,
) -> Result<Option<OnTargetError>, ControlError> {
    match as_str(value, "onTargetError") {
        Some("fail_fast") => Ok(Some(OnTargetError::FailFast)),
        Some("continue") => Ok(Some(OnTargetError::Continue)),
        Some(other) => Err(ControlError::invalid_argument(format!(
            "Invalid onTargetError: {other}"
        ))),
        None => {
            let _ = targets;
            Ok(None)
        }
    }
}

fn json_image_attachments(
    value: &Value,
) -> Result<Vec<dipi_session_api::ImageAttachment>, ControlError> {
    let Some(images) = value.get("images") else {
        return Ok(Vec::new());
    };
    if images.is_null() {
        return Ok(Vec::new());
    }
    let Some(array) = images.as_array() else {
        return Err(ControlError::invalid_argument("images must be an array"));
    };
    let mut out = Vec::new();
    for image in array {
        let data = image.get("data").and_then(Value::as_str).unwrap_or("");
        if data.is_empty() {
            return Err(ControlError::invalid_argument(
                "Image content requires base64 data",
            ));
        }
        let mime = image
            .get("mimeType")
            .or_else(|| image.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or("image/png");
        out.push(dipi_session_api::ImageAttachment {
            data: data.to_string(),
            mime_type: mime.to_string(),
        });
    }
    Ok(out)
}

pub async fn dispatch_rpc(
    hub: &Arc<Hub>,
    requester: &Requester,
    launch: &RpcLaunchContext,
    value: Value,
) -> Value {
    let id = value.get("id").cloned();
    let command = match as_str(&value, "type") {
        Some(command) => command.to_string(),
        None => {
            return response_error(
                id,
                "parse",
                Some("invalid_argument"),
                "Missing command type",
            );
        }
    };
    let err = |code: &str, message: String| -> Value {
        response_error(id.clone(), &command, Some(code), message)
    };
    let err_control = |e: ControlError| -> Value {
        response_error(id.clone(), &command, Some(&e.code), e.message)
    };
    match command.as_str() {
        "session_list" => {
            let filter = ListFilter {
                live_only: as_bool(&value, "liveOnly"),
                filter: as_str(&value, "filter").map(str::to_string),
                limit: as_u64(&value, "limit").map(|v| v as usize),
                offset: as_u64(&value, "offset").map(|v| v as usize),
            };
            match hub
                .list_sessions_internal(
                    requester,
                    filter,
                    launch.options.as_ref(),
                    launch.cwd.as_deref(),
                )
                .await
            {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_resolve" => {
            let query = match as_str(&value, "query") {
                Some(q) if !q.trim().is_empty() => q.trim(),
                _ => return err("invalid_argument", "session_resolve requires query".into()),
            };
            let (agent_dir, custom_session_dir, cwd) =
                hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
            let path = dipi_core::session::resolve_session_path(
                query,
                &agent_dir,
                custom_session_dir.as_deref(),
                &cwd,
            );
            response_success(
                id,
                &command,
                Some(json!({"path": path.map(|p| p.to_string_lossy().to_string())})),
            )
        }
        "session_create" => {
            let options = value.get("options").cloned().unwrap_or(Value::Null);
            let cwd_override = as_str(&value, "cwd").map(str::to_string);
            let base_options = launch.options.clone().unwrap_or_default();
            let mut merged_options =
                serde_json::to_value(&base_options).unwrap_or_else(|_| json!({}));
            if !options.is_null() {
                if !options.is_object() {
                    return err("invalid_argument", "options must be a JSON object".into());
                }
                dipi_core::config::deep_merge(&mut merged_options, &options);
            }
            let mut args = match serde_json::from_value::<CliArgs>(merged_options) {
                Ok(args) => args,
                Err(e) => return err("invalid_argument", format!("Invalid options: {e}")),
            };
            args.session = None;
            args.session_id = None;
            args.fork = None;
            args.continue_session = false;
            args.resume = false;
            args.name = None;
            args.messages.clear();
            args.file_args.clear();
            args.no_session = false;
            if args.agent_dir.is_none() {
                args.agent_dir = hub.inner.config.default_agent_dir.clone();
            }
            let base_cwd = launch
                .cwd
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let cwd = match cwd_override.as_deref() {
                Some(raw) if !raw.trim().is_empty() => {
                    match Hub::resolve_working_dir(&base_cwd, raw) {
                        Ok(cwd) => cwd,
                        Err(e) => return err("invalid_argument", e),
                    }
                }
                _ => base_cwd,
            };
            match hub.build_entry(args, cwd.clone()).await {
                Ok((entry, state, diagnostics)) => {
                    let sid = state.get("sessionId").cloned().unwrap_or(Value::Null);
                    let _ = entry;
                    response_success(
                        id,
                        &command,
                        Some(json!({
                            "state": state,
                            "sessionId": sid,
                            "diagnostics": diagnostics,
                        })),
                    )
                }
                Err(e) => err("invalid_argument", e),
            }
        }
        "session_open" => {
            let query = as_str(&value, "sessionId")
                .or_else(|| as_str(&value, "sessionPath"))
                .or_else(|| as_str(&value, "query"))
                .unwrap_or("")
                .to_string();
            let mut options = launch.options.clone().unwrap_or_default();
            if options.agent_dir.is_none() {
                options.agent_dir = hub.inner.config.default_agent_dir.clone();
            }
            let base_cwd = launch
                .cwd
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let (_, custom_session_dir, _) = hub.launch_dirs(Some(&options), Some(&base_cwd));
            match hub
                .open_session_from_launch(&query, options, base_cwd, custom_session_dir)
                .await
            {
                Ok((entry, state, diagnostics)) => {
                    let sid = state.get("sessionId").cloned().unwrap_or(Value::Null);
                    if let Some(sid) = sid.as_str() {
                        hub.notify_control();
                        let _ = sid;
                    }
                    let _ = entry;
                    response_success(
                        id,
                        &command,
                        Some(json!({
                            "state": state,
                            "sessionId": sid,
                            "diagnostics": diagnostics,
                        })),
                    )
                }
                Err(e) => {
                    let code = if e.starts_with("Session not found") {
                        "session_not_found"
                    } else {
                        "invalid_argument"
                    };
                    err(code, e)
                }
            }
        }
        "session_delete" => {
            let target = as_str(&value, "sessionId")
                .or_else(|| as_str(&value, "sessionPath"))
                .or_else(|| as_str(&value, "path"))
                .unwrap_or("")
                .to_string();
            if target.trim().is_empty() {
                return err(
                    "invalid_argument",
                    "session_delete requires sessionId or sessionPath".into(),
                );
            }
            if let Some((entry, state)) = hub.find_live(&target).await {
                let sid = state
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let file = state
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let _ = entry.session.abort().await;
                let _ = entry.session.clear_queue().await;
                if !file.is_empty() {
                    match std::fs::remove_file(&file) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            return err(
                                "storage_error",
                                format!("Cannot delete session file {file}: {e}"),
                            );
                        }
                    }
                }
                if !sid.is_empty() {
                    hub.delete_live_by_session(&sid).await;
                } else if !file.is_empty() {
                    hub.remove_live_by_file(&file).await;
                }
                return response_success(
                    id,
                    &command,
                    Some(json!({"path": file, "sessionId": sid})),
                );
            }
            let (agent_dir, custom_session_dir, cwd) =
                hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
            let Some(path) = dipi_core::session::resolve_session_path(
                &target,
                &agent_dir,
                custom_session_dir.as_deref(),
                &cwd,
            ) else {
                return err("session_not_found", format!("Session not found: {target}"));
            };
            let mut roots = vec![agent_dir.join("sessions")];
            if let Some(custom) = &custom_session_dir {
                roots.push(custom.clone());
            }
            let real = match dipi_core::session::validate_session_file_path(&path, &roots) {
                Ok(real) => real,
                Err(e) => return err("invalid_argument", e),
            };
            let file = real.to_string_lossy().to_string();
            let session_id = dipi_core::session::parse_session_info(&real).map(|info| info.id);
            if let Err(e) = std::fs::remove_file(&real) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return err(
                        "storage_error",
                        format!("Cannot delete session file {file}: {e}"),
                    );
                }
            }
            hub.remove_live_by_file(&file).await;
            crate::engine::cleanup_session_control(
                hub.inner.as_ref(),
                session_id.as_deref().unwrap_or(""),
                Some(&file),
            )
            .await;
            response_success(id, &command, Some(json!({"path": file})))
        }
        "session_rename" | "session_set_workspace_name" | "session_set_cwd" => {
            let Some(sid) = as_str(&value, "sessionId") else {
                if command == "session_rename"
                    && let Some(path) = as_str(&value, "sessionPath")
                {
                    let name = as_str(&value, "name").unwrap_or("").trim();
                    if name.is_empty() {
                        return err("invalid_argument", "name is required".into());
                    }
                    if let Some((entry, _)) = hub.find_live(path).await {
                        let res = entry.session.set_session_name(name).await;
                        return match res {
                            Ok(()) => response_success(
                                id,
                                &command,
                                Some(
                                    json!({"sessionId": entry.session.session_id().await, "path": path, "name": name}),
                                ),
                            ),
                            Err(e) => err("invalid_argument", e),
                        };
                    }
                    let (agent_dir, custom_session_dir, cwd) =
                        hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
                    if let Some(real) = dipi_core::session::resolve_session_path(
                        path,
                        &agent_dir,
                        custom_session_dir.as_deref(),
                        &cwd,
                    ) {
                        let mut roots = vec![agent_dir.join("sessions")];
                        if let Some(custom) = &custom_session_dir {
                            roots.push(custom.clone());
                        }
                        let real =
                            match dipi_core::session::validate_session_file_path(&real, &roots) {
                                Ok(real) => real,
                                Err(e) => return err("invalid_argument", e),
                            };
                        match dipi_core::session::SessionManager::open(
                            &real,
                            &agent_dir,
                            custom_session_dir.as_deref(),
                            true,
                        ) {
                            Ok(mut manager) => match manager.append_session_info(Some(name)) {
                                Ok(_) => {
                                    return response_success(
                                        id,
                                        &command,
                                        Some(json!({
                                            "path": real.to_string_lossy(),
                                            "name": name,
                                        })),
                                    );
                                }
                                Err(e) => return err("invalid_argument", e),
                            },
                            Err(e) => return err("invalid_argument", e),
                        }
                    }
                }
                return err("invalid_argument", "sessionId is required".into());
            };
            let entry = match live_entry(hub, sid, launch).await {
                Ok(entry) => entry,
                Err(e) => return err_control(e),
            };
            match command.as_str() {
                "session_rename" => {
                    let name = as_str(&value, "name").unwrap_or("").trim().to_string();
                    if name.is_empty() {
                        return err("invalid_argument", "name is required".into());
                    }
                    match entry.session.set_session_name(&name).await {
                        Ok(()) => response_success(
                            id,
                            &command,
                            Some(json!({"sessionId": sid, "name": name})),
                        ),
                        Err(e) => err("invalid_argument", e),
                    }
                }
                "session_set_workspace_name" => {
                    let raw = value.get("name").and_then(Value::as_str).map(str::trim);
                    let name = raw.filter(|s| !s.is_empty() && *s != "-");
                    match entry.session.set_workspace_name(name).await {
                        Ok(name) => response_success(
                            id,
                            &command,
                            Some(json!({"sessionId": sid, "workspaceName": name})),
                        ),
                        Err(e) => err("invalid_argument", e),
                    }
                }
                "session_set_cwd" => {
                    let Some(path) = as_str(&value, "cwd").or_else(|| as_str(&value, "path"))
                    else {
                        return err("invalid_argument", "session_set_cwd requires cwd".into());
                    };
                    match entry.session.set_cwd(std::path::Path::new(path)).await {
                        Ok(cwd) => response_success(
                            id,
                            &command,
                            Some(json!({"sessionId": sid, "cwd": cwd.to_string_lossy()})),
                        ),
                        Err(e) => err("invalid_argument", e),
                    }
                }
                _ => unreachable!(),
            }
        }
        "session_inspect" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(mut e) => {
                    if let Some(obj) = e.as_object_mut() {
                        obj.insert("id".into(), id.unwrap_or(Value::Null));
                        obj.insert("command".into(), json!(command));
                    }
                    return e;
                }
            };
            match hub
                .inspect(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                )
                .await
            {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_messages" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_messages requires sessionId".into(),
                    );
                }
            };
            let page = MessagePage {
                offset: as_u64(&value, "offset").map(|v| v as usize),
                limit: as_u64(&value, "limit").map(|v| v as usize),
                tail: as_bool(&value, "tail"),
            };
            match hub
                .messages(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    page,
                )
                .await
            {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_send" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => return err("invalid_argument", "session_send requires sessionId".into()),
            };
            let Some(message) = as_str(&value, "message").map(str::to_string) else {
                return err("invalid_argument", "session_send requires message".into());
            };
            let mode = match as_str(&value, "mode").unwrap_or("auto") {
                "auto" => SendMode::Auto,
                "prompt" => SendMode::Prompt,
                "steer" => SendMode::Steer,
                "follow_up" | "followUp" | "queue" => SendMode::FollowUp,
                other => {
                    return err(
                        "invalid_argument",
                        format!("Invalid session_send mode: {other}"),
                    );
                }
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
            match hub
                .send(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    OutgoingMessage {
                        message,
                        images,
                        client_op_id: as_str(&value, "clientOpId").map(str::to_string),
                    },
                    mode,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_abort" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_abort requires sessionId".into(),
                    );
                }
            };
            let scope = match as_str(&value, "scope").unwrap_or("all") {
                "all" | "turn" | "compaction" | "bash" | "retry" => {
                    as_str(&value, "scope").unwrap_or("all")
                }
                other => return err("invalid_argument", format!("Invalid abort scope: {other}")),
            };
            let scope = match scope {
                "all" => AbortScope::All,
                "turn" => AbortScope::Turn,
                "compaction" => AbortScope::Compaction,
                "bash" => AbortScope::Bash,
                "retry" => AbortScope::Retry,
                _ => AbortScope::All,
            };
            match hub
                .abort(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    scope,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_queue" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_queue requires sessionId".into(),
                    );
                }
            };
            let action = match as_str(&value, "action") {
                Some("clear") => QueueAction::Clear {
                    kind: as_str(&value, "kind").unwrap_or("all").to_string(),
                },
                Some("cancel") => {
                    // `id` is reserved by the RPC envelope for request
                    // correlation, so queue items use `queueId` on the wire.
                    let Some(id) = as_str(&value, "queueId")
                        .or_else(|| as_str(&value, "itemId"))
                        .or_else(|| as_str(&value, "id").filter(|s| !s.is_empty()))
                    else {
                        return err(
                            "invalid_argument",
                            "session_queue cancel requires queueId".into(),
                        );
                    };
                    QueueAction::Cancel {
                        kind: as_str(&value, "kind").unwrap_or("follow_up").to_string(),
                        id: id.to_string(),
                    }
                }
                other => {
                    return err(
                        "invalid_argument",
                        format!(
                            "Invalid session_queue action: {}",
                            other.unwrap_or("missing")
                        ),
                    );
                }
            };
            match hub
                .queue(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    action,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_compact" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_compact requires sessionId".into(),
                    );
                }
            };
            let instructions = as_str(&value, "customInstructions")
                .or_else(|| as_str(&value, "instructions"))
                .map(str::to_string);
            match hub
                .compact(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    instructions,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_answer_question" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_answer_question requires sessionId".into(),
                    );
                }
            };
            let entry = match live_entry(hub, &sid, launch).await {
                Ok(entry) => entry,
                Err(e) => return err_control(e),
            };
            local_command(&entry, "answer_question", value.clone(), &command, id).await
        }
        "session_models" => {
            per_session_local(hub, launch, &value, "get_available_models", &command, id).await
        }
        "session_set_model" => {
            per_session_local(hub, launch, &value, "set_model", &command, id).await
        }
        "session_cycle_model" => {
            per_session_local(hub, launch, &value, "cycle_model", &command, id).await
        }
        "session_thinking_levels" => {
            per_session_local(
                hub,
                launch,
                &value,
                "get_available_thinking_levels",
                &command,
                id,
            )
            .await
        }
        "session_set_thinking" => {
            let mut args = value.clone();
            if let Some(obj) = args.as_object_mut()
                && let Some(level) = obj.remove("level")
            {
                obj.insert("level".into(), level);
            }
            per_session_local(hub, launch, &args, "set_thinking_level", &command, id).await
        }
        "session_cycle_thinking" => {
            per_session_local(hub, launch, &value, "cycle_thinking_level", &command, id).await
        }
        "session_set_auto_compaction" => {
            per_session_local(hub, launch, &value, "set_auto_compaction", &command, id).await
        }
        "session_set_auto_retry" => {
            per_session_local(hub, launch, &value, "set_auto_retry", &command, id).await
        }
        "session_set_steering_mode" => {
            per_session_local(hub, launch, &value, "set_steering_mode", &command, id).await
        }
        "session_set_follow_up_mode" => {
            per_session_local(hub, launch, &value, "set_follow_up_mode", &command, id).await
        }
        "session_commands" => {
            per_session_local(hub, launch, &value, "get_commands", &command, id).await
        }
        "session_skills" => {
            per_session_local(hub, launch, &value, "get_skills", &command, id).await
        }
        "session_mcp" => per_session_local(hub, launch, &value, "get_mcp", &command, id).await,
        "session_mcp_prompt" => {
            per_session_local(hub, launch, &value, "get_mcp_prompt", &command, id).await
        }
        "session_reload_resources" => {
            per_session_local(hub, launch, &value, "reload_resources", &command, id).await
        }
        "session_bash" => per_session_local(hub, launch, &value, "bash", &command, id).await,
        "session_list_files" => {
            per_session_local(hub, launch, &value, "list_files", &command, id).await
        }
        "session_search_files" => {
            per_session_local(hub, launch, &value, "search_files", &command, id).await
        }
        "session_read_file" => {
            per_session_local(hub, launch, &value, "read_file", &command, id).await
        }
        "session_read_attachment" => {
            per_session_local(hub, launch, &value, "read_attachment", &command, id).await
        }
        "session_stats" => {
            per_session_local(hub, launch, &value, "get_session_stats", &command, id).await
        }
        "session_entries" => {
            per_session_local(hub, launch, &value, "get_entries", &command, id).await
        }
        "session_tree" => per_session_local(hub, launch, &value, "get_tree", &command, id).await,
        "session_fork_messages" => {
            per_session_local(hub, launch, &value, "get_fork_messages", &command, id).await
        }
        "session_last_assistant_text" => {
            per_session_local(hub, launch, &value, "get_last_assistant_text", &command, id).await
        }
        "session_export_html" => {
            per_session_local(hub, launch, &value, "export_html", &command, id).await
        }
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
            match hub.wait(requester, request, None).await {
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
                    None,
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

async fn per_session_local(
    hub: &Arc<Hub>,
    launch: &RpcLaunchContext,
    value: &Value,
    old_command: &str,
    original_command: &str,
    id: Option<Value>,
) -> Value {
    let Some(sid) = as_str(value, "sessionId") else {
        return rewrite_response(
            modes::response_error(
                id,
                original_command,
                format!("{original_command} requires sessionId"),
            ),
            original_command,
        );
    };
    let entry = match live_entry(hub, sid, launch).await {
        Ok(entry) => entry,
        Err(e) => return response_error(id, original_command, Some(&e.code), e.message),
    };
    let mut args = value.clone();
    if let Some(obj) = args.as_object_mut() {
        obj.remove("sessionId");
    }
    // Capture bash sessionId for abort_bash mapping not needed here.
    local_command(&entry, old_command, args, original_command, id).await
}

/// Helper for server-side view subscription: resolve a live entry for a
/// session id (no policy restrictions for authenticated User clients).
pub async fn resolve_view_entry(
    hub: &Arc<Hub>,
    session_id: &str,
) -> Result<(Arc<SessionEntry>, Value), ControlError> {
    hub.resolve_live(session_id)
        .await
        .ok_or_else(|| ControlError::not_live(session_id))
}

/// Expose view subscription for custom hubs using a generic sink.
pub fn subscribe_entry(hub: &Arc<Hub>, entry: &Arc<SessionEntry>, sink: Arc<dyn ViewSink>) -> u64 {
    hub.subscribe_broadcaster(entry, sink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dipi_client::cli::CliArgs;
    use dipi_core::session::SessionManager;

    #[tokio::test]
    async fn session_delete_rejects_arbitrary_files_and_deletes_saved_sessions() {
        let root = std::env::temp_dir().join(format!(
            "dipi-hub-rpc-delete-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::new(crate::HubConfig {
            default_agent_dir: Some(agent_dir.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        let launch = RpcLaunchContext {
            options: Some(CliArgs {
                agent_dir: Some(agent_dir.clone()),
                ..Default::default()
            }),
            cwd: Some(cwd.clone()),
        };
        let victim = root.join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        let response = dispatch_rpc(
            &hub,
            &Requester::User,
            &launch,
            json!({"type": "session_delete", "sessionPath": victim.to_string_lossy(), "id": 1}),
        )
        .await;
        assert_eq!(response["success"], false, "{response}");
        assert!(victim.exists(), "arbitrary file must not be deleted");
        let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        let path = session.session_file.clone().unwrap();
        drop(session);
        let response = dispatch_rpc(
            &hub,
            &Requester::User,
            &launch,
            json!({"type": "session_delete", "sessionPath": path.to_string_lossy(), "id": 2}),
        )
        .await;
        assert_eq!(response["success"], true, "{response}");
        assert!(!path.exists(), "saved session file should be deleted");
        hub.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }
    #[tokio::test]
    async fn session_ask_rejects_oversized_images_like_session_send() {
        let max_b64 = dipi_client::presentation::attachments::max_image_base64_len();
        let root = std::env::temp_dir().join(format!(
            "dipi-hub-rpc-ask-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let hub = Hub::new(crate::HubConfig {
            default_agent_dir: Some(root.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        let launch = RpcLaunchContext::default();
        let response = dispatch_rpc(
            &hub,
            &Requester::User,
            &launch,
            json!({
                "type": "session_ask",
                "id": 3,
                "sessionId": "missing-session",
                "message": "question",
                "images": [{"data": "A".repeat(max_b64 + 1), "mimeType": "image/png"}]
            }),
        )
        .await;
        assert_eq!(response["success"], false, "{response}");
        assert_eq!(response["errorCode"], "payload_too_large", "{response}");
        hub.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }
}
