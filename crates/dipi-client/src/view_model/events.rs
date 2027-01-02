use super::types::*;
use dipi_ai::types::{AgentMessage, ContentBlock, MessageContent};
use dipi_core::agent::CompactionStatus;
use dipi_core::events::tool_result_to_event_json;
use serde_json::{Value, json};

pub fn event_result_text(value: &Value) -> String {
    if let Some(content) = value.get("content").and_then(|v| v.as_array()) {
        let mut parts = Vec::new();
        for block in content {
            if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                parts.push(text.to_string());
            } else if block.get("type").and_then(|v| v.as_str()) == Some("image") {
                parts.push("[image]".into());
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if let Some(sc) = value.get("structuredContent") {
        return serde_json::to_string_pretty(sc).unwrap_or_default();
    }
    String::new()
}

pub fn message_to_view_item(msg: &AgentMessage, index: usize) -> Option<ViewItem> {
    let id = format!("m:{index}");
    let kind = match msg {
        AgentMessage::User(u) => {
            let images = match &u.content {
                MessageContent::Blocks(blocks) => blocks.iter().filter(|b| b.is_image()).count(),
                MessageContent::Text(_) => 0,
            };
            Some(ViewItemKind::User {
                text: u.content.text(),
                image_count: images,
                client_op_id: user_client_op_id(u),
            })
        }
        AgentMessage::Assistant(a) => Some(ViewItemKind::Assistant {
            blocks: a.content.clone(),
            stop_reason: a.stop_reason,
            error_message: a.error_message.clone(),
            streaming: false,
            tokens: a.usage.total(),
        }),
        AgentMessage::ToolResult(r) => Some(ViewItemKind::ToolResult {
            tool_call_id: r.tool_call_id.clone(),
            name: r.tool_name.clone(),
            content: r.content_text(),
            is_error: r.is_error,
        }),
        AgentMessage::CompactionSummary(c) => Some(ViewItemKind::CompactionSummary {
            summary: c.summary.clone(),
            tokens_before: c.tokens_before,
            tokens_after: None,
        }),
        AgentMessage::BranchSummary(b) => Some(ViewItemKind::Info {
            text: format!("Branch summary: {}", b.summary.lines().next().unwrap_or("")),
        }),
        AgentMessage::Custom(c) => Some(ViewItemKind::Info {
            text: c.content.text(),
        }),
        AgentMessage::BashExecution(b) => Some(ViewItemKind::Info {
            text: format!("$ {}\n{}", b.command, b.output),
        }),
        AgentMessage::System(_) => None,
    }?;
    Some(ViewItem {
        id,
        version: 1,
        kind,
    })
}

pub(crate) fn user_client_op_id(user: &dipi_ai::types::UserMessage) -> Option<String> {
    user.source
        .as_ref()
        .and_then(|source| source.get("clientOpId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

pub fn meta_from_state(state: &Value, session_id: &str) -> ViewMeta {
    let mut meta = ViewMeta {
        session_id: session_id.to_string(),
        session_file: state
            .get("sessionFile")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        cwd: state
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        session_name: state
            .get("sessionName")
            .and_then(Value::as_str)
            .map(str::to_string),
        workspace_name: state
            .get("workspaceName")
            .and_then(Value::as_str)
            .map(str::to_string),
        model: state.get("model").cloned(),
        thinking_level: state
            .get("thinkingLevel")
            .and_then(Value::as_str)
            .map(str::to_string),
        streaming: state
            .get("isStreaming")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_compacting: state
            .get("isCompacting")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ..Default::default()
    };
    if let Some(q) = state.get("question") {
        meta.question = serde_json::from_value::<ViewQuestion>(q.clone()).ok();
    }
    if let Some(c) = state.get("compaction") {
        meta.compaction = serde_json::from_value::<CompactionStatus>(c.clone()).ok();
    }
    meta
}

/// Helper for tests: compute a canonical textual projection of a session model.
pub fn model_fingerprint(model: &SessionViewModel) -> Value {
    json!({
        "items": serde_json::to_value(&model.items).unwrap_or(Value::Null),
        "meta": serde_json::to_value(&model.meta).unwrap_or(Value::Null),
    })
}

/// Helper used by server/tests to apply an artificial tool preview payload.
pub fn tool_preview_json(text: &str, is_error: bool) -> Value {
    tool_result_to_event_json(&[ContentBlock::text(text)], &None, &None, is_error)
}
