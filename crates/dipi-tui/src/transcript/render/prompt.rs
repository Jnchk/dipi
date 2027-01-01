use super::*;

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
