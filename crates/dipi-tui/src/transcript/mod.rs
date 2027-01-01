use crate::markdown::{RenderedLine, RenderedSource};
use crate::theme::{
    COMPACTION_STATUS_STYLE, INPUT_FOOTER_CONTEXT_HIGH_STYLE, INPUT_FOOTER_CONTEXT_STYLE,
    INPUT_FOOTER_CONTEXT_WARN_STYLE, INPUT_FOOTER_IDLE_STYLE, indented_marker,
};
use dipi_ai::types::ContentBlock;
use dipi_ai::types::StopReason;
use dipi_client::presentation::session_text::format_tokens;
use dipi_client::presentation::tool_summary::tool_call_path;
use dipi_core::agent::CompactionStatus;
use serde_json::Value;
use std::collections::BTreeSet;
use std::collections::HashMap;

pub(crate) mod activity;
pub(crate) mod render;
pub(crate) use activity::*;
pub(crate) use render::*;

#[derive(Debug, Clone)]
pub(crate) enum Entry {
    User {
        text: String,
        image_count: usize,
    },
    Assistant {
        blocks: Vec<ContentBlock>,
        stop_reason: StopReason,
        error_message: Option<String>,
        streaming: bool,
        tokens: u64,
    },
    Tool {
        id: String,
        name: String,
        args: Value,
        status: String, // running, done, error
        output: String,
        duration_ms: Option<u64>,
    },
    ToolResult {
        tool_call_id: String,
        name: String,
        content: String,
        is_error: bool,
    },
    Info {
        text: String,
        level: &'static str, // info, error, success
    },
    CompactionSummary {
        summary: String,
        tokens_before: u64,
        tokens_after: Option<u64>,
    },
    CompactionFailure {
        message: String,
        cancelled: bool,
    },
}

pub(crate) fn context_usage_style(percent: f64, known: bool) -> &'static str {
    if !known {
        INPUT_FOOTER_IDLE_STYLE
    } else if percent >= 90.0 {
        INPUT_FOOTER_CONTEXT_HIGH_STYLE
    } else if percent >= 70.0 {
        INPUT_FOOTER_CONTEXT_WARN_STYLE
    } else {
        INPUT_FOOTER_CONTEXT_STYLE
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct ContextUsage {
    pub(crate) tokens: u64,
    pub(crate) window: u64,
    pub(crate) percent: f64,
}

impl ContextUsage {
    pub(crate) fn from_stats(stats: &Value) -> Option<Self> {
        let ctx = stats.get("contextUsage")?;
        let tokens = ctx.get("tokens").and_then(Value::as_u64)?;
        let window = ctx
            .get("contextWindow")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let percent = ctx
            .get("percent")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| {
                if window > 0 {
                    tokens as f64 / window as f64 * 100.0
                } else {
                    0.0
                }
            });
        Some(Self {
            tokens,
            window,
            percent,
        })
    }

    pub(crate) fn header_label(&self) -> Option<String> {
        if self.tokens == 0 && self.window == 0 {
            return None;
        }
        if self.window > 0 {
            Some(format!(
                "ctx {:.0}% {}/{}",
                self.percent,
                format_tokens(self.tokens),
                format_tokens(self.window)
            ))
        } else {
            Some(format!("ctx {} tokens", format_tokens(self.tokens)))
        }
    }

    pub(crate) fn compact_label(&self) -> Option<String> {
        if self.tokens == 0 && self.window == 0 {
            return None;
        }
        if self.window > 0 {
            Some(format!("ctx {:.0}%", self.percent))
        } else {
            Some(format!("ctx {} tokens", format_tokens(self.tokens)))
        }
    }

    pub(crate) fn detail_text(&self) -> String {
        if self.window > 0 {
            let remaining = self.window.saturating_sub(self.tokens);
            format!(
                "Context usage: {} / {} tokens ({:.0}%)\nRemaining: ~{} tokens\nWindow: {} tokens",
                format_tokens(self.tokens),
                format_tokens(self.window),
                self.percent,
                format_tokens(remaining),
                format_tokens(self.window)
            )
        } else if self.tokens > 0 {
            format!(
                "Context usage: ~{} tokens (context window unknown)",
                format_tokens(self.tokens)
            )
        } else {
            "Context usage: 0 tokens".into()
        }
    }
}

#[derive(Default)]
pub(crate) struct ProcessStats {
    pub(crate) modified_files: BTreeSet<String>,
    pub(crate) commands: usize,
    pub(crate) mcp_requests: usize,
    pub(crate) other_tools: usize,
    pub(crate) thinking_blocks: usize,
    pub(crate) tokens: u64,
    pub(crate) has_assistant: bool,
}

