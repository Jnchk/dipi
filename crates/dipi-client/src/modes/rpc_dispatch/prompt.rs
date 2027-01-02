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
        "prompt" => {
            let Some(message) = as_string(&value, "message") else {
                return Err(err("prompt requires message".into()));
            };
            if let Err(e) = validate_prompt_request(&message, &value) {
                return Err(err(e));
            }
            let images = match parse_images(value.get("images")) {
                Ok(i) => i,
                Err(e) => return Err(err(e)),
            };
            let behavior = match value.get("streamingBehavior").and_then(|v| v.as_str()) {
                Some("steer") => Some(StreamingBehavior::Steer),
                Some("followUp") => Some(StreamingBehavior::FollowUp),
                Some(other) => return Err(err(format!("Invalid streamingBehavior: {other}"))),
                None => None,
            };
            match session.submit(message, images, behavior).await {
                Ok(disposition) => Ok(response_success(
                    id,
                    "prompt",
                    Some(json!({"disposition": disposition})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "steer" => {
            let Some(message) = as_string(&value, "message") else {
                return Err(err("steer requires message".into()));
            };
            if let Err(e) = validate_prompt_request(&message, &value) {
                return Err(err(e));
            }
            let images = match parse_images(value.get("images")) {
                Ok(i) => i,
                Err(e) => return Err(err(e)),
            };
            let (expanded, extra_images) = match session.resolve_input(&message).await {
                Ok(v) => v,
                Err(e) => return Err(err(e)),
            };
            let mut images = images;
            images.extend(extra_images);
            match session
                .send_with_mode(
                    dipi_core::agent::QueuedPrompt::new(expanded, images),
                    dipi_core::agent::PromptSendMode::Steer,
                )
                .await
            {
                Ok(_) => Ok(response_success(
                    id,
                    "steer",
                    Some(json!({"disposition": "queued"})),
                )),
                Err(e) => Err(err(if e == "queue_full" {
                    format!(
                        "queue_full: pending limit reached (max {})",
                        session.max_pending_prompts()
                    )
                } else {
                    e
                })),
            }
        }
        "follow_up" => {
            let Some(message) = as_string(&value, "message") else {
                return Err(err("follow_up requires message".into()));
            };
            if let Err(e) = validate_prompt_request(&message, &value) {
                return Err(err(e));
            }
            let images = match parse_images(value.get("images")) {
                Ok(i) => i,
                Err(e) => return Err(err(e)),
            };
            let (expanded, extra_images) = match session.resolve_input(&message).await {
                Ok(v) => v,
                Err(e) => return Err(err(e)),
            };
            let mut images = images;
            images.extend(extra_images);
            match session
                .send_with_mode(
                    dipi_core::agent::QueuedPrompt::new(expanded, images),
                    dipi_core::agent::PromptSendMode::FollowUp,
                )
                .await
            {
                Ok(_) => Ok(response_success(
                    id,
                    "follow_up",
                    Some(json!({"disposition": "queued"})),
                )),
                Err(e) => Err(err(if e == "queue_full" {
                    format!(
                        "queue_full: pending limit reached (max {})",
                        session.max_pending_prompts()
                    )
                } else {
                    e
                })),
            }
        }
        "abort" => {
            session.signal_abort();
            Ok(response_success(
                id,
                "abort",
                Some(json!({"accepted": true})),
            ))
        }
        "clear_queue" => {
            let (steering, follow_up) = session.clear_queue().await;
            Ok(response_success(
                id,
                "clear_queue",
                Some(json!({"steering": steering, "followUp": follow_up})),
            ))
        }
        "cancel_queue_item" => {
            let Some(kind) = as_string(&value, "kind") else {
                return Err(err("cancel_queue_item requires kind".into()));
            };
            let Some(text) = as_string(&value, "text") else {
                return Err(err("cancel_queue_item requires text".into()));
            };
            let steering = match kind.as_str() {
                "steer" => true,
                "queue" | "follow_up" | "followUp" => false,
                other => return Err(err(format!("Invalid queue kind: {other}"))),
            };
            let removed = session.cancel_queued(steering, &text).await;
            Ok(response_success(
                id,
                "cancel_queue_item",
                Some(json!({"removed": removed.is_some(), "text": removed.unwrap_or_default()})),
            ))
        }
        "compact" => {
            let instructions = as_string(&value, "customInstructions");
            match session.start_compaction(instructions, true) {
                Ok(()) => Ok(response_success(
                    id,
                    "compact",
                    Some(json!({"started": true})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "answer_question" => {
            let question_id =
                as_string(&value, "questionId").or_else(|| as_string(&value, "question_id"));
            let answer = as_string(&value, "answer");
            let cancelled = value
                .get("cancelled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match session
                .answer_question(question_id.as_deref(), answer.as_deref(), cancelled)
                .await
            {
                Ok(()) => Ok(response_success(id, "answer_question", None)),
                Err(e) => Err(err(e)),
            }
        }
        other => Err(err(format!("Unknown command: {other}"))),
    }
}
