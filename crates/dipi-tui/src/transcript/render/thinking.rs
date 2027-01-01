use super::*;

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
