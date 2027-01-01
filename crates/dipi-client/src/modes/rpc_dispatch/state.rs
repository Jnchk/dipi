use super::*;

pub(crate) async fn handle(
    session: &Arc<AgentSession>,
    id: Option<Value>,
    command: String,
    value: Value,
) -> Result<Value, Value> {
    let err = |msg: String| response_error(id.clone(), &command, msg);
    let _ = (&session, &id, &command, &value, &err);
    match command.as_str() {
        "get_state" => Ok(response_success(
            id,
            "get_state",
            Some(session.get_state().await),
        )),
        "set_model" => {
            let Some(provider) = as_string(&value, "provider") else {
                return Err(err("set_model requires provider".into()));
            };
            let Some(model_id) = as_string(&value, "modelId") else {
                return Err(err("set_model requires modelId".into()));
            };
            match session.set_model(&provider, &model_id).await {
                Ok(model) => Ok(response_success(
                    id,
                    "set_model",
                    Some(serde_json::to_value(model).unwrap_or(Value::Null)),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "cycle_model" => match session.cycle_model().await {
            Ok(data) => Ok(response_success(
                id,
                "cycle_model",
                Some(data.unwrap_or(Value::Null)),
            )),
            Err(e) => Err(err(e)),
        },
        "get_available_models" => {
            let models = session.available_models();
            Ok(response_success(
                id,
                "get_available_models",
                Some(json!({"models": serde_json::to_value(models).unwrap_or(json!([]))})),
            ))
        }
        "cycle_thinking_level" => match session.cycle_thinking_level().await {
            Ok(Some(level)) => Ok(response_success(
                id,
                "cycle_thinking_level",
                Some(json!({"level": level.as_str()})),
            )),
            Ok(None) => Ok(response_success(
                id,
                "cycle_thinking_level",
                Some(Value::Null),
            )),
            Err(e) => Err(err(e)),
        },
        "get_available_thinking_levels" => {
            let model = session.model().await;
            let levels: Vec<&str> = session
                .available_thinking_levels(&model)
                .iter()
                .map(|l| l.as_str())
                .collect();
            Ok(response_success(
                id,
                "get_available_thinking_levels",
                Some(json!({"levels": levels})),
            ))
        }
        "set_steering_mode" => {
            let Some(mode) = as_string(&value, "mode") else {
                return Err(err("set_steering_mode requires mode".into()));
            };
            match session.set_steering_mode(&mode) {
                Ok(()) => Ok(response_success(id, "set_steering_mode", None)),
                Err(e) => Err(err(e)),
            }
        }
        "set_follow_up_mode" => {
            let Some(mode) = as_string(&value, "mode") else {
                return Err(err("set_follow_up_mode requires mode".into()));
            };
            match session.set_follow_up_mode(&mode) {
                Ok(()) => Ok(response_success(id, "set_follow_up_mode", None)),
                Err(e) => Err(err(e)),
            }
        }
        "set_auto_compaction" => {
            let enabled = value
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            session
                .auto_compaction_enabled
                .store(enabled, std::sync::atomic::Ordering::SeqCst);
            Ok(response_success(id, "set_auto_compaction", None))
        }
        "set_auto_retry" => {
            let enabled = value
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            session
                .auto_retry_enabled
                .store(enabled, std::sync::atomic::Ordering::SeqCst);
            Ok(response_success(id, "set_auto_retry", None))
        }
        "abort_retry" => {
            session.abort_retry();
            Ok(response_success(id, "abort_retry", None))
        }
        "set_thinking_level" => {
            let Some(level_str) = as_string(&value, "level") else {
                return Err(err("set_thinking_level requires level".into()));
            };
            let Some(level) = dipi_ai::ThinkingLevel::parse(&level_str) else {
                return Err(err(format!("Invalid thinking level: {level_str}")));
            };
            match session.set_thinking_level(level).await {
                Ok(clamped) => Ok(response_success(
                    id,
                    "set_thinking_level",
                    Some(json!({"level": clamped.as_str()})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "list_live_sessions" => {
            let state = session.get_state().await;
            let mut sessions = Vec::new();
            if state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .is_some_and(|f| !f.is_empty())
            {
                sessions.push(json!({
                    "sessionId": state.get("sessionId"),
                    "sessionName": state.get("sessionName"),
                    "workspaceName": state.get("workspaceName"),
                    "sessionFile": state.get("sessionFile"),
                    "cwd": state.get("cwd"),
                    "created": state.get("sessionCreated"),
                    "isStreaming": state.get("isStreaming"),
                    "messageCount": state.get("messageCount"),
                }));
            }
            Ok(response_success(
                id,
                "list_live_sessions",
                Some(json!({"sessions": sessions})),
            ))
        }
        other => Err(err(format!("Unknown command: {other}"))),
    }
}
