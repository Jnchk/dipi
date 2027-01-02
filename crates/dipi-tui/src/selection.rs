use crate::render::{layout_widths_with, transcript_content_width};
use crate::state::TuiLayoutPrefs;
use crate::terminal::terminal_size;
use crate::theme::{RESET, SELECT_STYLE};
use dipi_client::presentation::session_text::char_display_width;
use dipi_client::presentation::session_text::decode_control_chars;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScreenPos {
    pub(crate) row: usize, // 1-based terminal row
    pub(crate) col: usize, // 1-based terminal column
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextSelection {
    pub(crate) anchor: ScreenPos,
    pub(crate) focus: ScreenPos,
    pub(crate) finished: bool,
    pub(crate) min_col: usize,
    pub(crate) max_col: usize,
}

impl TextSelection {
    pub(crate) fn normalized(&self) -> (ScreenPos, ScreenPos) {
        let anchor = (self.anchor.row, self.anchor.col);
        let focus = (self.focus.row, self.focus.col);
        if anchor <= focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }
}

pub(crate) fn strip_ansi_sequences(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                let mut esc = false;
                for n in chars.by_ref() {
                    if n == '\x07' || (esc && n == '\\') {
                        break;
                    }
                    esc = n == '\x1b';
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn extract_selected_text(frame: &[String], selection: &TextSelection) -> String {
    extract_selected_text_with_prefixes(frame, selection, &[])
}

#[cfg(test)]
pub(crate) fn extract_selected_text_with_prefixes(
    frame: &[String],
    selection: &TextSelection,
    copy_prefix_ends: &[usize],
) -> String {
    extract_selected_text_with_metadata(frame, selection, copy_prefix_ends, &[], &[], &[], &[])
}

pub(crate) fn extract_selected_text_with_metadata(
    frame: &[String],
    selection: &TextSelection,
    copy_prefix_ends: &[usize],
    copy_content_ends: &[usize],
    copy_join_previous: &[bool],
    copy_skip: &[bool],
    copy_skip_ranges: &[Option<(usize, usize)>],
) -> String {
    let (start, end) = selection.normalized();
    let mut lines: Vec<(String, bool)> = Vec::new();
    for row in start.row..=end.row {
        let Some(line) = frame.get(row.saturating_sub(1)) else {
            continue;
        };
        let plain = strip_ansi_sequences(line);
        let start_col = if row == start.row {
            start.col
        } else {
            selection.min_col
        };
        let end_col = if row == end.row {
            end.col
        } else {
            selection.max_col
        };
        // Absolute 1-based screen column before which characters are pure UI
        // decoration (indentation/bar/prefix) and should not be copied.
        let row_idx = row.saturating_sub(1);
        if copy_skip.get(row_idx).copied().unwrap_or(false) {
            continue;
        }
        let skip_range = copy_skip_ranges.get(row_idx).and_then(|r| *r);
        let exclude_before = copy_prefix_ends.get(row_idx).copied().unwrap_or(0);
        // For lines with known exact copyable content width (thinking rows),
        // exclude frame padding beyond the content and preserve any real
        // trailing spaces inside the content.
        let content_end = copy_content_ends.get(row_idx).copied().unwrap_or(0);
        let join_previous = copy_join_previous.get(row_idx).copied().unwrap_or(false);
        let mut row_text = String::new();
        let mut col = 1usize;
        for ch in plain.chars() {
            let w = char_display_width(ch).max(1);
            let cell_start = col;
            let cell_end = col.saturating_add(w).saturating_sub(1);
            let within_selection = cell_end >= start_col && cell_start <= end_col;
            let within_content =
                cell_start >= exclude_before && (content_end == 0 || cell_start <= content_end);
            let in_skip_range = skip_range
                .is_some_and(|(start_col, end_col)| cell_end >= start_col && cell_start <= end_col);
            if within_selection && within_content && !in_skip_range {
                row_text.push(ch);
            }
            col = col.saturating_add(w);
        }
        if content_end == 0 {
            row_text = row_text.trim_end().to_string();
        }
        lines.push((row_text, join_previous));
    }
    while lines.last().is_some_and(|(line, _)| line.is_empty()) {
        lines.pop();
    }
    let mut out = String::new();
    for (idx, (line, join_previous)) in lines.into_iter().enumerate() {
        if idx > 0 && !join_previous {
            out.push('\n');
        }
        out.push_str(&line);
    }
    decode_control_chars(&out)
}

pub(crate) fn update_active_sgr(active: &mut String, seq: &str) {
    let params = seq
        .strip_prefix("\x1b[")
        .and_then(|s| s.strip_suffix('m'))
        .unwrap_or("");
    let parts: Vec<&str> = params.split(';').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.contains(&"0") {
        active.clear();
        if !parts.is_empty() && parts.iter().any(|p| *p != "0") {
            active.push_str(seq);
        }
    } else {
        active.push_str(seq);
    }
}

/// Apply an SGR selection highlight to display columns `[start_col, end_col]`
/// (1-based, inclusive) while preserving the line's existing ANSI styling.
/// Overlay styled columns `[start_col, end_col]` (1-based display columns)
/// while keeping ANSI styles before/after intact.
pub(crate) fn overlay_ansi_columns(
    line: &str,
    start_col: usize,
    end_col: usize,
    replacement: &str,
) -> String {
    if start_col == 0 || end_col < start_col {
        return line.to_string();
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut active_style = String::new();
    let mut col = 1usize;
    let mut i = 0usize;
    let mut inserted = false;
    while i < chars.len() {
        if chars[i] == '' && i + 1 < chars.len() && (chars[i + 1] == '[' || chars[i + 1] == ']') {
            let mut seq = String::new();
            seq.push(chars[i]);
            seq.push(chars[i + 1]);
            let csi = chars[i + 1] == '[';
            i += 2;
            let mut prev_esc = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                seq.push(c);
                if csi {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                } else if c == '\x07' || (prev_esc && c == '\\') {
                    break;
                }
                prev_esc = c == '';
            }
            if csi && seq.ends_with('m') {
                update_active_sgr(&mut active_style, &seq);
            }
            if !inserted && col > end_col {
                out.push_str(RESET);
                out.push_str(replacement);
                out.push_str(&active_style);
                inserted = true;
            }
            if inserted || col < start_col {
                out.push_str(&seq);
            }
            continue;
        }
        let c = chars[i];
        i += 1;
        let w = char_display_width(c).max(1);
        let cell_start = col;
        let cell_end = col.saturating_add(w).saturating_sub(1);
        if cell_end < start_col {
            out.push(c);
        } else if cell_start > end_col {
            if !inserted {
                out.push_str(RESET);
                out.push_str(replacement);
                out.push_str(&active_style);
                inserted = true;
            }
            out.push(c);
        } else {
            // The character overlaps the overlay columns. Wide characters cannot
            // be split across the overlay boundary, so blank any cells that fall
            // outside the overlay and let the replacement cover the rest.
            if cell_start < start_col {
                for _ in cell_start..start_col {
                    out.push(' ');
                }
            }
            if !inserted {
                out.push_str(RESET);
                out.push_str(replacement);
                out.push_str(&active_style);
                inserted = true;
            }
            if cell_end > end_col {
                for _ in (end_col + 1)..=cell_end {
                    out.push(' ');
                }
            }
        }
        col += w;
    }
    if !inserted {
        out.push_str(replacement);
        out.push_str(RESET);
    }
    out
}

pub(crate) fn highlight_ansi_range(line: &str, start_col: usize, end_col: usize) -> String {
    if start_col == 0 || end_col < start_col {
        return line.to_string();
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut active_style = String::new();
    let mut selection_active = false;
    let mut col = 1usize;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == '[' {
            let start = i;
            i += 2;
            let mut seq = String::from("\x1b[");
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                seq.push(c);
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            if seq.ends_with('m') {
                update_active_sgr(&mut active_style, &seq);
            }
            out.push_str(&seq);
            if selection_active && seq.ends_with('m') {
                out.push_str(SELECT_STYLE);
            }
            let _ = start;
            continue;
        }
        if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == ']' {
            // Pass OSC sequences (e.g. OSC 8 hyperlinks) through unchanged;
            // they occupy no terminal columns.
            let mut seq = String::from("\x1b]");
            i += 2;
            let mut prev_esc = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                seq.push(c);
                if c == '\x07' || (prev_esc && c == '\\') {
                    break;
                }
                prev_esc = c == '\x1b';
            }
            out.push_str(&seq);
            continue;
        }
        let c = chars[i];
        i += 1;
        let w = char_display_width(c).max(1);
        let cell_start = col;
        let cell_end = col.saturating_add(w).saturating_sub(1);
        let selected = cell_end >= start_col && cell_start <= end_col;
        if selected {
            if !selection_active {
                out.push_str(RESET);
                out.push_str(SELECT_STYLE);
                selection_active = true;
            }
            out.push(c);
        } else {
            if selection_active {
                out.push_str(RESET);
                out.push_str(&active_style);
                selection_active = false;
            }
            out.push(c);
        }
        col = col.saturating_add(w);
    }
    if selection_active {
        out.push_str(RESET);
    }
    out
}

pub(crate) fn selection_pane_bounds_with(
    x: usize,
    cols: usize,
    prefs: &TuiLayoutPrefs,
) -> (usize, usize) {
    let cols = cols.max(20);
    let (sidebar_w, main_w) = layout_widths_with(cols, prefs);
    let main_text_w = transcript_content_width(main_w);
    if sidebar_w == 0 {
        (1, main_text_w.min(cols))
    } else if x <= sidebar_w {
        (1, sidebar_w)
    } else {
        let start = sidebar_w + 2;
        let end = (sidebar_w + 1 + main_text_w).min(cols).max(start);
        (start, end)
    }
}

#[cfg(test)]
pub(crate) fn selection_pane_bounds(x: usize, cols: usize) -> (usize, usize) {
    selection_pane_bounds_with(x, cols, &TuiLayoutPrefs::default())
}

pub(crate) fn clamp_screen_pos(x: usize, y: usize) -> ScreenPos {
    let (cols, rows) = terminal_size();
    ScreenPos {
        row: y.clamp(1, rows.max(1)),
        col: x.clamp(1, cols.max(20)),
    }
}

/// Clip a string to at most `width` terminal cells without adding an ellipsis.
#[cfg(test)]
pub(crate) fn clip_display(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for c in text.chars() {
        let w = char_display_width(c);
        if used + w > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out
}
