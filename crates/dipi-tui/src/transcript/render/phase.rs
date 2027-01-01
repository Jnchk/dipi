use super::*;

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
