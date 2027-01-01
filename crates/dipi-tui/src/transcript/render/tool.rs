use super::*;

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
