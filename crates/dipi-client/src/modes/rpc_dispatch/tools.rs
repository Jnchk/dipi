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
        "bash" => {
            let Some(command) = as_string(&value, "command") else {
                return Err(err("bash requires command".into()));
            };
            let exclude = value
                .get("excludeFromContext")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let bash_id = id.as_ref().and_then(|v| v.as_str()).map(|s| s.to_string());
            let result = session.run_bash(&command, exclude, bash_id).await;
            Ok(response_success(id, "bash", Some(result)))
        }
        "abort_bash" => {
            session.abort_bash();
            Ok(response_success(id, "abort_bash", None))
        }
        "get_mcp_prompt" => {
            let Some(server) = as_string(&value, "server") else {
                return Err(err("get_mcp_prompt requires server".into()));
            };
            let Some(name) = as_string(&value, "name") else {
                return Err(err("get_mcp_prompt requires name".into()));
            };
            let args_text = as_string(&value, "arguments").unwrap_or_default();
            match session
                .fetch_mcp_prompt(&server, &name, &args_text, None)
                .await
            {
                Ok(result) => {
                    let (text, images) = dipi_mcp::prompt_result_parts(&result);
                    let images: Vec<Value> = images
                        .into_iter()
                        .map(|(data, mime)| json!({"data": data, "mimeType": mime}))
                        .collect();
                    Ok(response_success(
                        id,
                        "get_mcp_prompt",
                        Some(json!({"text": text, "images": images})),
                    ))
                }
                Err(e) => Err(err(e)),
            }
        }
        other => Err(err(format!("Unknown command: {other}"))),
    }
}
