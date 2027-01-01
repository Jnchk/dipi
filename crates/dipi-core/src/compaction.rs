use crate::config::Settings;
use crate::messages::{convert_to_llm, serialize_conversation};
use crate::model_registry::ResolvedModel;
use dipi_ai::api::{EventSink, StreamRequest, stream_model};
use dipi_ai::types::{
    AgentMessage, AssistantMessage, ContentBlock, LlmMessage, MessageContent, Model, StopReason,
    ThinkingLevel, Usage,
};
use dipi_session::{SessionEntry, SessionManager};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const COMPACTION_SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

pub const COMPACTION_SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.\n\nUse this EXACT format:\n\n## Goal\n[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]\n\n## Constraints & Preferences\n- [Any constraints, preferences, or requirements mentioned by user]\n- [Or \"(none)\" if none were mentioned]\n\n## Progress\n### Done\n- [x] [Completed tasks/changes]\n\n### In Progress\n- [ ] [Current work]\n\n### Blocked\n- [Issues preventing progress, if any]\n\n## Key Decisions\n- **[Decision]**: [Brief rationale]\n\n## Next Steps\n1. [Ordered list of what should happen next]\n\n## Critical Context\n- [Any data, examples, or references needed to continue]\n- [Or \"(none)\" if not applicable]\n\nKeep each section concise. Preserve exact file paths, function names, and error messages.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionResult {
    pub summary: String,
    #[serde(rename = "firstKeptEntryId")]
    pub first_kept_entry_id: String,
    #[serde(rename = "tokensBefore")]
    pub tokens_before: u64,
    #[serde(
        rename = "estimatedTokensAfter",
        skip_serializing_if = "Option::is_none"
    )]
    pub estimated_tokens_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    /// Projected post-compaction context used in-process to trim live
    /// transcript/view-model items; not serialized into persisted results/events.
    #[serde(skip)]
    pub context_messages: Vec<AgentMessage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileOpsDetails {
    #[serde(rename = "readFiles")]
    pub read_files: Vec<String>,
    #[serde(rename = "modifiedFiles")]
    pub modified_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CompactionPreparation {
    pub first_kept_entry_id: Option<String>,
    pub messages_to_summarize: Vec<AgentMessage>,
    pub tokens_before: u64,
    pub previous_summary: Option<String>,
    pub read_files: Vec<String>,
    pub modified_files: Vec<String>,
    pub retain_none: bool,
}

fn estimate_content_chars(blocks: &[ContentBlock]) -> usize {
    let mut chars = 0usize;
    for block in blocks {
        match block {
            ContentBlock::Text { text, .. } => chars += text.chars().count(),
            ContentBlock::Thinking { thinking, .. } => chars += thinking.chars().count(),
            ContentBlock::Image { .. } => chars += 4800,
            ContentBlock::ToolCall {
                name, arguments, ..
            } => {
                chars += name.len()
                    + serde_json::to_string(arguments)
                        .map(|s| s.len())
                        .unwrap_or(0);
            }
        }
    }
    chars
}

pub fn estimate_tokens_text(text: &str) -> u64 {
    text.chars().count().div_ceil(4) as u64
}

pub fn estimate_tokens_message(message: &AgentMessage) -> u64 {
    match message {
        AgentMessage::System(s) => {
            estimate_tokens_text(&crate::messages::system_message_text(s)) + 4
        }
        AgentMessage::User(u) => {
            let chars = match &u.content {
                MessageContent::Text(s) => s.chars().count(),
                MessageContent::Blocks(b) => estimate_content_chars(b),
            };
            chars.div_ceil(4) as u64 + 4
        }
        AgentMessage::Assistant(a) => estimate_content_chars(&a.content).div_ceil(4) as u64 + 4,
        AgentMessage::ToolResult(r) => {
            let chars: usize = r
                .content
                .iter()
                .map(|b| match b {
                    ContentBlock::Text { text, .. } => text.chars().count(),
                    ContentBlock::Image { .. } => 4800,
                    _ => 0,
                })
                .sum();
            chars.div_ceil(4) as u64 + 4
        }
        AgentMessage::BashExecution(b) => {
            if b.exclude_from_context == Some(true) {
                0
            } else {
                estimate_tokens_text(&b.output) + 10
            }
        }
        AgentMessage::Custom(c) => {
            let chars = match &c.content {
                MessageContent::Text(s) => s.chars().count(),
                MessageContent::Blocks(b) => estimate_content_chars(b),
            };
            chars.div_ceil(4) as u64 + 4
        }
        AgentMessage::BranchSummary(b) => estimate_tokens_text(&b.summary) + 10,
        AgentMessage::CompactionSummary(c) => estimate_tokens_text(&c.summary) + 10,
    }
}

fn last_valid_assistant_usage(
    messages: &[AgentMessage],
    min_timestamp: Option<i64>,
) -> Option<(usize, &Usage)> {
    for (i, message) in messages.iter().enumerate().rev() {
        if let AgentMessage::Assistant(a) = message
            && a.stop_reason != StopReason::Aborted
            && a.stop_reason != StopReason::Error
            && a.usage.total() > 0
            && min_timestamp.is_none_or(|ts| a.timestamp > ts)
        {
            return Some((i, &a.usage));
        }
    }
    None
}

pub fn estimate_context_tokens(messages: &[AgentMessage]) -> u64 {
    // Assistant usage recorded before a compaction checkpoint describes the old,
    // much larger context. Kept recent messages can include such pre-compaction
    // assistants too, so only trust usage from an assistant generated *after* the
    // latest compaction timestamp; otherwise estimate the context from content.
    let compaction = messages
        .iter()
        .rposition(|message| matches!(message, AgentMessage::CompactionSummary(_)));
    let start = compaction.map(|idx| idx + 1).unwrap_or(0);
    let compaction_ts = compaction.map(|idx| messages[idx].timestamp());
    if let Some((idx, usage)) = last_valid_assistant_usage(&messages[start..], compaction_ts) {
        let idx = idx + start;
        let mut total = usage.total();
        for message in &messages[idx + 1..] {
            total += estimate_tokens_message(message);
        }
        return total;
    }
    messages.iter().map(estimate_tokens_message).sum()
}

pub fn should_compact(context_tokens: u64, context_window: u64, reserve_tokens: u64) -> bool {
    context_window > 0 && context_tokens > context_window.saturating_sub(reserve_tokens)
}

/// Automatic (smart) compaction trigger: either the safety reserve is about to be
/// exceeded or the configured percentage threshold of the context window has been
/// reached. Manual `/compact` does not use this helper and keeps its original behavior.
pub fn should_auto_compact(
    context_tokens: u64,
    context_window: u64,
    reserve_tokens: u64,
    threshold_percent: Option<f64>,
) -> bool {
    if context_window == 0 {
        return false;
    }
    if should_compact(context_tokens, context_window, reserve_tokens) {
        return true;
    }
    let Some(percent) = threshold_percent.filter(|p| *p > 0.0) else {
        return false;
    };
    let threshold_tokens = (context_window as f64 * percent / 100.0).ceil() as u64;
    context_tokens >= threshold_tokens
}

fn is_excluded_from_context(message: &AgentMessage) -> bool {
    matches!(
        message,
        AgentMessage::BashExecution(b) if b.exclude_from_context == Some(true)
    )
}

fn is_cut_point_message(message: &AgentMessage) -> bool {
    matches!(
        message.role(),
        "user" | "assistant" | "bashExecution" | "custom" | "branchSummary" | "compactionSummary"
    )
}

fn is_turn_start_message(message: &AgentMessage) -> bool {
    matches!(
        message.role(),
        "user" | "bashExecution" | "custom" | "branchSummary"
    )
}

fn extract_file_ops(entries: &[SessionEntry], messages: &[AgentMessage]) -> FileOpsDetails {
    let mut read = BTreeSet::new();
    let mut modified = BTreeSet::new();
    // Carry previous dipi-generated compaction details.
    for entry in entries {
        if entry.kind == "compaction"
            && entry.get("fromHook").and_then(|v| v.as_bool()) != Some(true)
            && let Some(details) = entry.get("details")
        {
            if let Some(arr) = details.get("readFiles").and_then(|v| v.as_array()) {
                for p in arr.iter().filter_map(|v| v.as_str()) {
                    read.insert(p.to_string());
                }
            }
            if let Some(arr) = details.get("modifiedFiles").and_then(|v| v.as_array()) {
                for p in arr.iter().filter_map(|v| v.as_str()) {
                    modified.insert(p.to_string());
                }
            }
        }
    }
    for message in messages {
        if let AgentMessage::Assistant(a) = message {
            for block in &a.content {
                if let ContentBlock::ToolCall {
                    name, arguments, ..
                } = block
                {
                    let path = arguments.get("path").and_then(|v| v.as_str());
                    if let Some(path) = path {
                        match name.as_str() {
                            "read" => {
                                read.insert(path.to_string());
                            }
                            "write" | "edit" => {
                                modified.insert(path.to_string());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    let read_files = read
        .into_iter()
        .filter(|f| !modified.contains(f))
        .collect::<Vec<_>>();
    FileOpsDetails {
        read_files,
        modified_files: modified.into_iter().collect(),
    }
}

pub fn prepare_compaction(
    session: &SessionManager,
    settings: &Settings,
    model: &Model,
    force_if_empty: bool,
) -> Option<CompactionPreparation> {
    let context_entries = session.build_context_entries(None);
    let (all_messages, _, _) = session.build_projection(None);
    if all_messages.is_empty() {
        return None;
    }
    let tokens_before = estimate_context_tokens(&all_messages);
    let keep_recent = settings.compaction_keep_recent(&model.provider, &model.id);

    // Build projected entry list with messages.
    let mut projected: Vec<(SessionEntry, Vec<AgentMessage>)> = Vec::new();
    let edits = collect_edits(&context_entries);
    for (index, entry) in context_entries.iter().enumerate() {
        if entry.kind == "compaction" && index > 0 {
            projected.push((entry.clone(), vec![]));
            continue;
        }
        let msgs = project_entry(entry, edits.get(&entry.id).copied());
        projected.push((entry.clone(), msgs));
    }
    let prev_compaction_index = projected
        .iter()
        .position(|(e, m)| e.kind == "compaction" && !m.is_empty());
    let mut previous_summary = None;
    let mut boundary_start = 0usize;
    if let Some(idx) = prev_compaction_index {
        previous_summary = projected[idx].0.get_str("summary").map(|s| s.to_string());
        boundary_start = idx + 1;
    }
    if boundary_start >= projected.len() {
        return None;
    }
    // Valid cut points.
    let mut cut_points = Vec::new();
    for (idx, (_, msgs)) in projected.iter().enumerate().skip(boundary_start) {
        if projected[idx].0.kind != "compaction"
            && msgs
                .iter()
                .any(|m| !is_excluded_from_context(m) && is_cut_point_message(m))
        {
            cut_points.push(idx);
        }
    }
    let mut cut_index = cut_points.first().copied().unwrap_or(boundary_start);
    if !cut_points.is_empty() {
        let mut accumulated = 0u64;
        let mut found = false;
        for i in (boundary_start..projected.len()).rev() {
            let tokens: u64 = projected[i]
                .1
                .iter()
                .filter(|m| !is_excluded_from_context(m))
                .map(estimate_tokens_message)
                .sum();
            if tokens == 0 {
                continue;
            }
            accumulated += tokens;
            if accumulated >= keep_recent {
                cut_index = cut_points
                    .iter()
                    .copied()
                    .find(|c| *c >= i)
                    .unwrap_or(*cut_points.last().unwrap());
                found = true;
                break;
            }
        }
        if !found {
            // Total recent tokens are below keepRecentTokens. Keep the newest cut
            // point (typically the latest user turn) and summarize everything before
            // it, instead of cutting at the first entry which would leave nothing to
            // summarize and make automatic compaction fail on smaller windows.
            cut_index = *cut_points.last().unwrap();
        }
    }
    // Find turn start for split turns (assistant cut point) and gather messages.
    let cut_entry = &projected[cut_index];
    let starts_turn = cut_entry
        .1
        .iter()
        .any(|m| !is_excluded_from_context(m) && is_turn_start_message(m));
    let mut history_end = cut_index;
    let mut turn_prefix = Vec::new();
    if !starts_turn
        && !cut_entry.1.is_empty()
        && let Some(turn_start) = (boundary_start..=cut_index)
            .rev()
            .find(|i| {
                projected[*i]
                    .1
                    .iter()
                    .any(|m| !is_excluded_from_context(m) && is_turn_start_message(m))
            })
    {
        history_end = turn_start;
        for (_, msgs) in &projected[turn_start..cut_index] {
            turn_prefix.extend(
                msgs.iter()
                    .filter(|m| m.role() != "system" && !is_excluded_from_context(m))
                    .cloned(),
            );
        }
    }
    let mut messages_to_summarize: Vec<AgentMessage> = projected[boundary_start..history_end]
        .iter()
        .flat_map(|(_, msgs)| {
            msgs.iter()
                .filter(|m| m.role() != "system" && !is_excluded_from_context(m))
                .cloned()
        })
        .collect();
    if !turn_prefix.is_empty() {
        // Fold turn prefix into the same summarization request; preserves context.
        messages_to_summarize.extend(turn_prefix);
    }
    let first_kept_entry_id = projected.get(cut_index).map(|(e, _)| e.id.clone());
    let retain_none = messages_to_summarize.is_empty();
    if retain_none {
        if !force_if_empty {
            return None;
        }
        messages_to_summarize = projected[boundary_start..]
            .iter()
            .flat_map(|(_, msgs)| {
                msgs.iter()
                    .filter(|m| m.role() != "system" && !is_excluded_from_context(m))
                    .cloned()
            })
            .collect();
        if messages_to_summarize.is_empty() {
            return None;
        }
    }
    let file_ops = extract_file_ops(&context_entries, &messages_to_summarize);
    Some(CompactionPreparation {
        first_kept_entry_id: if retain_none {
            None
        } else {
            first_kept_entry_id
        },
        messages_to_summarize,
        tokens_before,
        previous_summary,
        read_files: file_ops.read_files,
        modified_files: file_ops.modified_files,
        retain_none,
    })
}

fn collect_edits(entries: &[SessionEntry]) -> std::collections::HashMap<String, &SessionEntry> {
    let mut map = std::collections::HashMap::new();
    for entry in entries {
        if entry.kind == "context_edit"
            && let Some(target) = entry.get_str("targetId")
        {
            map.insert(target.to_string(), entry);
        }
    }
    map
}

fn project_entry(entry: &SessionEntry, edit: Option<&SessionEntry>) -> Vec<AgentMessage> {
    let mut messages = SessionManager::entry_to_context_messages(entry);
    if let Some(edit) = edit {
        let replacement = edit.get("replacement");
        match replacement {
            None | Some(Value::Null) => messages.clear(),
            Some(rep) => {
                let content = rep.get("content").cloned().unwrap_or(json!(""));
                for msg in &mut messages {
                    match msg {
                        AgentMessage::User(u) => {
                            u.content = match &content {
                                Value::String(s) => MessageContent::Text(s.clone()),
                                Value::Array(_) => serde_json::from_value(content.clone())
                                    .unwrap_or(MessageContent::Text(String::new())),
                                _ => MessageContent::Text(content.to_string()),
                            };
                        }
                        AgentMessage::Assistant(a) => {
                            a.content = match &content {
                                Value::String(s) => vec![ContentBlock::text(s.clone())],
                                Value::Array(_) => {
                                    serde_json::from_value(content.clone()).unwrap_or_default()
                                }
                                _ => vec![ContentBlock::text(content.to_string())],
                            };
                        }
                        AgentMessage::ToolResult(r) => {
                            r.content = match &content {
                                Value::String(s) => vec![ContentBlock::text(s.clone())],
                                Value::Array(_) => {
                                    serde_json::from_value(content.clone()).unwrap_or_default()
                                }
                                _ => vec![ContentBlock::text(content.to_string())],
                            };
                        }
                        AgentMessage::Custom(c) => {
                            c.content = match &content {
                                Value::String(s) => MessageContent::Text(s.clone()),
                                Value::Array(_) => serde_json::from_value(content.clone())
                                    .unwrap_or(MessageContent::Text(String::new())),
                                _ => MessageContent::Text(content.to_string()),
                            };
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    messages
}

pub struct SummarizationOutcome {
    pub text: String,
    pub usage: Usage,
}

pub async fn generate_summary(
    preparation: &CompactionPreparation,
    model: &Model,
    resolved: &ResolvedModel,
    thinking_level: ThinkingLevel,
    custom_instructions: Option<&str>,
    cancel: dipi_ai::CancelToken,
    session_id: Option<&str>,
) -> Result<SummarizationOutcome, String> {
    let llm_messages = convert_to_llm(&preparation.messages_to_summarize);
    let conversation_text = serialize_conversation(&llm_messages);
    let mut prompt = format!("<conversation>\n{conversation_text}\n</conversation>\n\n");
    if let Some(prev) = &preparation.previous_summary {
        prompt.push_str(&format!(
            "<previous-summary>\n{prev}\n</previous-summary>\n\n"
        ));
    }
    prompt.push_str(COMPACTION_SUMMARIZATION_PROMPT);
    if let Some(instructions) = custom_instructions.filter(|s| !s.trim().is_empty()) {
        prompt.push_str(&format!("\n\nAdditional focus: {instructions}"));
    }
    let request = StreamRequest {
        model: model.clone(),
        messages: vec![
            LlmMessage::System {
                content: COMPACTION_SUMMARIZATION_SYSTEM_PROMPT.to_string(),
                timestamp: None,
            },
            LlmMessage::User {
                content: MessageContent::Text(prompt),
                timestamp: dipi_ai::now_ms(),
            },
        ],
        tools: vec![],
        thinking_level: if model.reasoning {
            thinking_level
        } else {
            ThinkingLevel::Off
        },
        thinking_budgets: Default::default(),
        api_key: resolved.api_key.clone(),
        headers: resolved.headers.clone(),
        timeout_ms: Some(300_000),
        max_tokens: Some(model.max_tokens.clamp(1024, 16_384)),
        sampling_params: None,
        session_id: session_id.map(|s| s.to_string()),
        signal: cancel,
    };
    let sink = EventSink::new(None);
    let response: AssistantMessage = stream_model(request, sink).await;
    match response.stop_reason {
        StopReason::Error => {
            return Err(format!(
                "Compaction failed: {}",
                response
                    .error_message
                    .clone()
                    .unwrap_or_else(|| "Unknown error".into())
            ));
        }
        StopReason::Length => {
            return Err(
                "Compaction failed: generation hit the token cap and the summary is incomplete"
                    .into(),
            );
        }
        StopReason::Aborted => return Err("Compaction cancelled".into()),
        _ => {}
    }
    if response
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::ToolCall { .. }))
    {
        return Err("Compaction failed: Summarization attempted to call a tool".into());
    }
    Ok(SummarizationOutcome {
        text: response.text(),
        usage: response.usage,
    })
}

pub fn format_file_operations(read_files: &[String], modified_files: &[String]) -> String {
    let mut sections = Vec::new();
    if !read_files.is_empty() {
        sections.push(format!(
            "<read-files>\n{}\n</read-files>",
            read_files.join("\n")
        ));
    }
    if !modified_files.is_empty() {
        sections.push(format!(
            "<modified-files>\n{}\n</modified-files>",
            modified_files.join("\n")
        ));
    }
    if sections.is_empty() {
        String::new()
    } else {
        format!("\n\n{}", sections.join("\n\n"))
    }
}

pub fn finalize_compaction(
    session: &mut SessionManager,
    preparation: &CompactionPreparation,
    outcome: SummarizationOutcome,
) -> Result<CompactionResult, String> {
    let mut summary = outcome.text;
    summary.push_str(&format_file_operations(
        &preparation.read_files,
        &preparation.modified_files,
    ));
    let details = json!({
        "readFiles": preparation.read_files,
        "modifiedFiles": preparation.modified_files
    });
    // Keep the current system prompt attached to the compaction checkpoint so
    // the next request in the same run still has its system instructions.
    let system_message = session
        .build_session_context(None)
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            AgentMessage::System(_) => serde_json::to_value(message).ok(),
            _ => None,
        });
    let entry = if preparation.retain_none || preparation.first_kept_entry_id.is_none() {
        session.append_compaction_retain_none(
            &summary,
            preparation.tokens_before,
            Some(&outcome.usage),
            Some(details.clone()),
            system_message,
        )?
    } else {
        session.append_compaction(
            &summary,
            preparation.first_kept_entry_id.as_deref().unwrap_or(""),
            preparation.tokens_before,
            Some(&outcome.usage),
            Some(details.clone()),
            system_message,
        )?
    };
    let first_kept = entry
        .get_str("firstKeptEntryId")
        .unwrap_or(&entry.id)
        .to_string();
    session.prune_history_before(&first_kept);
    let context = session.build_session_context(None);
    let estimated_after = estimate_context_tokens(&context.messages);
    Ok(CompactionResult {
        summary,
        first_kept_entry_id: first_kept,
        tokens_before: preparation.tokens_before,
        estimated_tokens_after: Some(estimated_after),
        usage: Some(outcome.usage),
        details: Some(details),
        context_messages: context.messages,
    })
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
mod auto_compact_tests {
    use super::*;

    #[test]
    fn auto_compaction_threshold_percent_and_reserve() {
        // 128k window, 90% threshold => 115200 tokens.
        assert!(!should_auto_compact(100_000, 128_000, 16_384, Some(90.0)));
        assert!(should_auto_compact(115_200, 128_000, 16_384, Some(90.0)));
        // Reserve safety triggers first: 128000 - 16384 = 111616.
        assert!(should_auto_compact(111_617, 128_000, 16_384, Some(99.0)));
        // Custom lower threshold triggers earlier while keeping recent context.
        assert!(should_auto_compact(64_000, 128_000, 16_384, Some(50.0)));
        assert!(!should_auto_compact(63_999, 128_000, 16_384, Some(50.0)));
        // Unknown windows never auto-compact.
        assert!(!should_auto_compact(10_000, 0, 0, Some(10.0)));
    }
}

#[cfg(test)]
mod context_estimate_tests {
    use super::*;
    use dipi_ai::types::CompactionSummaryMessage;

    fn model() -> Model {
        serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1"
        }))
        .unwrap()
    }

    #[test]
    fn auto_prepare_falls_back_to_latest_cut_point_when_below_keep_recent() {
        let dir = tempfile::tempdir().unwrap();
        let mut session =
            SessionManager::create(dir.path(), dir.path(), None, false, None, None).unwrap();
        let user = |text: &str, ts: i64| {
            AgentMessage::User(dipi_ai::types::UserMessage {
                content: MessageContent::Text(text.into()),
                timestamp: ts,
                source: None,
            })
        };
        session.append_message(&user("first question", 1)).unwrap();
        let mut assistant = AssistantMessage::empty(&model());
        assistant.stop_reason = StopReason::Stop;
        assistant.content = vec![ContentBlock::text("first answer")];
        assistant.usage.total_tokens = 20;
        session
            .append_message(&AgentMessage::Assistant(assistant))
            .unwrap();
        session.append_message(&user("second question", 3)).unwrap();
        let prep = prepare_compaction(&session, &Settings::default(), &model(), false)
            .expect("fallback should summarize earlier turns instead of failing");
        assert!(!prep.messages_to_summarize.is_empty());
        let combined = prep
            .messages_to_summarize
            .iter()
            .map(|m| match m {
                AgentMessage::User(u) => u.content.text(),
                AgentMessage::Assistant(a) => a.text(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(combined.contains("first question"), "{combined}");
        assert!(combined.contains("first answer"), "{combined}");
        assert!(!combined.contains("second question"), "{combined}");
        assert!(!prep.retain_none);
    }

    #[test]
    fn estimate_ignores_stale_assistant_usage_before_compaction_summary() {
        let mut old = AssistantMessage::empty(&model());
        old.stop_reason = StopReason::Stop;
        old.content = vec![ContentBlock::text("old answer")];
        old.usage.total_tokens = 50_000;
        old.usage.input = 50_000;
        let mut fresh = AssistantMessage::empty(&model());
        fresh.stop_reason = StopReason::Stop;
        fresh.content = vec![ContentBlock::text("fresh")];
        fresh.usage.total_tokens = 120;
        fresh.usage.input = 120;
        let messages = vec![
            AgentMessage::User(dipi_ai::types::UserMessage {
                content: MessageContent::Text("old question".into()),
                timestamp: 1,
                source: None,
            }),
            AgentMessage::Assistant(old),
            AgentMessage::CompactionSummary(CompactionSummaryMessage {
                summary: "short summary".into(),
                tokens_before: 50_000,
                timestamp: 2,
            }),
            AgentMessage::User(dipi_ai::types::UserMessage {
                content: MessageContent::Text("new question".into()),
                timestamp: 3,
                source: None,
            }),
            AgentMessage::Assistant(fresh),
        ];
        let tokens = estimate_context_tokens(&messages);
        // Fresh assistant usage (120) + nothing after, NOT stale 50k.
        assert_eq!(tokens, 120);
        // Without fresh assistant, estimate from summary + recent messages only.
        let without_fresh = &messages[..4];
        let tokens2 = estimate_context_tokens(without_fresh);
        assert!(
            tokens2 < 1000,
            "expected small post-compaction estimate, got {tokens2}"
        );
        assert!(tokens2 > 0);

        // A kept recent assistant generated *before* the compaction checkpoint has
        // stale huge usage even though it appears after the summary in projected
        // context; it must not keep the header at the pre-compaction percentage.
        let mut kept_old = AssistantMessage::empty(&model());
        kept_old.stop_reason = StopReason::Stop;
        kept_old.content = vec![ContentBlock::text("kept old answer")];
        kept_old.usage.total_tokens = 50_000;
        kept_old.usage.input = 50_000;
        kept_old.timestamp = 1; // before summary timestamp 2
        let post = vec![
            AgentMessage::CompactionSummary(CompactionSummaryMessage {
                summary: "compacted summary".into(),
                tokens_before: 50_000,
                timestamp: 2,
            }),
            AgentMessage::Assistant(kept_old),
            AgentMessage::User(dipi_ai::types::UserMessage {
                content: MessageContent::Text("next question".into()),
                timestamp: 3,
                source: None,
            }),
        ];
        let tokens3 = estimate_context_tokens(&post);
        assert!(tokens3 < 1000, "stale kept usage leaked: {tokens3}");
        assert!(tokens3 > 0);
    }
}

#[cfg(test)]
mod finalize_tests {
    use super::*;
    use dipi_ai::types::SystemMessage;

    fn model() -> Model {
        serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1"
        }))
        .unwrap()
    }

    #[test]
    fn compaction_checkpoint_keeps_system_prompt_for_same_run_request() {
        let dir = tempfile::tempdir().unwrap();
        let mut session =
            SessionManager::create(dir.path(), dir.path(), None, false, None, None).unwrap();
        session
            .append_message(&AgentMessage::System(SystemMessage::with_text(
                "SYSTEM RULES",
            )))
            .unwrap();
        session
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "question",
            )))
            .unwrap();
        let mut assistant = AssistantMessage::empty(&model());
        assistant.stop_reason = StopReason::Stop;
        assistant.content = vec![ContentBlock::text("answer")];
        session
            .append_message(&AgentMessage::Assistant(assistant))
            .unwrap();
        let prep = prepare_compaction(&session, &Settings::default(), &model(), true)
            .expect("nothing to compact");
        let outcome = SummarizationOutcome {
            text: "summary".into(),
            usage: Usage::default(),
        };
        let result = finalize_compaction(&mut session, &prep, outcome).unwrap();
        assert!(result.summary.contains("summary"));
        let context = session.build_session_context(None);
        assert!(
            matches!(
                context.messages.first(),
                Some(AgentMessage::System(message)) if message.text().contains("SYSTEM RULES")
            ),
            "system prompt missing after compaction: {:?}",
            context.messages
        );
        assert!(
            context
                .messages
                .iter()
                .any(|message| matches!(message, AgentMessage::CompactionSummary(_)))
        );
    }
}

#[cfg(test)]
mod session_projection_token_tests {
    use super::*;
    use dipi_ai::types::{AssistantMessage, ContentBlock, ToolResultMessage, UserMessage};
    use dipi_session::SessionManager;
    use serde_json::json;

    #[test]
    fn fast_context_token_estimate_matches_message_projection() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-session-fast-estimate-{}-{}",
            std::process::id(),
            dipi_ai::types::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let agent_dir = dir.join("agent");
        let cwd = dir.join("project");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let mut mgr = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let model = &dipi_ai::models::builtin_models()[0];
        mgr.append_message(&AgentMessage::User(UserMessage::text("hello world")))
            .unwrap();
        let mut assistant = AssistantMessage::empty(model);
        assistant.stop_reason = dipi_ai::StopReason::ToolUse;
        assistant.content = vec![
            ContentBlock::thinking("think about it"),
            ContentBlock::text("answer text"),
            ContentBlock::tool_call("c1", "bash", json!({"command": "echo hi"})),
        ];
        assistant.usage.total_tokens = 120;
        mgr.append_message(&AgentMessage::Assistant(assistant))
            .unwrap();
        mgr.append_message(&AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "c1".into(),
            tool_name: "bash".into(),
            content: vec![ContentBlock::text("output result")],
            details: Some(json!({})),
            usage: None,
            nested_calls: None,
            is_error: false,
            duration_ms: Some(1),
            timestamp: dipi_ai::types::now_ms(),
        }))
        .unwrap();
        let regular = estimate_context_tokens(&mgr.build_session_context(None).messages);
        let fast = mgr.estimate_context_tokens_fast();
        assert_eq!(regular, fast);

        let mut compacted =
            SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        compacted
            .append_message(&AgentMessage::User(UserMessage::text("old question")))
            .unwrap();
        let mut old_assistant = AssistantMessage::empty(model);
        old_assistant.stop_reason = dipi_ai::StopReason::Stop;
        old_assistant.content = vec![ContentBlock::text("old answer")];
        old_assistant.usage.total_tokens = 5000;
        compacted
            .append_message(&AgentMessage::Assistant(old_assistant))
            .unwrap();
        let usage = Usage {
            input: 100,
            output: 20,
            total_tokens: 120,
            ..Default::default()
        };
        compacted
            .append_compaction_retain_none(
                "compacted summary text",
                120,
                Some(&usage),
                Some(json!({"readFiles": [], "modifiedFiles": []})),
                None,
            )
            .unwrap();
        compacted
            .append_message(&AgentMessage::User(UserMessage::text("new question")))
            .unwrap();
        let regular2 = estimate_context_tokens(&compacted.build_session_context(None).messages);
        let fast2 = compacted.estimate_context_tokens_fast();
        assert_eq!(regular2, fast2);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod excluded_bash_tests {
    use super::*;
    use dipi_ai::types::{BashExecutionMessage, UserMessage};

    #[test]
    fn excluded_bash_is_ignored_by_context_estimates_and_compaction_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut session =
            SessionManager::create(dir.path(), dir.path(), None, false, None, None).unwrap();
        let user = AgentMessage::User(UserMessage::text("hello"));
        session.append_message(&user).unwrap();
        let base_fast = session.estimate_context_tokens_fast();
        let excluded = AgentMessage::BashExecution(BashExecutionMessage {
            command: "echo huge".into(),
            output: "x".repeat(4000),
            exit_code: Some(0),
            cancelled: false,
            truncated: false,
            full_output_path: None,
            full_output_error: None,
            exclude_from_context: Some(true),
            timestamp: 1,
        });
        session.append_message(&excluded).unwrap();
        assert_eq!(session.estimate_context_tokens_fast(), base_fast);
        let projected = session.build_session_context(None).messages;
        assert_eq!(estimate_context_tokens(&projected), base_fast);
        assert_eq!(estimate_tokens_message(&excluded), 0);
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1"
        }))
        .unwrap();
        let prep = prepare_compaction(&session, &Settings::default(), &model, false);
        if let Some(prep) = prep {
            assert!(
                !prep
                    .messages_to_summarize
                    .iter()
                    .any(|m| matches!(m, AgentMessage::BashExecution(_))),
                "{:?}",
                prep.messages_to_summarize
            );
        }
    }
}
