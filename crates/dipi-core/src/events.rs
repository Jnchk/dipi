use crate::compaction::CompactionResult;
use dipi_ai::types::{
    AgentMessage, AssistantMessage, AssistantStreamEvent, ContentBlock, StopReason,
};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum SessionEvent {
    AgentStart,
    AgentEnd {
        messages: Vec<AgentMessage>,
        will_retry: bool,
    },
    AgentSettled {
        aborted: bool,
    },
    TurnStart,
    TurnEnd {
        message: AgentMessage,
        tool_results: Vec<AgentMessage>,
    },
    MessageStart {
        message: AgentMessage,
    },
    MessageUpdate {
        message: AssistantMessage,
        event: AssistantStreamEvent,
    },
    MessageEnd {
        message: AgentMessage,
    },
    ToolExecutionStart {
        tool_call_id: String,
        tool_name: String,
        args: Value,
    },
    ToolExecutionUpdate {
        tool_call_id: String,
        tool_name: String,
        args: Value,
        partial_result: Value,
    },
    ToolExecutionEnd {
        tool_call_id: String,
        tool_name: String,
        result: Value,
        is_error: bool,
        duration_ms: Option<u64>,
    },
    QueueUpdate {
        steering_items: Vec<crate::agent::PendingPromptInfo>,
        follow_up_items: Vec<crate::agent::PendingPromptInfo>,
    },
    EntryAppended {
        entry: Value,
    },
    SessionInfoChanged {
        name: Option<String>,
    },
    ThinkingLevelChanged {
        level: String,
    },
    ModelChanged {
        model: dipi_ai::types::Model,
    },
    CompactionStart {
        reason: String,
    },
    CompactionEnd {
        reason: String,
        result: Option<CompactionResult>,
        aborted: bool,
        will_retry: bool,
        error_message: Option<String>,
    },
    AutoRetryStart {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        error_message: String,
    },
    AutoRetryEnd {
        success: bool,
        attempt: u32,
        final_error: Option<String>,
    },
    SummarizationRetryScheduled {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        error_message: String,
    },
    SummarizationRetryAttemptStart {
        source: String,
        reason: Option<String>,
    },
    SummarizationRetryFinished,
    BashExecutionUpdate {
        id: Option<String>,
        delta: String,
    },
    CwdChanged {
        cwd: String,
    },
    QuestionAsked {
        question_id: String,
        question: String,
        options: Vec<String>,
    },
    QuestionAnswered {
        question_id: String,
        answer: Option<String>,
        cancelled: bool,
    },
}

fn stop_reason_str(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Pending => "pending",
        StopReason::Stop => "stop",
        StopReason::Length => "length",
        StopReason::ToolUse => "toolUse",
        StopReason::Error => "error",
        StopReason::Aborted => "aborted",
        StopReason::Deferred => "deferred",
    }
}

fn tool_call_json(block: &ContentBlock) -> Value {
    match block {
        ContentBlock::ToolCall {
            id,
            name,
            arguments,
            thought_signature,
            namespace,
        } => {
            let mut map = Map::new();
            map.insert("type".into(), json!("toolCall"));
            map.insert("id".into(), json!(id));
            map.insert("name".into(), json!(name));
            map.insert("arguments".into(), arguments.clone());
            if let Some(sig) = thought_signature {
                map.insert("thoughtSignature".into(), json!(sig));
            }
            if let Some(ns) = namespace {
                map.insert("namespace".into(), json!(ns));
            }
            Value::Object(map)
        }
        _ => Value::Null,
    }
}

