use crate::markdown::{
    LineSource, RenderedLine, push_rendered_span, render_markdown_lines,
    render_markdown_lines_with_source,
};
use crate::render::pad_display;
use crate::theme::{
    COMPACTION_SUMMARY_STYLE, CONTENT_COLUMN, DIM, GRAY, GREEN, LIGHT_ORANGE, LIGHT_RED, MAGENTA,
    NESTED_CALL_CONTINUATION, NESTED_CONTENT_INDENT, NESTED_MARKER_INDENT,
    NESTED_OUTPUT_CONTINUATION, NESTED_OUTPUT_MORE_PREFIX, NESTED_OUTPUT_PREFIX,
    NESTED_THINKING_CONTINUATION, NESTED_THINKING_PREFIX, OUTPUT_CONTINUATION, OUTPUT_MORE_PREFIX,
    OUTPUT_PREFIX, PROMPT_STYLE, RED, SUMMARY_STYLE, YELLOW, content_marker, indented_marker,
};
use crate::transcript::{
    BuiltTranscript, ChildFoldInfo, Entry, FoldBlockInfo, Phase, PhaseItem, StickyKind,
    ensure_blank, phase_activity_status,
};
use dipi_ai::types::ContentBlock;
use dipi_ai::types::StopReason;
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::format_tokens;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::presentation::session_text::wrap_text;
use dipi_client::presentation::tool_summary::compact_args;
use dipi_client::presentation::tool_summary::file_edit_active_status;
use dipi_client::presentation::tool_summary::file_edit_status_text;
use dipi_client::presentation::tool_summary::file_edit_summary;
use dipi_client::presentation::tool_summary::format_duration_ms;
use dipi_client::presentation::tool_summary::is_command_or_mcp_name;
use dipi_client::presentation::tool_summary::is_file_tool;
use dipi_client::presentation::tool_summary::normalized_tool_status;
use dipi_client::presentation::tool_summary::tool_category_icon;
use dipi_client::presentation::tool_summary::tool_fold_key;
use dipi_client::presentation::tool_summary::tool_result_status;
use serde_json::Value;
use std::collections::BTreeSet;
use std::collections::HashMap;

pub(crate) fn render_phase_texts(phase: &Phase, width: usize, out: &mut Vec<RenderedLine>) {
    let mut first_text = true;
    for (text_index, text) in phase.texts.iter().enumerate() {
        let prefix = if first_text { "● " } else { "  " };
        first_text = false;
        let origin = phase.text_origins.get(text_index).copied();
        let mut lines = render_markdown_lines_with_source(
            text,
            width.saturating_sub(display_width(prefix)),
            GREEN,
            origin,
        );
        if lines.is_empty() {
            lines.push(RenderedLine::plain("", ""));
        }
        for (i, mut line) in lines.into_iter().enumerate() {
            let p = if i == 0 { prefix } else { "  " };
            let prefix_width = display_width(p);
            if line.copy_prefix_width > 0 {
                line.copy_prefix_width += prefix_width;
            }
            line.prepend(p, GREEN);
            out.push(line);
        }
        if !first_text {
            ensure_blank(out);
        }
    }
    if let Some(err) = &phase.error_message {
        if !err.is_empty() {
            ensure_blank(out);
            let err_color = if phase.stop_reason == Some(StopReason::Aborted) {
                LIGHT_ORANGE
            } else {
                RED
            };
            for line in wrap_text(err, width.saturating_sub(CONTENT_COLUMN)) {
                out.push(RenderedLine::plain(
                    format!("{}{line}", content_marker("✗")),
                    err_color,
                ));
            }
        }
    } else if phase.stop_reason == Some(StopReason::Length) {
        ensure_blank(out);
        out.push(RenderedLine::plain(
            "    (response truncated at output token limit)",
            YELLOW,
        ));
    }
}

pub(crate) fn tool_status_icon_color(status: &str, name: &str) -> (&'static str, &'static str) {
    match status {
        "done" => ("✓", GREEN),
        "error" => ("✗", LIGHT_RED),
        "cancelled" => ("⊘", LIGHT_ORANGE),
        _ => (tool_category_icon(name), YELLOW),
    }
}

