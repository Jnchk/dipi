use dipi_ai::types::{
    AgentMessage, AssistantMessage, ContentBlock, LlmMessage, MessageContent, SystemMessage,
    ToolResultMessage, Usage, UserMessage, now_ms,
};

pub const COMPACTION_SUMMARY_PREFIX: &str = "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
pub const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";
pub const BRANCH_SUMMARY_PREFIX: &str =
    "The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
pub const BRANCH_SUMMARY_SUFFIX: &str = "</summary>";

pub fn system_message_text(message: &SystemMessage) -> String {
    match &message.content {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        Some(serde_json::Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => {
            if let Some(sections) = &message.sections {
                let mut parts = Vec::new();
                if let Some(preamble) = sections.get("preamble").and_then(|v| v.as_str()) {
                    parts.push(preamble.to_string());
                }
                for (name, value) in sections {
                    if name == "preamble" {
                        continue;
                    }
                    if let Some(text) = value.as_str() {
                        parts.push(text.to_string());
                    }
                }
                parts.join("\n\n")
            } else {
                String::new()
            }
        }
    }
}

pub fn bash_execution_to_text(msg: &dipi_ai::types::BashExecutionMessage) -> String {
    let mut text = format!("Ran `{}`\n", msg.command);
    if !msg.output.is_empty() {
        text.push_str(&format!("```\n{}\n```", msg.output));
    } else {
        text.push_str("(no output)");
    }
    if msg.cancelled {
        text.push_str("\n\n(command cancelled)");
    } else if let Some(code) = msg.exit_code
        && code != 0
    {
        text.push_str(&format!("\n\nCommand exited with code {code}"));
    }
    if msg.truncated {
        let note = if let Some(p) = &msg.full_output_path {
            format!("Output truncated. Full output: {p}")
        } else if let Some(e) = &msg.full_output_error {
            format!("Output truncated. Could not save the full output: {e}")
        } else {
            "Output truncated".to_string()
        };
        text.push_str(&format!("\n\n[{note}]"));
    }
    text
}

/// Mirrors Pi coding-agent `convertToLlm`.
pub fn convert_to_llm(messages: &[AgentMessage]) -> Vec<LlmMessage> {
    let mut out = Vec::new();
    for message in messages {
        match message {
            AgentMessage::System(s) => out.push(LlmMessage::System {
                content: system_message_text(s),
                timestamp: Some(s.timestamp),
            }),
            AgentMessage::User(u) => out.push(LlmMessage::User {
                content: u.content.clone(),
                timestamp: u.timestamp,
            }),
            AgentMessage::Assistant(a) => out.push(LlmMessage::Assistant(a.clone())),
            AgentMessage::ToolResult(r) => out.push(LlmMessage::ToolResult(r.clone())),
            AgentMessage::BashExecution(b) => {
                if b.exclude_from_context == Some(true) {
                    continue;
                }
                out.push(LlmMessage::User {
                    content: MessageContent::Blocks(vec![ContentBlock::text(
                        bash_execution_to_text(b),
                    )]),
                    timestamp: b.timestamp,
                });
            }
            AgentMessage::Custom(c) => {
                let content = match &c.content {
                    MessageContent::Text(s) => {
                        MessageContent::Blocks(vec![ContentBlock::text(s.clone())])
                    }
                    MessageContent::Blocks(_) => c.content.clone(),
                };
                out.push(LlmMessage::User {
                    content,
                    timestamp: c.timestamp,
                });
            }
            AgentMessage::BranchSummary(b) => out.push(LlmMessage::User {
                content: MessageContent::Blocks(vec![ContentBlock::text(format!(
                    "{BRANCH_SUMMARY_PREFIX}{}{BRANCH_SUMMARY_SUFFIX}",
                    b.summary
                ))]),
                timestamp: b.timestamp,
            }),
            AgentMessage::CompactionSummary(c) => out.push(LlmMessage::User {
                content: MessageContent::Blocks(vec![ContentBlock::text(format!(
                    "{COMPACTION_SUMMARY_PREFIX}{}{COMPACTION_SUMMARY_SUFFIX}",
                    c.summary
                ))]),
                timestamp: c.timestamp,
            }),
        }
    }
    out
}

pub fn content_text(content: &MessageContent) -> String {
    content.text()
}

pub fn usage_total(usage: &Usage) -> u64 {
    usage.total()
}

pub fn assistant_with_text(model: &dipi_ai::types::Model, text: &str) -> AssistantMessage {
    let mut m = AssistantMessage::empty(model);
    m.content.push(ContentBlock::text(text));
    m.stop_reason = dipi_ai::types::StopReason::Stop;
    m.timestamp = now_ms();
    m
}

pub fn tool_result_message(
    tool_call_id: &str,
    tool_name: &str,
    content: Vec<ContentBlock>,
    details: Option<serde_json::Value>,
    is_error: bool,
) -> ToolResultMessage {
    ToolResultMessage {
        tool_call_id: tool_call_id.to_string(),
        tool_name: tool_name.to_string(),
        content,
        details,
        usage: None,
        nested_calls: None,
        is_error,
        duration_ms: None,
        timestamp: now_ms(),
    }
}

pub fn user_message_from_prompt(text: &str, images: &[ContentBlock]) -> UserMessage {
    if images.is_empty() {
        UserMessage::text(text)
    } else {
        let mut blocks = Vec::new();
        if !text.is_empty() {
            blocks.push(ContentBlock::text(text));
        }
        blocks.extend(images.iter().cloned());
        UserMessage::with_blocks(blocks)
    }
}

pub fn text_blocks(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::text(text)]
}

pub fn serialize_conversation(messages: &[LlmMessage]) -> String {
    let mut parts = Vec::new();
    for msg in messages {
        match msg {
            LlmMessage::User { content, .. } => {
                let text = content.text();
                if !text.is_empty() {
                    parts.push(format!("[User]: {text}"));
                }
            }
            LlmMessage::Assistant(a) => {
                let text = a.text();
                if !text.is_empty() {
                    parts.push(format!("[Assistant]: {text}"));
                }
                let calls: Vec<String> = a
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolCall {
                            name, arguments, ..
                        } => {
                            let args = match arguments {
                                serde_json::Value::Object(map) => map
                                    .iter()
                                    .map(|(k, v)| {
                                        format!(
                                            "{k}={}",
                                            serde_json::to_string(v).unwrap_or_default()
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                other => serde_json::to_string(other).unwrap_or_default(),
                            };
                            Some(format!("{name}({args})"))
                        }
                        _ => None,
                    })
                    .collect();
                if !calls.is_empty() {
                    parts.push(format!("[Assistant tool calls]: {}", calls.join("; ")));
                }
            }
            LlmMessage::ToolResult(r) => {
                let text = r.content_text();
                if !text.is_empty() {
                    let truncated = truncate_for_summary(&text, 2000);
                    parts.push(format!("[Tool result]: {truncated}"));
                }
            }
            LlmMessage::System { .. } => {}
        }
    }
    parts.join("\n\n")
}

fn truncate_for_summary(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    let removed = count - max_chars;
    format!("{truncated}\n\n[... {removed} more characters truncated]")
}