impl ProcessStats {
    pub(crate) fn add_assistant(&mut self, blocks: &[ContentBlock], tokens: u64) {
        self.has_assistant = true;
        self.tokens = self.tokens.saturating_add(tokens);
        for block in blocks {
            match block {
                ContentBlock::Thinking { thinking, .. } => {
                    if !thinking.trim().is_empty() {
                        self.thinking_blocks += 1;
                    }
                }
                ContentBlock::ToolCall { name, .. } => {
                    if name.starts_with("mcp__")
                        || matches!(
                            name.as_str(),
                            "list_mcp_resources"
                                | "list_mcp_resource_templates"
                                | "read_mcp_resource"
                        )
                    {
                        self.mcp_requests += 1;
                    } else if name == "bash" || name == "powershell" {
                        self.commands += 1;
                    } else if name == "write" || name == "edit" {
                        // Count modified files only after a successful tool result
                        // (streaming tool-call arguments are not valid JSON yet).
                    } else {
                        self.other_tools += 1;
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn has_process(&self) -> bool {
        self.thinking_blocks > 0
            || !self.modified_files.is_empty()
            || self.commands > 0
            || self.mcp_requests > 0
            || self.other_tools > 0
    }

    pub(crate) fn summary_text(&self, expanded: bool) -> Option<String> {
        if !self.has_assistant {
            return None;
        }
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let files = self.modified_files.len();
        let mut parts = Vec::new();
        if files > 0 {
            parts.push(format!("✎ {files} file{} modified", plural(files)));
        }
        if self.commands > 0 {
            parts.push(format!(
                "⌘ {} command{}",
                self.commands,
                plural(self.commands)
            ));
        }
        if self.mcp_requests > 0 {
            parts.push(format!(
                "◎ {} MCP request{}",
                self.mcp_requests,
                plural(self.mcp_requests)
            ));
        }
        if self.other_tools > 0 {
            parts.push(format!(
                "⚙ {} other tool{}",
                self.other_tools,
                plural(self.other_tools)
            ));
        }
        if self.thinking_blocks > 0 {
            parts.push(format!(
                "◌ {} thinking block{}",
                self.thinking_blocks,
                plural(self.thinking_blocks)
            ));
        }
        if parts.is_empty() {
            // Keep a visible process summary for in-flight file tool calls; once a
            // phase has any real activity, zero-valued categories stay omitted so
            // later thinking/text phases never show a spurious modified-files zero.
            parts.push(format!("✎ {files} file{} modified", plural(files)));
        }
        parts.push(format!("∑ {} tokens", format_tokens(self.tokens)));
        let icon = if expanded { "▾" } else { "▸" };
        Some(format!("{}{}", indented_marker(icon), parts.join(" · ")))
    }
}

pub(crate) enum PhaseItem {
    Thinking {
        text: String,
        streaming: bool,
        cancelled: bool,
        key: usize,
    },
    ToolCall {
        id: String,
        name: String,
        args: Value,
    },
    ToolEntry(usize),
}

#[derive(Default)]
pub(crate) struct Phase {
    pub(crate) stats: ProcessStats,
    /// Chronological process items for expanded view.
    pub(crate) items: Vec<PhaseItem>,
    pub(crate) tool_calls: Vec<(String, String, Value)>,
    pub(crate) tool_entry_indices: Vec<usize>,
    pub(crate) texts: Vec<String>,
    pub(crate) text_origins: Vec<RenderedSource>,
    pub(crate) error_message: Option<String>,
    pub(crate) streaming: bool,
    pub(crate) waiting_for_token: bool,
    pub(crate) last_assistant_blocks: Vec<ContentBlock>,
    pub(crate) stop_reason: Option<StopReason>,
}

impl Phase {
    #[cfg(test)]
    pub(crate) fn add_assistant(&mut self, entry: &Entry) {
        let mut key = 0usize;
        self.add_assistant_with_keys(entry, 0, &mut key);
    }

    pub(crate) fn add_assistant_with_keys(
        &mut self,
        entry: &Entry,
        entry_index: usize,
        next_thinking_key: &mut usize,
    ) {
        if let Entry::Assistant {
            blocks,
            stop_reason,
            error_message,
            streaming,
            tokens,
        } = entry
        {
            self.stats.add_assistant(blocks, *tokens);
            self.stop_reason = Some(*stop_reason);
            self.streaming = *streaming;
            self.last_assistant_blocks = blocks.clone();
            let has_visible_block = blocks.iter().any(|block| match block {
                ContentBlock::Text { text, .. } => !text.is_empty(),
                ContentBlock::Thinking { thinking, .. } => !thinking.trim().is_empty(),
                ContentBlock::ToolCall { .. } | ContentBlock::Image { .. } => true,
            });
            self.waiting_for_token = *streaming && !has_visible_block;
            if let Some(err) = error_message
                && !err.is_empty()
            {
                self.error_message = Some(err.clone());
            }
            let last_visible_block = blocks.iter().rposition(|block| match block {
                ContentBlock::Text { text, .. } => !text.is_empty(),
                ContentBlock::Thinking { thinking, .. } => !thinking.trim().is_empty(),
                ContentBlock::ToolCall { .. } | ContentBlock::Image { .. } => true,
            });
            for (block_index, block) in blocks.iter().enumerate() {
                match block {
                    ContentBlock::Thinking { thinking, .. } => {
                        let key = *next_thinking_key;
                        *next_thinking_key += 1;
                        if !thinking.trim().is_empty() {
                            self.items.push(PhaseItem::Thinking {
                                text: thinking.clone(),
                                streaming: *streaming && last_visible_block == Some(block_index),
                                cancelled: *stop_reason == StopReason::Aborted,
                                key,
                            });
                        }
                    }
                    ContentBlock::ToolCall {
                        id,
                        name,
                        arguments,
                        ..
                    } => {
                        self.tool_calls
                            .push((id.clone(), name.clone(), arguments.clone()));
                        self.items.push(PhaseItem::ToolCall {
                            id: id.clone(),
                            name: name.clone(),
                            args: arguments.clone(),
                        });
                    }
                    ContentBlock::Text { text, .. } => {
                        if !text.is_empty() {
                            self.texts.push(text.clone());
                            self.text_origins.push(RenderedSource {
                                entry: entry_index,
                                block: block_index.min(u16::MAX as usize) as u16,
                            });
                        }
                    }
                    ContentBlock::Image { .. } => {}
                }
            }
        }
    }

    pub(crate) fn apply_modified_files(&mut self, entries: &[Entry]) {
        self.stats.modified_files.clear();
        for idx in &self.tool_entry_indices {
            let Some(entry) = entries.get(*idx) else {
                continue;
            };
            match entry {
                Entry::Tool {
                    name, args, status, ..
                } if (name == "write" || name == "edit") && status == "done" => {
                    if let Some(path) = tool_call_path(args) {
                        self.stats.modified_files.insert(path);
                    }
                }
                Entry::ToolResult {
                    tool_call_id,
                    name,
                    is_error: false,
                    ..
                } => {
                    let paired = if !tool_call_id.is_empty() {
                        self.tool_calls.iter().find(|(id, ..)| id == tool_call_id)
                    } else {
                        None
                    };
                    let tool_name = paired
                        .map(|(_, call_name, _)| call_name.as_str())
                        .unwrap_or(name.as_str());
                    if (tool_name == "write" || tool_name == "edit")
                        && let Some((_, _, args)) = paired
                        && let Some(path) = tool_call_path(args)
                    {
                        self.stats.modified_files.insert(path);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn has_process(&self) -> bool {
        self.stats.has_process()
            || !self.tool_calls.is_empty()
            || !self.tool_entry_indices.is_empty()
    }
}

pub(crate) struct BuiltTranscript {
    pub(crate) lines: Vec<RenderedLine>,
    /// Map rendered line index -> fold block id for clickable summary lines.
    pub(crate) fold_lines: HashMap<usize, usize>,
    /// Map rendered line index -> tool entry index for command/MCP output folds.
    pub(crate) tool_fold_lines: HashMap<usize, usize>,
    /// Map rendered line index -> thinking block key for per-thinking folds.
    pub(crate) thinking_fold_lines: HashMap<usize, usize>,
    /// Map rendered line index -> user entry index for long prompt folds.
    pub(crate) prompt_fold_lines: HashMap<usize, usize>,
    /// Fold block ranges used to keep expanded summaries pinned when scrolled off.
    pub(crate) fold_blocks: Vec<FoldBlockInfo>,
    /// Per-child fold ranges (thinking / command / MCP) for sticky child headers.
    pub(crate) child_folds: Vec<ChildFoldInfo>,
    /// Current activity status for the fixed footer (real icon + label, never scrolled away).
    pub(crate) activity_status: Option<ActivityKind>,
}

#[derive(Debug, Clone)]
pub(crate) struct FoldBlockInfo {
    pub(crate) block_id: usize,
    pub(crate) summary_start: usize,
    pub(crate) summary_len: usize,
    /// Exclusive end of the fold summary + expanded details (not later phase text).
    pub(crate) content_end: usize,
    pub(crate) expanded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StickyKind {
    Fold(usize),
    Tool(usize),
    Thinking(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChildFoldInfo {
    pub(crate) kind: StickyKind,
    pub(crate) summary_start: usize,
    pub(crate) summary_len: usize,
    /// Exclusive end of this child fold's summary + expanded body.
    pub(crate) content_end: usize,
    pub(crate) expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StickyHeader {
    pub(crate) kind: StickyKind,
    pub(crate) summary_start: usize,
    pub(crate) summary_len: usize,
}

/// Compute the visible transcript slice. Expanded outer phase summaries and expanded
/// child (thinking/command/MCP) headers that scrolled above the viewport are pinned at
/// the top while their own summary/body content still intersects the viewport. Each
/// pinned header reserves one blank padding row plus its summary rows.
pub(crate) fn layout_viewport(
    total_lines: usize,
    fold_blocks: &[FoldBlockInfo],
    child_folds: &[ChildFoldInfo],
    transcript_h: usize,
    scroll_from_bottom: usize,
) -> (usize, usize, Vec<StickyHeader>) {
    let len = total_lines;
    let max_scroll = len.saturating_sub(transcript_h);
    let scroll = scroll_from_bottom.min(max_scroll);
    let view_end = len.saturating_sub(scroll);
    let initial_start = view_end.saturating_sub(transcript_h);
    let mut headers = Vec::new();
    let mut reserved = 0usize;
    if transcript_h >= 3
        && let Some(block) = fold_blocks.iter().rev().find(|block| {
            block.expanded
                && block.summary_len > 0
                && block.summary_start + block.summary_len <= initial_start
                && initial_start < block.content_end
        })
    {
        let summary_len = block.summary_len.min(transcript_h.saturating_sub(2).max(1));
        if summary_len > 0 {
            headers.push(StickyHeader {
                kind: StickyKind::Fold(block.block_id),
                summary_start: block.summary_start,
                summary_len,
            });
            reserved += 1 + summary_len;
        }
    }
    let probe_after_outer = view_end.saturating_sub(transcript_h.saturating_sub(reserved).max(1));
    let remaining = transcript_h.saturating_sub(reserved);
    if remaining >= 3
        && let Some(child) = child_folds.iter().rev().find(|child| {
            child.expanded
                && child.summary_len > 0
                && child.summary_start + child.summary_len <= probe_after_outer
                && probe_after_outer < child.content_end
        })
    {
        let summary_len = child.summary_len.min(remaining.saturating_sub(2).max(1));
        if summary_len > 0 {
            headers.push(StickyHeader {
                kind: child.kind,
                summary_start: child.summary_start,
                summary_len,
            });
            reserved += 1 + summary_len;
        }
    }
    let content_h = transcript_h.saturating_sub(reserved).max(1);
    let view_start = view_end.saturating_sub(content_h);
    (view_start, view_end, headers)
}

pub(crate) fn ensure_blank(out: &mut Vec<RenderedLine>) {
    if !out.is_empty() && !out.last().is_some_and(RenderedLine::is_blank) {
        out.push(RenderedLine::plain("", ""));
    }
}

pub(crate) fn compaction_failure_text(status: &CompactionStatus) -> Option<(String, bool)> {
    match status.status.as_str() {
        "cancelled" => Some(("Compaction cancelled".into(), true)),
        "error" => {
            let message = status
                .error_message
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .unwrap_or("Compaction failed");
            let message = if message.starts_with("Compaction failed") {
                message.to_string()
            } else {
                format!("Compaction failed: {message}")
            };
            Some((message, false))
        }
        _ => None,
    }
}

pub(crate) fn compaction_status_line(status: &CompactionStatus) -> Option<RenderedLine> {
    match status.status.as_str() {
        "running" => Some(
            RenderedLine::plain("Compacting ...", COMPACTION_STATUS_STYLE).with_dynamic_spinner(),
        ),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn build_transcript(
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    active_streaming: bool,
) -> BuiltTranscript {
    build_transcript_with_tool_overrides(
        entries,
        width,
        global_expanded,
        overrides,
        &HashMap::new(),
        &HashMap::new(),
        active_streaming,
    )
}

#[cfg(test)]
pub(crate) fn build_transcript_with_tool_overrides(
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    active_streaming: bool,
) -> BuiltTranscript {
    build_transcript_with_all_overrides(
        entries,
        width,
        global_expanded,
        overrides,
        tool_overrides,
        thinking_overrides,
        &HashMap::new(),
        active_streaming,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_transcript_with_all_overrides(
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    prompt_overrides: &HashMap<usize, bool>,
    active_streaming: bool,
) -> BuiltTranscript {
    let mut out = BuiltTranscript {
        lines: Vec::new(),
        fold_lines: HashMap::new(),
        tool_fold_lines: HashMap::new(),
        thinking_fold_lines: HashMap::new(),
        prompt_fold_lines: HashMap::new(),
        fold_blocks: Vec::new(),
        child_folds: Vec::new(),
        activity_status: None,
    };
    let mut pending = Phase::default();
    let mut block_counter = 0usize;
    let mut next_thinking_key = 0usize;
    let mut i = 0usize;
    while i < entries.len() {
        match &entries[i] {
            Entry::User { text, image_count } => {
                flush_phase(
                    std::mem::take(&mut pending),
                    entries,
                    width,
                    global_expanded,
                    overrides,
                    tool_overrides,
                    thinking_overrides,
                    &mut block_counter,
                    &mut out,
                );
                let expanded = prompt_overrides.get(&i).copied().unwrap_or(false);
                let (line_indices, foldable) = render_user_prompt(
                    text,
                    *image_count,
                    width,
                    expanded,
                    Some(i),
                    &mut out.lines,
                );
                if foldable {
                    for line_idx in line_indices {
                        out.prompt_fold_lines.insert(line_idx, i);
                    }
                }
                i += 1;
            }
            Entry::Info { .. }
            | Entry::CompactionSummary { .. }
            | Entry::CompactionFailure { .. } => {
                flush_phase(
                    std::mem::take(&mut pending),
                    entries,
                    width,
                    global_expanded,
                    overrides,
                    tool_overrides,
                    thinking_overrides,
                    &mut block_counter,
                    &mut out,
                );
                render_entry(&entries[i], width, false, &mut out.lines);
                i += 1;
            }
            Entry::Assistant { .. } => {
                pending.add_assistant_with_keys(&entries[i], i, &mut next_thinking_key);
                let mut j = i + 1;
                while j < entries.len()
                    && matches!(entries[j], Entry::Tool { .. } | Entry::ToolResult { .. })
                {
                    pending.tool_entry_indices.push(j);
                    pending.items.push(PhaseItem::ToolEntry(j));
                    j += 1;
                }
                if !pending.texts.is_empty() || pending.error_message.is_some() {
                    flush_phase(
                        std::mem::take(&mut pending),
                        entries,
                        width,
                        global_expanded,
                        overrides,
                        tool_overrides,
                        thinking_overrides,
                        &mut block_counter,
                        &mut out,
                    );
                }
                i = j;
            }
            Entry::Tool { .. } | Entry::ToolResult { .. } => {
                pending.tool_entry_indices.push(i);
                pending.items.push(PhaseItem::ToolEntry(i));
                i += 1;
            }
        }
    }
    flush_phase(
        pending,
        entries,
        width,
        global_expanded,
        overrides,
        tool_overrides,
        thinking_overrides,
        &mut block_counter,
        &mut out,
    );
    // Initial placeholder while a submitted prompt has not produced an assistant entry yet.
    if active_streaming {
        let last_relevant = entries.iter().rev().find(|entry| {
            !matches!(
                entry,
                Entry::Info { .. }
                    | Entry::CompactionSummary { .. }
                    | Entry::CompactionFailure { .. }
            )
        });
        let last_assistant_streaming = entries.iter().rev().find_map(|entry| match entry {
            Entry::Assistant { streaming, .. } => Some(*streaming),
            _ => None,
        });
        let waiting_before_assistant = matches!(last_relevant, None | Some(Entry::User { .. }));
        let tool_finished = matches!(
            last_relevant,
            Some(Entry::Tool { status, .. }) if status != "running"
        ) || matches!(last_relevant, Some(Entry::ToolResult { .. }));
        if !last_assistant_streaming.unwrap_or(false) && (waiting_before_assistant || tool_finished)
        {
            out.activity_status = Some(ActivityKind::WaitingForModel);
        }
    }
    out
}

pub(crate) fn result_content_text(value: &Value) -> String {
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
