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
        "get_messages" => {
            let (messages, live) = session.get_messages_and_live_state().await;
            let total = messages.len();
            let offset = value.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = value
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let paged: Vec<_> = if value.get("offset").is_some() || limit.is_some() {
                messages
                    .into_iter()
                    .skip(offset)
                    .take(limit.unwrap_or(usize::MAX))
                    .collect()
            } else {
                messages
            };
            let has_more = offset.saturating_add(paged.len()) < total;
            Ok(response_success(
                id,
                "get_messages",
                Some(json!({
                    "messages": serde_json::to_value(paged).unwrap_or(json!([])),
                    "liveState": serde_json::to_value(live).unwrap_or(Value::Null),
                    "isStreaming": session.is_streaming(),
                    "total": total,
                    "offset": offset,
                    "hasMore": has_more,
                })),
            ))
        }
        "get_session_stats" => Ok(response_success(
            id,
            "get_session_stats",
            Some(session.get_session_stats().await),
        )),
        "get_entries" => {
            let since = as_string(&value, "since");
            match session.get_entries(since.as_deref()).await {
                Ok(data) => Ok(response_success(id, "get_entries", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "get_tree" => Ok(response_success(
            id,
            "get_tree",
            Some(session.get_tree().await),
        )),
        "get_last_assistant_text" => Ok(response_success(
            id,
            "get_last_assistant_text",
            Some(json!({"text": session.get_last_assistant_text().await})),
        )),
        other => Err(err(format!("Unknown command: {other}"))),
    }
}