#[cfg(test)]
pub(crate) fn has_unfinished_tool_call(
    blocks: &[ContentBlock],
    completed: &BTreeSet<String>,
) -> bool {
    blocks.iter().any(|block| match block {
        ContentBlock::ToolCall { id, .. } => !completed.contains(id),
        _ => false,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn push_child_fold_summary(
    out: &mut Vec<RenderedLine>,
    fold_lines: &mut HashMap<usize, usize>,
    key: usize,
    expanded: bool,
    icon: &str,
    icon_style: &str,
    body: &str,
    body_style: &str,
    width: usize,
) -> usize {
    let arrow = if expanded { "▾" } else { "▸" };
    let prefix = format!("{NESTED_MARKER_INDENT}{arrow} {icon} ");
    let body = truncate_chars(body, width.saturating_sub(display_width(&prefix)));
    let idx = out.len();
    let mut segments = Vec::new();
    push_rendered_span(
        &mut segments,
        &format!("{NESTED_MARKER_INDENT}{arrow} "),
        SUMMARY_STYLE,
    );
    push_rendered_span(&mut segments, icon, icon_style);
    if !body.is_empty() {
        push_rendered_span(&mut segments, &format!(" {body}"), body_style);
    }
    out.push(RenderedLine {
        segments,
        links: Vec::new(),
        copy_prefix_width: 0,
        copy_join_previous: false,
        copy_skip: false,
        source: None,
        activity_indicator: false,
        dynamic_spinner: false,
    });
    fold_lines.insert(idx, key);
    idx
}

pub(crate) fn render_tool_output_lines(
    out: &mut Vec<RenderedLine>,
    output: &str,
    width: usize,
    color: &str,
    max_lines: usize,
) {
    if output.trim().is_empty() {
        return;
    }
    let lines: Vec<&str> = output.lines().collect();
    for line in lines.iter().take(max_lines) {
        for part in wrap_text(
            line,
            width.saturating_sub(display_width(NESTED_OUTPUT_PREFIX)),
        ) {
            out.push(
                RenderedLine::plain(format!("{NESTED_OUTPUT_PREFIX}{part}"), color)
                    .with_copy_prefix(display_width(NESTED_OUTPUT_PREFIX)),
            );
        }
    }
    if lines.len() > max_lines {
        let more = format!("… {} more lines", lines.len() - max_lines);
        push_wrapped_prefixed(
            out,
            &more,
            NESTED_OUTPUT_MORE_PREFIX,
            NESTED_OUTPUT_CONTINUATION,
            width,
            DIM,
        );
    }
}

pub(crate) fn render_thinking_lines(
    out: &mut Vec<RenderedLine>,
    output: &str,
    width: usize,
    color: &str,
) {
    if output.trim().is_empty() {
        return;
    }
    let mut first_line = true;
    for line in output.lines() {
        for (part_idx, part) in wrap_text(
            line,
            width.saturating_sub(display_width(NESTED_THINKING_PREFIX)),
        )
        .into_iter()
        .enumerate()
        {
            let prefix = if first_line {
                NESTED_THINKING_PREFIX
            } else {
                NESTED_THINKING_CONTINUATION
            };
            first_line = false;
            let mut rendered = RenderedLine::plain(format!("{prefix}{part}"), color)
                .with_copy_prefix(display_width(NESTED_THINKING_PREFIX));
            if part_idx > 0 {
                rendered = rendered.with_copy_join_previous();
            }
            out.push(rendered);
        }
    }
}

pub(crate) fn render_synthetic_tool_call(
    name: &str,
    args: &Value,
    width: usize,
    out: &mut Vec<RenderedLine>,
) {
    let call_text = format!("{name}({}) [called]", args.to_string().replace('\n', " "));
    push_wrapped_prefixed(
        out,
        &call_text,
        &format!("{NESTED_CONTENT_INDENT}⚙ "),
        NESTED_CALL_CONTINUATION,
        width,
        YELLOW,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_phase_details(
    phase: &Phase,
    entries: &[Entry],
    width: usize,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    tool_fold_lines: &mut HashMap<usize, usize>,
    thinking_fold_lines: &mut HashMap<usize, usize>,
    child_folds: &mut Vec<ChildFoldInfo>,
    out: &mut Vec<RenderedLine>,
) {
    let live_tool_ids: BTreeSet<String> = phase
        .tool_entry_indices
        .iter()
        .filter_map(|idx| match entries.get(*idx) {
            Some(Entry::Tool { id, .. }) => Some(id.clone()),
            _ => None,
        })
        .collect();
    let paired_result_ids: BTreeSet<String> = phase
        .tool_entry_indices
        .iter()
        .filter_map(|idx| match entries.get(*idx) {
            Some(Entry::ToolResult { tool_call_id, .. }) if !tool_call_id.is_empty() => {
                Some(tool_call_id.clone())
            }
            _ => None,
        })
        .collect();
    for item in &phase.items {
        match item {
            PhaseItem::Thinking {
                text,
                streaming,
                cancelled,
                key,
            } => {
                ensure_blank(out);
                let expanded = thinking_overrides.get(key).copied().unwrap_or(false);
                let (label, summary_style, body_style) = if *cancelled {
                    ("Thinking [cancelled]", LIGHT_ORANGE, LIGHT_ORANGE)
                } else {
                    (
                        if *streaming {
                            "Thinking …"
                        } else {
                            "Thinking"
                        },
                        SUMMARY_STYLE,
                        MAGENTA,
                    )
                };
                let summary_start = push_child_fold_summary(
                    out,
                    thinking_fold_lines,
                    *key,
                    expanded,
                    "◌",
                    if *cancelled {
                        LIGHT_ORANGE
                    } else {
                        SUMMARY_STYLE
                    },
                    label,
                    summary_style,
                    width,
                );
                if expanded {
                    render_thinking_lines(out, text, width, body_style);
                }
                child_folds.push(ChildFoldInfo {
                    kind: StickyKind::Thinking(*key),
                    summary_start,
                    summary_len: 1,
                    content_end: out.len(),
                    expanded,
                });
                ensure_blank(out);
            }
            PhaseItem::ToolCall { id, name, args } => {
                if live_tool_ids.contains(id) || paired_result_ids.contains(id) {
                    continue;
                }
                ensure_blank(out);
                if is_command_or_mcp_name(name) {
                    let key = tool_fold_key(id, name);
                    let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                    let icon = tool_category_icon(name);
                    let args_preview = compact_args(args, 72);
                    let summary = if expanded {
                        format!("{name} [generating]")
                    } else {
                        format!("{name}({args_preview}) [generating]")
                    };
                    let summary_start = push_child_fold_summary(
                        out,
                        tool_fold_lines,
                        key,
                        expanded,
                        icon,
                        YELLOW,
                        &summary,
                        SUMMARY_STYLE,
                        width,
                    );
                    if expanded {
                        let call_text = format!("{name}({})", args.to_string().replace('\n', " "));
                        let call_start = out.len();
                        push_wrapped_prefixed(
                            out,
                            &call_text,
                            &format!("{NESTED_CONTENT_INDENT}{icon} "),
                            NESTED_CALL_CONTINUATION,
                            width,
                            YELLOW,
                        );
                        for line_idx in call_start..out.len() {
                            tool_fold_lines.insert(line_idx, key);
                        }
                    }
                    child_folds.push(ChildFoldInfo {
                        kind: StickyKind::Tool(key),
                        summary_start,
                        summary_len: 1,
                        content_end: out.len(),
                        expanded,
                    });
                } else if is_file_tool(name) {
                    let key = tool_fold_key(id, name);
                    let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                    let (icon, color) = tool_status_icon_color("running", name);
                    let summary = file_edit_summary(name, args, file_edit_active_status(name));
                    let summary_start = push_child_fold_summary(
                        out,
                        tool_fold_lines,
                        key,
                        expanded,
                        icon,
                        color,
                        &summary,
                        SUMMARY_STYLE,
                        width,
                    );
                    if expanded {
                        render_synthetic_tool_call(name, args, width, out);
                    }
                    child_folds.push(ChildFoldInfo {
                        kind: StickyKind::Tool(key),
                        summary_start,
                        summary_len: 1,
                        content_end: out.len(),
                        expanded,
                    });
                } else {
                    render_synthetic_tool_call(name, args, width, out);
                }
                ensure_blank(out);
            }
            PhaseItem::ToolEntry(idx) => {
                let Some(entry) = entries.get(*idx) else {
                    continue;
                };
                ensure_blank(out);
                match entry {
                    Entry::Tool {
                        id,
                        name,
                        args,
                        status,
                        output,
                        duration_ms,
                        ..
                    } if is_command_or_mcp_name(name) => {
                        let key = tool_fold_key(id, name);
                        let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                        let display_status = normalized_tool_status(status, output);
                        let (icon, color) = tool_status_icon_color(display_status, name);
                        let dur = duration_ms
                            .map(|d| format!(" ({})", format_duration_ms(d)))
                            .unwrap_or_default();
                        let out_lines = output.lines().count();
                        let out_note = if output.trim().is_empty() {
                            String::new()
                        } else {
                            format!(
                                " · {out_lines} line{} output",
                                if out_lines == 1 { "" } else { "s" }
                            )
                        };
                        let summary = if expanded {
                            format!("{name} [{display_status}{dur}]")
                        } else {
                            format!(
                                "{name}({}) [{display_status}{dur}]{out_note}",
                                compact_args(args, 72)
                            )
                        };
                        let summary_start = push_child_fold_summary(
                            out,
                            tool_fold_lines,
                            key,
                            expanded,
                            icon,
                            color,
                            &summary,
                            SUMMARY_STYLE,
                            width,
                        );
                        if expanded {
                            let call_text =
                                format!("{name}({})", args.to_string().replace('\n', " "));
                            let call_icon = tool_category_icon(name);
                            let call_start = out.len();
                            push_wrapped_prefixed(
                                out,
                                &call_text,
                                &format!("{NESTED_CONTENT_INDENT}{call_icon} "),
                                NESTED_CALL_CONTINUATION,
                                width,
                                color,
                            );
                            for line_idx in call_start..out.len() {
                                tool_fold_lines.insert(line_idx, key);
                            }
                            let (title_color, output_color) = match display_status {
                                "done" => (GRAY, GRAY),
                                "error" => (LIGHT_RED, LIGHT_RED),
                                "cancelled" => (LIGHT_ORANGE, LIGHT_ORANGE),
                                _ => (GRAY, GRAY),
                            };
                            let title_start = out.len();
                            push_wrapped_prefixed(
                                out,
                                &format!("{name} result:"),
                                &format!("{NESTED_CONTENT_INDENT}↳ "),
                                NESTED_CALL_CONTINUATION,
                                width,
                                title_color,
                            );
                            for line_idx in title_start..out.len() {
                                tool_fold_lines.insert(line_idx, key);
                            }
                            render_tool_output_lines(out, output, width, output_color, 200);
                        }
                        child_folds.push(ChildFoldInfo {
                            kind: StickyKind::Tool(key),
                            summary_start,
                            summary_len: 1,
                            content_end: out.len(),
                            expanded,
                        });
                    }
                    Entry::Tool {
                        id,
                        name,
                        args,
                        status,
                        output,
                        duration_ms,
                        ..
                    } if is_file_tool(name) => {
                        let key = tool_fold_key(id, name);
                        let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                        let display_status = normalized_tool_status(status, output);
                        let (icon, color) = tool_status_icon_color(display_status, name);
                        let status_text = file_edit_status_text(name, display_status, *duration_ms);
                        let summary = file_edit_summary(name, args, &status_text);
                        let summary_start = push_child_fold_summary(
                            out,
                            tool_fold_lines,
                            key,
                            expanded,
                            icon,
                            color,
                            &summary,
                            SUMMARY_STYLE,
                            width,
                        );
                        if expanded {
                            render_entry(entry, width, true, out);
                        }
                        child_folds.push(ChildFoldInfo {
                            kind: StickyKind::Tool(key),
                            summary_start,
                            summary_len: 1,
                            content_end: out.len(),
                            expanded,
                        });
                    }
                    Entry::ToolResult {
                        tool_call_id,
                        name,
                        content,
                        is_error,
                        ..
                    } => {
                        let paired = if !tool_call_id.is_empty() {
                            phase.tool_calls.iter().find(|(id, ..)| id == tool_call_id)
                        } else {
                            None
                        };
                        let display_name = paired
                            .map(|(_, call_name, _)| call_name.as_str())
                            .unwrap_or(name.as_str());
                        if is_file_tool(display_name) {
                            let key = tool_fold_key(tool_call_id, display_name);
                            let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                            let display_status = tool_result_status(*is_error, content);
                            let (icon, color) =
                                tool_status_icon_color(display_status, display_name);
                            let status_text =
                                file_edit_status_text(display_name, display_status, None);
                            let summary = match paired {
                                Some((_, _, args)) => {
                                    file_edit_summary(display_name, args, &status_text)
                                }
                                None => file_edit_summary(display_name, &Value::Null, &status_text),
                            };
                            let summary_start = push_child_fold_summary(
                                out,
                                tool_fold_lines,
                                key,
                                expanded,
                                icon,
                                color,
                                &summary,
                                SUMMARY_STYLE,
                                width,
                            );
                            if expanded {
                                if let Some((_, call_name, call_args)) = paired {
                                    render_synthetic_tool_call(call_name, call_args, width, out);
                                }
                                render_entry(entry, width, true, out);
                            }
                            child_folds.push(ChildFoldInfo {
                                kind: StickyKind::Tool(key),
                                summary_start,
                                summary_len: 1,
                                content_end: out.len(),
                                expanded,
                            });
                        } else if is_command_or_mcp_name(display_name) {
                            let key = tool_fold_key(tool_call_id, display_name);
                            let expanded = tool_overrides.get(&key).copied().unwrap_or(false);
                            let display_status = tool_result_status(*is_error, content);
                            let (icon, color) =
                                tool_status_icon_color(display_status, display_name);
                            let args_part = paired
                                .map(|(_, _, args)| format!("({})", compact_args(args, 72)))
                                .unwrap_or_default();
                            let out_lines = content.lines().count();
                            let status_note = match display_status {
                                "error" => " [error]",
                                "cancelled" => " [cancelled]",
                                _ => "",
                            };
                            let out_note = if content.trim().is_empty() {
                                String::new()
                            } else {
                                format!(
                                    " · {out_lines} line{} output",
                                    if out_lines == 1 { "" } else { "s" }
                                )
                            };
                            let summary = if expanded {
                                format!("{display_name} [{display_status}]")
                            } else {
                                format!("{display_name}{args_part} result{status_note}{out_note}")
                            };
                            let summary_start = push_child_fold_summary(
                                out,
                                tool_fold_lines,
                                key,
                                expanded,
                                icon,
                                color,
                                &summary,
                                SUMMARY_STYLE,
                                width,
                            );
                            if expanded {
                                if let Some((_, call_name, call_args)) = paired {
                                    let call_text = format!(
                                        "{call_name}({}) [called]",
                                        call_args.to_string().replace('\n', " ")
                                    );
                                    let call_icon = tool_category_icon(call_name);
                                    let call_color = match display_status {
                                        "done" => GREEN,
                                        "error" => LIGHT_RED,
                                        "cancelled" => LIGHT_ORANGE,
                                        _ => YELLOW,
                                    };
                                    let call_start = out.len();
                                    push_wrapped_prefixed(
                                        out,
                                        &call_text,
                                        &format!("{NESTED_CONTENT_INDENT}{call_icon} "),
                                        NESTED_CALL_CONTINUATION,
                                        width,
                                        call_color,
                                    );
                                    for line_idx in call_start..out.len() {
                                        tool_fold_lines.insert(line_idx, key);
                                    }
                                }
                                let (title_color, output_color) = match display_status {
                                    "done" => (GRAY, GRAY),
                                    "error" => (LIGHT_RED, LIGHT_RED),
                                    "cancelled" => (LIGHT_ORANGE, LIGHT_ORANGE),
                                    _ => (GRAY, GRAY),
                                };
                                let title_start = out.len();
                                push_wrapped_prefixed(
                                    out,
                                    &format!("{name} result:"),
                                    &format!("{NESTED_CONTENT_INDENT}↳ "),
                                    NESTED_CALL_CONTINUATION,
                                    width,
                                    title_color,
                                );
                                for line_idx in title_start..out.len() {
                                    tool_fold_lines.insert(line_idx, key);
                                }
                                render_tool_output_lines(out, content, width, output_color, 200);
                            }
                            child_folds.push(ChildFoldInfo {
                                kind: StickyKind::Tool(key),
                                summary_start,
                                summary_len: 1,
                                content_end: out.len(),
                                expanded,
                            });
                        } else {
                            if let Some((_, call_name, call_args)) = paired {
                                render_synthetic_tool_call(call_name, call_args, width, out);
                            }
                            render_entry(entry, width, true, out);
                        }
                    }
                    _ => render_entry(entry, width, true, out),
                }
                ensure_blank(out);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn flush_phase(
    mut phase: Phase,
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    tool_overrides: &HashMap<usize, bool>,
    thinking_overrides: &HashMap<usize, bool>,
    block_counter: &mut usize,
    out: &mut BuiltTranscript,
) {
    phase.apply_modified_files(entries);
    let activity_status = if phase
        .error_message
        .as_deref()
        .is_some_and(|e| !e.is_empty())
    {
        None
    } else {
        phase_activity_status(&phase, entries)
    };
    let has_process = phase.has_process();
    let emit_fold = phase.stats.has_assistant && has_process;
    let tool_running = phase.tool_entry_indices.iter().any(
        |idx| matches!(entries.get(*idx), Some(Entry::Tool { status, .. }) if status == "running"),
    );
    if !emit_fold
        && phase.texts.is_empty()
        && phase.error_message.is_none()
        && !phase.streaming
        && !tool_running
    {
        return;
    }
    let start_len = out.lines.len();
    let mut active_fold_idx = None;
    if emit_fold {
        let block_id = *block_counter;
        *block_counter += 1;
        let expanded = overrides.get(&block_id).copied().unwrap_or(global_expanded);
        let summary_start = out.lines.len();
        let mut summary_len = 0usize;
        if let Some(text) = phase.stats.summary_text(expanded) {
            for part in wrap_text(&text, width.max(8)) {
                let line_idx = out.lines.len();
                out.fold_lines.insert(line_idx, block_id);
                out.lines.push(RenderedLine::plain(part, SUMMARY_STYLE));
                summary_len += 1;
            }
        }
        if summary_len > 0 {
            out.fold_blocks.push(FoldBlockInfo {
                block_id,
                summary_start,
                summary_len,
                content_end: out.lines.len(),
                expanded,
            });
            active_fold_idx = Some(out.fold_blocks.len() - 1);
        }
        if expanded {
            render_phase_details(
                &phase,
                entries,
                width,
                tool_overrides,
                thinking_overrides,
                &mut out.tool_fold_lines,
                &mut out.thinking_fold_lines,
                &mut out.child_folds,
                &mut out.lines,
            );
        }
        if let Some(idx) = active_fold_idx {
            out.fold_blocks[idx].content_end = out.lines.len();
        }
        ensure_blank(&mut out.lines);
    }
    render_phase_texts(&phase, width, &mut out.lines);
    if out.lines.len() > start_len {
        ensure_blank(&mut out.lines);
    }
    out.activity_status = activity_status;
}

pub(crate) const MAX_COLLAPSED_USER_PROMPT_LINES: usize = 6;

/// Render a transcript user prompt box. Long prompts fold to at most
/// `MAX_COLLAPSED_USER_PROMPT_LINES` visible lines (including the fold hint)
/// unless expanded. Returns the rendered box line indices and whether the
/// prompt is long enough to fold.
pub(crate) fn render_user_prompt(
    text: &str,
    image_count: usize,
    width: usize,
    expanded: bool,
    entry_index: Option<usize>,
    out: &mut Vec<RenderedLine>,
) -> (Vec<usize>, bool) {
    let prefix = ">>> ";
    let content_width = width.saturating_sub(display_width(prefix)).max(1);
    let mut all_lines = wrap_text(text, content_width);
    if image_count > 0 {
        all_lines.push(format!("[{image_count} image attachment(s)]"));
    }
    let total = all_lines.len();
    let foldable = total > MAX_COLLAPSED_USER_PROMPT_LINES;
    let collapsed = foldable && !expanded;
    let content_count = if collapsed {
        MAX_COLLAPSED_USER_PROMPT_LINES - 1
    } else {
        total
    };
    let start = out.len();
    if width > 0 {
        out.push(RenderedLine::plain(" ".repeat(width), PROMPT_STYLE));
    }
    for (i, line) in all_lines.iter().take(content_count).enumerate() {
        let p = if i == 0 { prefix } else { "    " };
        out.push(RenderedLine::plain(
            pad_display(&format!("{p}{line}"), width),
            PROMPT_STYLE,
        ));
    }
    if collapsed {
        let removed = total - content_count;
        let mut hint = format!(
            "    ▸ … {removed} more line{}",
            if removed == 1 { "" } else { "s" }
        );
        if image_count > 0 {
            let image_line_index = total - 1;
            if image_line_index >= content_count {
                hint.push_str(&format!(" · [{image_count} image attachment(s)]"));
                if display_width(&hint) > width {
                    hint = format!("    ▸ … {removed} more · [{image_count} image(s)]");
                }
                if display_width(&hint) > width {
                    hint = format!("    ▸ … {removed} more · [{image_count} img]");
                }
            }
        }
        out.push(RenderedLine::plain(pad_display(&hint, width), PROMPT_STYLE));
    }
    if width > 0 {
        out.push(RenderedLine::plain(" ".repeat(width), PROMPT_STYLE));
    }
    let box_end = out.len();
    if let Some(entry) = entry_index {
        for line in &mut out[start..box_end] {
            line.source = Some(LineSource {
                entry,
                block: u16::MAX,
                line_start: 0,
                line_end: usize::MAX,
            });
        }
    }
    out.push(RenderedLine::plain("", ""));
    ((start..box_end).collect(), foldable)
}

pub(crate) fn push_wrapped_prefixed(
    out: &mut Vec<RenderedLine>,
    text: &str,
    first_prefix: &str,
    continuation_prefix: &str,
    width: usize,
    style: &str,
) {
    let prefix_width = display_width(first_prefix).max(display_width(continuation_prefix));
    for (i, part) in wrap_text(text, width.saturating_sub(prefix_width))
        .into_iter()
        .enumerate()
    {
        let prefix = if i == 0 {
            first_prefix
        } else {
            continuation_prefix
        };
        out.push(RenderedLine::plain(format!("{prefix}{part}"), style));
    }
}

pub(crate) fn render_entry(
    entry: &Entry,
    width: usize,
    show_details: bool,
    out: &mut Vec<RenderedLine>,
) {
    match entry {
        Entry::User { text, image_count } => {
            // Full-width light-orange band with padding rows makes each user
            // prompt read as a distinct block separating turns. Direct callers
            // get the expanded view; transcript building applies prompt folds.
            render_user_prompt(text, *image_count, width, true, None, out);
        }
        Entry::Assistant {
            blocks,
            stop_reason,
            error_message,
            streaming,
            ..
        } => {
            let start_len = out.len();
            let mut first = true;
            for block in blocks {
                match block {
                    ContentBlock::Text { text, .. } => {
                        let prefix = if first { "● " } else { "  " };
                        first = false;
                        let mut lines = render_markdown_lines(
                            text,
                            width.saturating_sub(display_width(prefix)),
                            GREEN,
                        );
                        if lines.is_empty() {
                            lines.push(RenderedLine::plain("", ""));
                        }
                        for (i, mut line) in lines.into_iter().enumerate() {
                            let p = if i == 0 { prefix } else { "  " };
                            let prefix_width = display_width(p);
                            if line.copy_prefix_width > 0 {
                                line.copy_prefix_width += prefix_width;
                            }
                            line.prepend(p, GREEN);
                            out.push(line);
                        }
                    }
                    ContentBlock::Thinking { thinking, .. } => {
                        if !show_details {
                            continue;
                        }
                        let first_prefix = if first {
                            indented_marker("◌")
                        } else {
                            "    ".to_string()
                        };
                        first = false;
                        for (i, line) in wrap_text(thinking, width.saturating_sub(CONTENT_COLUMN))
                            .into_iter()
                            .enumerate()
                        {
                            let prefix = if i == 0 { &first_prefix } else { "    " };
                            out.push(RenderedLine::plain(format!("{prefix}{line}"), MAGENTA));
                        }
                    }
                    ContentBlock::ToolCall {
                        name, arguments, ..
                    } => {
                        let _ = name;
                        let _ = arguments;
                    }
                    ContentBlock::Image { .. } => {
                        out.push(RenderedLine::plain("    [image]", DIM));
                    }
                }
            }
            if let Some(err) = error_message {
                if !err.is_empty() {
                    let err_color = if *stop_reason == StopReason::Aborted {
                        LIGHT_ORANGE
                    } else {
                        RED
                    };
                    for line in wrap_text(err, width.saturating_sub(CONTENT_COLUMN)) {
                        out.push(RenderedLine::plain(
                            format!("{}{line}", content_marker("✗")),
                            err_color,
                        ));
                    }
                }
            } else if *streaming && (show_details || out.len() > start_len) {
                out.push(RenderedLine::plain("    …", DIM));
            } else if *stop_reason == StopReason::Length {
                out.push(RenderedLine::plain(
                    "    (response truncated at output token limit)",
                    YELLOW,
                ));
            }
            if out.len() > start_len {
                out.push(RenderedLine::plain("", ""));
            }
        }
        Entry::Tool {
            name,
            args,
            status,
            output,
            duration_ms,
            ..
        } => {
            if !show_details {
                return;
            }
            let display_status = normalized_tool_status(status, output);
            let icon = match display_status {
                "done" => "✓",
                "error" => "✗",
                "cancelled" => "⊘",
                _ => "⚙",
            };
            let color = match display_status {
                "done" => GREEN,
                "error" => LIGHT_RED,
                "cancelled" => LIGHT_ORANGE,
                _ => YELLOW,
            };
            let call_text = format!(
                "{name}({}) [{display_status}{duration}]",
                args.to_string().replace('\n', " "),
                duration = duration_ms
                    .map(|d| format!(" ({})", format_duration_ms(d)))
                    .unwrap_or_default(),
            );
            push_wrapped_prefixed(
                out,
                &call_text,
                &format!("{NESTED_CONTENT_INDENT}{icon} "),
                NESTED_CALL_CONTINUATION,
                width,
                color,
            );
            if !output.trim().is_empty() {
                let lines: Vec<&str> = output.lines().collect();
                let max_lines = if show_details { 200 } else { 4 };
                for line in lines.iter().take(max_lines) {
                    for part in wrap_text(line, width.saturating_sub(display_width(OUTPUT_PREFIX)))
                    {
                        out.push(
                            RenderedLine::plain(format!("{OUTPUT_PREFIX}{part}"), GRAY)
                                .with_copy_prefix(display_width(OUTPUT_PREFIX)),
                        );
                    }
                }
                if lines.len() > max_lines {
                    let more = format!(
                        "… {} more lines (Ctrl+O to toggle)",
                        lines.len() - max_lines
                    );
                    push_wrapped_prefixed(
                        out,
                        &more,
                        OUTPUT_MORE_PREFIX,
                        OUTPUT_CONTINUATION,
                        width,
                        DIM,
                    );
                }
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::ToolResult {
            name,
            content,
            is_error,
            ..
        } => {
            if !show_details {
                return;
            }
            let display_status = tool_result_status(*is_error, content);
            let color = match display_status {
                "error" => LIGHT_RED,
                "cancelled" => LIGHT_ORANGE,
                _ => GRAY,
            };
            let title = format!("{name} result:");
            push_wrapped_prefixed(
                out,
                &title,
                &format!("{NESTED_CONTENT_INDENT}↳ "),
                NESTED_CALL_CONTINUATION,
                width,
                color,
            );
            let max_lines = if show_details { 200 } else { 4 };
            let lines: Vec<&str> = content.lines().collect();
            for line in lines.iter().take(max_lines) {
                for part in wrap_text(line, width.saturating_sub(display_width(OUTPUT_PREFIX))) {
                    out.push(
                        RenderedLine::plain(format!("{OUTPUT_PREFIX}{part}"), color)
                            .with_copy_prefix(display_width(OUTPUT_PREFIX)),
                    );
                }
            }
            if lines.len() > max_lines {
                let more = format!("… {} more lines", lines.len() - max_lines);
                push_wrapped_prefixed(
                    out,
                    &more,
                    OUTPUT_MORE_PREFIX,
                    OUTPUT_CONTINUATION,
                    width,
                    DIM,
                );
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::Info { text, level } => {
            let color = match *level {
                "error" => RED,
                "success" => GREEN,
                _ => DIM,
            };
            for line in wrap_text(text, width.saturating_sub(CONTENT_COLUMN)) {
                out.push(RenderedLine::plain(
                    format!("{}{line}", content_marker("ℹ")),
                    color,
                ));
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::CompactionSummary {
            summary,
            tokens_before,
            tokens_after,
        } => {
            let header = match tokens_after {
                Some(after) => format!(
                    "Compaction complete: {} → ~{} tokens",
                    format_tokens(*tokens_before),
                    format_tokens(*after)
                ),
                None => format!(
                    "Compaction complete: {} tokens before",
                    format_tokens(*tokens_before)
                ),
            };
            out.push(RenderedLine::plain(
                format!("{}{header}", content_marker("✓")),
                GREEN,
            ));
            if !summary.trim().is_empty() {
                let body_width = width.saturating_sub(CONTENT_COLUMN).max(8);
                let mut body = render_markdown_lines(summary, body_width, COMPACTION_SUMMARY_STYLE);
                for line in &mut body {
                    if !line.is_blank() {
                        line.prepend("  ", COMPACTION_SUMMARY_STYLE);
                    }
                }
                out.append(&mut body);
            }
            out.push(RenderedLine::plain("", ""));
        }
        Entry::CompactionFailure { message, cancelled } => {
            let (icon, color) = if *cancelled {
                ("⊘", LIGHT_ORANGE)
            } else {
                ("✗", LIGHT_RED)
            };
            for (i, line) in wrap_text(message, width.saturating_sub(CONTENT_COLUMN))
                .into_iter()
                .enumerate()
            {
                let prefix = if i == 0 {
                    content_marker(icon)
                } else {
                    " ".repeat(CONTENT_COLUMN)
                };
                out.push(RenderedLine::plain(format!("{prefix}{line}"), color));
            }
            out.push(RenderedLine::plain("", ""));
        }
    }
}