pub fn assistant_event_to_json(event: &AssistantStreamEvent) -> Value {
    match event {
        AssistantStreamEvent::Start { .. } => json!({"type": "start"}),
        AssistantStreamEvent::TextStart { content_index, .. } => {
            json!({"type": "text_start", "contentIndex": content_index})
        }
        AssistantStreamEvent::TextDelta {
            content_index,
            delta,
            ..
        } => json!({"type": "text_delta", "contentIndex": content_index, "delta": delta}),
        AssistantStreamEvent::TextEnd {
            content_index,
            content,
            ..
        } => json!({"type": "text_end", "contentIndex": content_index, "content": content}),
        AssistantStreamEvent::ThinkingStart { content_index, .. } => {
            json!({"type": "thinking_start", "contentIndex": content_index})
        }
        AssistantStreamEvent::ThinkingDelta {
            content_index,
            delta,
            ..
        } => json!({"type": "thinking_delta", "contentIndex": content_index, "delta": delta}),
        AssistantStreamEvent::ThinkingEnd {
            content_index,
            content,
            ..
        } => json!({"type": "thinking_end", "contentIndex": content_index, "content": content}),
        AssistantStreamEvent::ToolcallStart {
            content_index,
            partial,
        } => {
            let (id, tool_name) = partial
                .content
                .get(*content_index)
                .map(|block| match block {
                    ContentBlock::ToolCall { id, name, .. } => (id.clone(), name.clone()),
                    _ => (String::new(), String::new()),
                })
                .unwrap_or_default();
            json!({
                "type": "toolcall_start",
                "contentIndex": content_index,
                "id": id,
                "toolName": tool_name
            })
        }
        AssistantStreamEvent::ToolcallDelta {
            content_index,
            delta,
            ..
        } => json!({"type": "toolcall_delta", "contentIndex": content_index, "delta": delta}),
        AssistantStreamEvent::ToolcallEnd {
            content_index,
            partial,
        } => {
            let tool_call = partial
                .content
                .get(*content_index)
                .map(tool_call_json)
                .unwrap_or(Value::Null);
            json!({
                "type": "toolcall_end",
                "contentIndex": content_index,
                "toolCall": tool_call
            })
        }
        AssistantStreamEvent::Done { reason, message } => json!({
            "type": "done",
            "reason": stop_reason_str(*reason),
            "message": message
        }),
        AssistantStreamEvent::Error { reason, error } => json!({
            "type": "error",
            "reason": reason,
            "error": error
        }),
    }
}

pub fn message_json(message: &AgentMessage) -> Value {
    serde_json::to_value(message).unwrap_or(Value::Null)
}

