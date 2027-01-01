use super::*;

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
