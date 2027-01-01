use super::*;

#[derive(Debug, Clone, Default)]
pub struct RpcLaunchContext {
    pub options: Option<CliArgs>,
    pub cwd: Option<PathBuf>,
}

pub(crate) fn response_success(id: Option<Value>, command: &str, data: Option<Value>) -> Value {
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

pub(crate) fn response_error(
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

pub(crate) fn rewrite_response(mut response: Value, original_command: &str) -> Value {
    if let Some(obj) = response.as_object_mut() {
        obj.insert("command".into(), json!(original_command));
        if obj.get("success").and_then(Value::as_bool) != Some(true) {
            obj.entry("errorCode".to_string())
                .or_insert_with(|| json!("invalid_argument"));
        }
    }
    response
}

pub(crate) fn as_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub(crate) fn as_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

pub(crate) fn as_bool(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub(crate) fn require_session_id(value: &Value) -> Result<String, Value> {
    as_str(value, "sessionId")
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| response_error(None, "", Some("invalid_argument"), "sessionId is required"))
}

pub(crate) async fn live_entry(
    hub: &Arc<Hub>,
    session_id: &str,
    launch: &RpcLaunchContext,
) -> Result<Arc<SessionEntry>, ControlError> {
    if let Some((entry, _)) = hub.resolve_live(session_id).await {
        return Ok(entry);
    }
    let (agent_dir, custom_session_dir, cwd) =
        hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
    if dipi_session::resolve_session_path(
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

pub(crate) async fn local_command(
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

pub(crate) fn parse_targets(value: &Value, key: &str) -> Result<Vec<TargetSpec>, ControlError> {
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

pub(crate) fn parse_mode(value: &Value, key: &str) -> Result<AggregateMode, ControlError> {
    AggregateMode::parse(as_str(value, key))
}

pub(crate) fn parse_until(value: &Value) -> Result<dipi_session_api::WaitUntil, ControlError> {
    dipi_session_api::WaitUntil::parse(as_str(value, "until"))
}

pub(crate) fn parse_notify(value: &Value) -> Result<NotifyMode, ControlError> {
    NotifyMode::parse(as_str(value, "notify"))
}

pub(crate) fn parse_on_target_error(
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

pub(crate) fn json_image_attachments(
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

pub(crate) async fn per_session_local(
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
