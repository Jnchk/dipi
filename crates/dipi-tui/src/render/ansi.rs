use crate::selection::strip_ansi_sequences;
use crate::theme::{RESET, REVERSE};
use dipi_client::presentation::session_text::char_display_width;
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::sanitize_control_chars;
use dipi_client::presentation::session_text::truncate_chars;

pub(crate) fn pad_display(text: &str, width: usize) -> String {
    let mut out = truncate_chars(text, width);
    let used = display_width(&out);
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

pub(crate) fn fixed_style(style: &str, text: &str, width: usize) -> String {
    format!("{style}{}{RESET}", pad_display(text, width))
}

/// Produce row-level terminal updates for the changed rows of a frame.
/// Only moves the cursor to changed rows; never clears the whole screen.
pub(crate) fn frame_row_updates(prev_frame: &mut [String], frame: &[String]) -> String {
    let mut updates = String::new();
    for (idx, line) in frame.iter().enumerate() {
        if prev_frame.get(idx) != Some(line) {
            updates.push_str(&format!("\x1b[{};1H{}\x1b[0m\x1b[K", idx + 1, line));
            if let Some(slot) = prev_frame.get_mut(idx) {
                *slot = line.clone();
            }
        }
    }
    updates
}

pub(crate) fn truncate_left_with_ellipsis(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let safe = sanitize_control_chars(text).replace('\n', "␊");
    let text = safe.as_str();
    if display_width(text) <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }
    let budget = width - 1;
    let mut used = 0usize;
    let mut tail: Vec<char> = Vec::new();
    for c in text.chars().rev() {
        let w = char_display_width(c);
        if used + w > budget {
            break;
        }
        used += w;
        tail.push(c);
    }
    tail.reverse();
    let mut out = String::from("…");
    out.extend(tail);
    out
}

pub(crate) fn styled_line(style: &str, text: &str, width: usize) -> String {
    format!("{style}{}{RESET}", truncate_chars(text, width))
}

pub(crate) fn pad_ansi_to_width(line: &str, width: usize) -> String {
    let used = display_width(&strip_ansi_sequences(line));
    if used >= width {
        line.to_string()
    } else {
        format!("{line}{}", " ".repeat(width - used))
    }
}

pub(crate) fn render_header_line(header: &str, width: usize) -> String {
    styled_line(REVERSE, header, width)
}