impl SessionEvent {
    pub fn to_json(&self) -> Value {
        match self {
            SessionEvent::AgentStart => json!({"type": "agent_start"}),
            SessionEvent::AgentEnd {
                messages,
                will_retry,
            } => json!({
                "type": "agent_end",
                "messages": messages.iter().map(message_json).collect::<Vec<_>>(),
                "willRetry": will_retry
            }),
            SessionEvent::AgentSettled { aborted } => {
                json!({"type": "agent_settled", "aborted": aborted})
            }
            SessionEvent::TurnStart => json!({"type": "turn_start"}),
            SessionEvent::TurnEnd {
                message,
                tool_results,
            } => json!({
                "type": "turn_end",
                "message": message_json(message),
                "toolResults": tool_results.iter().map(message_json).collect::<Vec<_>>()
            }),
            SessionEvent::MessageStart { message } => {
                json!({"type": "message_start", "message": message_json(message)})
            }
            SessionEvent::MessageUpdate { message, event } => json!({
                "type": "message_update",
                "usage": message.usage,
                "assistantMessageEvent": assistant_event_to_json(event)
            }),
            SessionEvent::MessageEnd { message } => {
                json!({"type": "message_end", "message": message_json(message)})
            }
            SessionEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => json!({
                "type": "tool_execution_start",
                "toolCallId": tool_call_id,
                "toolName": tool_name,
                "args": args
            }),
            SessionEvent::ToolExecutionUpdate {
                tool_call_id,
                tool_name,
                args,
                partial_result,
            } => json!({
                "type": "tool_execution_update",
                "toolCallId": tool_call_id,
                "toolName": tool_name,
                "args": args,
                "partialResult": partial_result
            }),
            SessionEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                duration_ms,
            } => {
                let mut map = Map::new();
                map.insert("type".into(), json!("tool_execution_end"));
                map.insert("toolCallId".into(), json!(tool_call_id));
                map.insert("toolName".into(), json!(tool_name));
                map.insert("result".into(), result.clone());
                map.insert("isError".into(), json!(is_error));
                if let Some(ms) = duration_ms {
                    map.insert("durationMs".into(), json!(ms));
                }
                Value::Object(map)
            }
            SessionEvent::QueueUpdate {
                steering_items,
                follow_up_items,
            } => json!({
                "type": "queue_update",
                "steeringItems": steering_items,
                "followUpItems": follow_up_items
            }),
            SessionEvent::EntryAppended { entry } => {
                json!({"type": "entry_appended", "entry": entry})
            }
            SessionEvent::SessionInfoChanged { name } => {
                let mut map = Map::new();
                map.insert("type".into(), json!("session_info_changed"));
                if let Some(name) = name {
                    map.insert("name".into(), json!(name));
                }
                Value::Object(map)
            }
            SessionEvent::ThinkingLevelChanged { level } => {
                json!({"type": "thinking_level_changed", "level": level})
            }
            SessionEvent::ModelChanged { model } => {
                json!({"type": "model_changed", "model": model})
            }
            SessionEvent::CompactionStart { reason } => {
                json!({"type": "compaction_start", "reason": reason})
            }
            SessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                will_retry,
                error_message,
            } => {
                let mut map = Map::new();
                map.insert("type".into(), json!("compaction_end"));
                map.insert("reason".into(), json!(reason));
                if let Some(result) = result {
                    map.insert(
                        "result".into(),
                        serde_json::to_value(result).unwrap_or(Value::Null),
                    );
                }
                map.insert("aborted".into(), json!(aborted));
                map.insert("willRetry".into(), json!(will_retry));
                if let Some(err) = error_message {
                    map.insert("errorMessage".into(), json!(err));
                }
                Value::Object(map)
            }
            SessionEvent::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => json!({
                "type": "auto_retry_start",
                "attempt": attempt,
                "maxAttempts": max_attempts,
                "delayMs": delay_ms,
                "errorMessage": error_message
            }),
            SessionEvent::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => {
                let mut map = Map::new();
                map.insert("type".into(), json!("auto_retry_end"));
                map.insert("success".into(), json!(success));
                map.insert("attempt".into(), json!(attempt));
                if let Some(err) = final_error {
                    map.insert("finalError".into(), json!(err));
                }
                Value::Object(map)
            }
            SessionEvent::SummarizationRetryScheduled {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => json!({
                "type": "summarization_retry_scheduled",
                "attempt": attempt,
                "maxAttempts": max_attempts,
                "delayMs": delay_ms,
                "errorMessage": error_message
            }),
            SessionEvent::SummarizationRetryAttemptStart { source, reason } => {
                let mut map = Map::new();
                map.insert("type".into(), json!("summarization_retry_attempt_start"));
                map.insert("source".into(), json!(source));
                if let Some(reason) = reason {
                    map.insert("reason".into(), json!(reason));
                }
                Value::Object(map)
            }
            SessionEvent::SummarizationRetryFinished => {
                json!({"type": "summarization_retry_finished"})
            }
            SessionEvent::BashExecutionUpdate { id, delta } => {
                let mut map = Map::new();
                map.insert("type".into(), json!("bash_execution_update"));
                if let Some(id) = id {
                    map.insert("id".into(), json!(id));
                }
                map.insert("delta".into(), json!(delta));
                Value::Object(map)
            }
            SessionEvent::CwdChanged { cwd } => {
                json!({"type": "cwd_changed", "cwd": cwd})
            }
            SessionEvent::QuestionAsked {
                question_id,
                question,
                options,
            } => json!({
                "type": "question_asked",
                "questionId": question_id,
                "question": question,
                "options": options
            }),
            SessionEvent::QuestionAnswered {
                question_id,
                answer,
                cancelled,
            } => json!({
                "type": "question_answered",
                "questionId": question_id,
                "answer": answer,
                "cancelled": cancelled
            }),
        }
    }
}

pub fn tool_result_to_event_json(
    content: &[ContentBlock],
    details: &Option<Value>,
    structured_content: &Option<Value>,
    is_error: bool,
) -> Value {
    let mut map = Map::new();
    map.insert(
        "content".into(),
        serde_json::to_value(content).unwrap_or(json!([])),
    );
    map.insert(
        "details".into(),
        details.clone().unwrap_or_else(|| json!({})),
    );
    if let Some(sc) = structured_content {
        map.insert("structuredContent".into(), sc.clone());
    }
    map.insert("isError".into(), json!(is_error));
    Value::Object(map)
}
