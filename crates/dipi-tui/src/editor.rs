use crate::selection::TextSelection;
#[cfg(test)]
use crate::selection::clip_display;
use crate::theme::{AUTO_EDITOR_MAX_ROWS, EDITOR_PREFIX_WIDTH, RESET};
use dipi_client::presentation::attachments::PendingImage;
use dipi_client::presentation::attachments::PendingTextFile;
use dipi_client::presentation::session_text::char_display_width;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EditorSnapshot {
    pub(crate) lines: Vec<Vec<char>>,
    pub(crate) row: usize,
    pub(crate) col: usize,
}

pub(crate) struct Editor {
    pub(crate) lines: Vec<Vec<char>>,
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) history: Vec<String>,
    pub(crate) history_pos: Option<usize>,
    pub(crate) history_draft: Option<String>,
    pub(crate) undo_stack: Vec<EditorSnapshot>,
    pub(crate) redo_stack: Vec<EditorSnapshot>,
    pub(crate) selection_anchor: Option<(usize, usize)>,
}

impl Editor {
    pub(crate) fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
            row: 0,
            col: 0,
            history: Vec::new(),
            history_pos: None,
            history_draft: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            selection_anchor: None,
        }
    }
    pub(crate) fn snapshot(&self) -> EditorSnapshot {
        EditorSnapshot {
            lines: self.lines.clone(),
            row: self.row,
            col: self.col,
        }
    }
    pub(crate) fn record_undo(&mut self) {
        let snap = self.snapshot();
        if self.undo_stack.last() != Some(&snap) {
            self.undo_stack.push(snap);
            if self.undo_stack.len() > 200 {
                self.undo_stack.remove(0);
            }
        }
        self.redo_stack.clear();
    }
    pub(crate) fn restore_snapshot(&mut self, snap: EditorSnapshot) {
        self.lines = snap.lines;
        self.row = snap.row.min(self.lines.len().saturating_sub(1));
        self.col = snap
            .col
            .min(self.lines.get(self.row).map(Vec::len).unwrap_or(0));
        self.selection_anchor = None;
        self.history_pos = None;
    }
    pub(crate) fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.restore_snapshot(prev);
        true
    }
    pub(crate) fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.restore_snapshot(next);
        true
    }
    pub(crate) fn text(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }
    pub(crate) fn clear(&mut self) {
        self.lines = vec![Vec::new()];
        self.row = 0;
        self.col = 0;
        self.history_pos = None;
        self.history_draft = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.selection_anchor = None;
    }
    pub(crate) fn replace_content(&mut self, text: &str) {
        self.lines = vec![Vec::new()];
        self.row = 0;
        self.col = 0;
        self.selection_anchor = None;
        self.insert_str_raw(text);
    }
    pub(crate) fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_pos {
            None => {
                self.history_draft = Some(self.text());
                self.history.len() - 1
            }
            Some(0) => self.history.len() - 1,
            Some(pos) => pos - 1,
        };
        self.history_pos = Some(next);
        let text = self.history[next].clone();
        self.replace_content(&text);
    }
    pub(crate) fn history_next(&mut self) {
        if self.history.is_empty() {
            return;
        }
        match self.history_pos {
            None => {}
            Some(pos) if pos + 1 < self.history.len() => {
                self.history_pos = Some(pos + 1);
                let text = self.history[pos + 1].clone();
                self.replace_content(&text);
            }
            Some(_) => {
                let draft = self.history_draft.take().unwrap_or_default();
                self.history_pos = None;
                self.replace_content(&draft);
            }
        }
    }
    pub(crate) fn arrow_up(&mut self) {
        if self.row > 0 {
            self.move_up();
        } else {
            self.history_prev();
        }
    }
    pub(crate) fn arrow_down(&mut self) {
        if self.row + 1 < self.lines.len() {
            self.move_down();
        } else {
            self.history_next();
        }
    }
    pub(crate) fn set_text(&mut self, text: &str) {
        self.clear();
        self.insert_str(text);
    }
    pub(crate) fn selection_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let anchor = self.selection_anchor?;
        let focus = (self.row, self.col);
        if anchor == focus {
            None
        } else if anchor <= focus {
            Some((anchor, focus))
        } else {
            Some((focus, anchor))
        }
    }
    pub(crate) fn selection_text(&self) -> Option<String> {
        let ((sr, sc), (er, ec)) = self.selection_range()?;
        if sr >= self.lines.len() || er >= self.lines.len() {
            return None;
        }
        let mut out = String::new();
        if sr == er {
            let start = sc.min(self.lines[sr].len());
            let end = ec.min(self.lines[sr].len());
            if start < end {
                out.extend(&self.lines[sr][start..end]);
            }
        } else {
            let start = sc.min(self.lines[sr].len());
            out.extend(&self.lines[sr][start..]);
            for line in &self.lines[sr + 1..er] {
                out.push('\n');
                out.extend(line.iter());
            }
            out.push('\n');
            let end = ec.min(self.lines[er].len());
            out.extend(&self.lines[er][..end]);
        }
        if out.is_empty() { None } else { Some(out) }
    }
    pub(crate) fn clear_selection(&mut self) {
        self.selection_anchor = None;
    }
    pub(crate) fn clear_selection_if_collapsed(&mut self) {
        if self.selection_anchor == Some((self.row, self.col)) {
            self.selection_anchor = None;
        }
    }
    pub(crate) fn start_selection(&mut self) {
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some((self.row, self.col));
        }
    }
    pub(crate) fn delete_selection_if_any(&mut self) -> bool {
        let Some(((sr, sc), (er, ec))) = self.selection_range() else {
            self.selection_anchor = None;
            return false;
        };
        self.delete_range_raw(sr, sc, er, ec);
        self.selection_anchor = None;
        true
    }
    pub(crate) fn insert_char_raw(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        if self.row >= self.lines.len() {
            self.row = self.lines.len().saturating_sub(1);
        }
        let col = self.col.min(self.lines[self.row].len());
        self.col = col;
        self.lines[self.row].insert(self.col, c);
        self.col += 1;
    }
    pub(crate) fn newline_raw(&mut self) {
        let rest: Vec<char> = self.lines[self.row].split_off(self.col);
        self.lines.insert(self.row + 1, rest);
        self.row += 1;
        self.col = 0;
    }
    pub(crate) fn insert_str_raw(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        for (i, part) in normalized.split('\n').enumerate() {
            if i > 0 {
                self.newline_raw();
            }
            for c in part.chars() {
                self.insert_char_raw(c);
            }
        }
    }
    pub(crate) fn insert_char(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        self.record_undo();
        self.delete_selection_if_any();
        self.insert_char_raw(c);
    }
    pub(crate) fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.record_undo();
        self.delete_selection_if_any();
        self.insert_str_raw(&normalized);
    }
    pub(crate) fn newline(&mut self) {
        self.record_undo();
        self.delete_selection_if_any();
        self.newline_raw();
    }
    pub(crate) fn backspace(&mut self) {
        if self.selection_range().is_some() {
            self.record_undo();
            self.delete_selection_if_any();
            return;
        }
        if self.col > 0 || self.row > 0 {
            self.record_undo();
            self.selection_anchor = None;
            if self.col > 0 {
                self.col -= 1;
                self.lines[self.row].remove(self.col);
            } else if self.row > 0 {
                let current = self.lines.remove(self.row);
                self.row -= 1;
                self.col = self.lines[self.row].len();
                self.lines[self.row].extend(current);
            }
        }
    }
    pub(crate) fn delete(&mut self) {
        if self.selection_range().is_some() {
            self.record_undo();
            self.delete_selection_if_any();
            return;
        }
        self.selection_anchor = None;
        if self.col < self.lines[self.row].len() || self.row + 1 < self.lines.len() {
            self.record_undo();
            if self.col < self.lines[self.row].len() {
                self.lines[self.row].remove(self.col);
            } else if self.row + 1 < self.lines.len() {
                let next = self.lines.remove(self.row + 1);
                self.lines[self.row].extend(next);
            }
        }
    }
    /// Delete an exclusive editor range `[start, end)` while clamping invalid
    /// positions, then place the cursor at the range start.
    pub(crate) fn delete_range_raw(
        &mut self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) {
        if self.lines.is_empty() || start_line >= self.lines.len() {
            return;
        }
        let start_line = start_line.min(self.lines.len() - 1);
        let start_col = start_col.min(self.lines[start_line].len());
        let end_line = end_line.min(self.lines.len() - 1);
        if end_line < start_line {
            return;
        }
        let end_col = end_col.min(self.lines[end_line].len());
        if end_line == start_line {
            if start_col < end_col {
                self.lines[start_line].drain(start_col..end_col);
            }
            self.row = start_line;
            self.col = start_col;
            return;
        }
        let tail: Vec<char> = self.lines[end_line][end_col..].to_vec();
        self.lines[start_line].truncate(start_col);
        self.lines[start_line].extend(tail);
        self.lines.drain(start_line + 1..=end_line);
        self.row = start_line;
        self.col = start_col;
    }
    pub(crate) fn delete_range(
        &mut self,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) {
        self.record_undo();
        self.selection_anchor = None;
        self.delete_range_raw(start_line, start_col, end_line, end_col);
    }
    pub(crate) fn move_left(&mut self) {
        self.selection_anchor = None;
        self.move_left_raw();
    }
    pub(crate) fn move_left_raw(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.lines[self.row].len();
        }
    }
    pub(crate) fn move_right(&mut self) {
        self.selection_anchor = None;
        self.move_right_raw();
    }
    pub(crate) fn move_right_raw(&mut self) {
        if self.col < self.lines[self.row].len() {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }
    pub(crate) fn move_up(&mut self) {
        self.selection_anchor = None;
        self.move_up_raw();
    }
    pub(crate) fn move_up_raw(&mut self) {
        if self.row > 0 {
            self.row -= 1;
            self.col = self.col.min(self.lines[self.row].len());
        }
    }
    pub(crate) fn move_down(&mut self) {
        self.selection_anchor = None;
        self.move_down_raw();
    }
    pub(crate) fn move_down_raw(&mut self) {
        if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = self.col.min(self.lines[self.row].len());
        }
    }
    pub(crate) fn word_left(&mut self) {
        self.selection_anchor = None;
        if self.col == 0 && self.row > 0 {
            self.row -= 1;
            self.col = self.lines[self.row].len();
            return;
        }
        let line = &self.lines[self.row];
        while self.col > 0 && line[self.col - 1].is_whitespace() {
            self.col -= 1;
        }
        while self.col > 0 && !line[self.col - 1].is_whitespace() {
            self.col -= 1;
        }
    }
    pub(crate) fn word_right(&mut self) {
        self.selection_anchor = None;
        let line_len = self.lines[self.row].len();
        if self.col >= line_len && self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
            return;
        }
        let line = &self.lines[self.row];
        if self.col < line_len && line[self.col].is_whitespace() {
            while self.col < line_len && line[self.col].is_whitespace() {
                self.col += 1;
            }
        } else {
            while self.col < line_len && !line[self.col].is_whitespace() {
                self.col += 1;
            }
            while self.col < line_len && line[self.col].is_whitespace() {
                self.col += 1;
            }
        }
    }
    pub(crate) fn home(&mut self) {
        self.selection_anchor = None;
        self.col = 0;
    }
    pub(crate) fn end(&mut self) {
        self.selection_anchor = None;
        self.col = self.lines[self.row].len();
    }
    pub(crate) fn shift_left(&mut self) {
        self.start_selection();
        self.move_left_raw();
        self.clear_selection_if_collapsed();
    }
    pub(crate) fn shift_right(&mut self) {
        self.start_selection();
        self.move_right_raw();
        self.clear_selection_if_collapsed();
    }
    pub(crate) fn shift_up(&mut self) {
        self.start_selection();
        self.move_up_raw();
        self.clear_selection_if_collapsed();
    }
    pub(crate) fn shift_down(&mut self) {
        self.start_selection();
        self.move_down_raw();
        self.clear_selection_if_collapsed();
    }
    pub(crate) fn shift_home(&mut self) {
        self.start_selection();
        self.col = 0;
        self.clear_selection_if_collapsed();
    }
    pub(crate) fn shift_end(&mut self) {
        self.start_selection();
        self.col = self.lines[self.row].len();
        self.clear_selection_if_collapsed();
    }
    pub(crate) fn take(&mut self) -> String {
        let text = self.text();
        if !text.trim().is_empty() {
            self.history.push(text.clone());
        }
        self.clear();
        text
    }
}

#[derive(Clone)]
pub(crate) struct SessionInputDraft {
    pub(crate) lines: Vec<Vec<char>>,
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) pending_images: Vec<PendingImage>,
    pub(crate) pending_text_files: Vec<PendingTextFile>,
}

pub(crate) fn restore_editor_state(
    editor: &mut Editor,
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
) {
    editor.lines = if lines.is_empty() {
        vec![Vec::new()]
    } else {
        lines
    };
    editor.row = row.min(editor.lines.len().saturating_sub(1));
    editor.col = col.min(editor.lines[editor.row].len());
    editor.history_pos = None;
    editor.history_draft = None;
    editor.selection_anchor = None;
    editor.undo_stack.clear();
    editor.redo_stack.clear();
}

pub(crate) fn editor_content_width(main_w: usize) -> usize {
    main_w.saturating_sub(EDITOR_PREFIX_WIDTH).max(1)
}

/// Character ranges of `@path` file-reference tokens: `@` at line start or
/// preceded by whitespace, extending until the next whitespace (unfinished
/// tokens included; multiple tokens supported; `user@host` is not a token).
pub(crate) fn file_reference_char_ranges(line: &[char]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < line.len() {
        if line[i] == '@' && (i == 0 || line[i - 1].is_whitespace()) {
            let start = i;
            i += 1;
            while i < line.len() && !line[i].is_whitespace() {
                i += 1;
            }
            ranges.push((start, i));
        } else {
            i += 1;
        }
    }
    ranges
}

/// Render an editor visual row with `@path` tokens highlighted. Text/cursor
/// geometry and copied text remain the original plain characters.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_editor_line_ansi(
    prefix: &str,
    logical_line: &[char],
    visual_start: usize,
    visible: &str,
    base_style: &str,
    token_style: &str,
    max_width: usize,
) -> String {
    let ranges = file_reference_char_ranges(logical_line);
    let mut out = String::new();
    let mut used = 0usize;
    let mut prefix_text = String::new();
    for c in prefix.chars() {
        let w = char_display_width(c);
        if used + w > max_width {
            break;
        }
        prefix_text.push(c);
        used += w;
    }
    if !prefix_text.is_empty() {
        out.push_str(base_style);
        out.push_str(&prefix_text);
        out.push_str(RESET);
    }
    let mut run = String::new();
    let mut run_token = false;
    let mut run_active = false;
    for (offset, c) in visible.chars().enumerate() {
        let w = char_display_width(c);
        if used + w > max_width {
            break;
        }
        let idx = visual_start + offset;
        let is_token = ranges
            .iter()
            .any(|(start, end)| idx >= *start && idx < *end);
        if run_active && is_token != run_token {
            out.push_str(if run_token { token_style } else { base_style });
            out.push_str(&run);
            out.push_str(RESET);
            run.clear();
        }
        run_token = is_token;
        run_active = true;
        run.push(c);
        used += w;
    }
    if run_active {
        out.push_str(if run_token { token_style } else { base_style });
        out.push_str(&run);
        out.push_str(RESET);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorVisualLine {
    pub(crate) line_idx: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) is_first: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EditorRowGeometry {
    pub(crate) screen_row: usize, // 1-based terminal row
    pub(crate) line_idx: usize,
    pub(crate) start: usize, // inclusive char offset in the logical line
    pub(crate) end: usize,   // exclusive char offset in the logical line
    pub(crate) content_start_col: usize, // 1-based screen column of the first content cell
    pub(crate) content_width: usize, // display width of the visible slice
}

/// Map a finished screen selection onto an editor range. Wrapped visual rows
/// share one logical line, so a selection spanning them maps to a contiguous
/// character range; selection across logical lines keeps the newline between
/// them. Returns exclusive `(line, col)` boundaries.
pub(crate) fn editor_selection_char_range(
    selection: &TextSelection,
    rows: &[EditorRowGeometry],
    lines: &[Vec<char>],
) -> Option<((usize, usize), (usize, usize))> {
    let (start, end) = selection.normalized();
    let mut first: Option<(usize, usize)> = None;
    let mut last_end: Option<(usize, usize)> = None;
    for geometry in rows {
        if geometry.screen_row < start.row || geometry.screen_row > end.row {
            continue;
        }
        let sel_start = if geometry.screen_row == start.row {
            start.col
        } else {
            selection.min_col
        };
        let sel_end = if geometry.screen_row == end.row {
            end.col
        } else {
            selection.max_col
        };
        if sel_end < sel_start {
            continue;
        }
        let Some(line) = lines.get(geometry.line_idx) else {
            continue;
        };
        let slice_start = geometry.start.min(line.len());
        let slice_end = geometry.end.min(line.len());
        if slice_start >= slice_end {
            continue;
        }
        let slice = &line[slice_start..slice_end];
        let mut cell_start = geometry.content_start_col;
        let mut local_first: Option<usize> = None;
        let mut local_end: Option<usize> = None;
        for (offset, ch) in slice.iter().enumerate() {
            let width = char_display_width(*ch).max(1);
            let cell_end = cell_start + width - 1;
            if cell_end >= sel_start && cell_start <= sel_end {
                if local_first.is_none() {
                    local_first = Some(offset);
                }
                local_end = Some(offset + 1);
            }
            cell_start += width;
        }
        if let (Some(lo), Some(hi)) = (local_first, local_end) {
            if first.is_none() {
                first = Some((geometry.line_idx, slice_start + lo));
            }
            last_end = Some((geometry.line_idx, slice_start + hi));
        }
    }
    let (start_pos, end_pos) = (first?, last_end?);
    if start_pos < end_pos {
        Some((start_pos, end_pos))
    } else {
        None
    }
}

/// Map a terminal click inside the input editor to an editor cursor `(row, col)`.
/// Returns `None` when the click is outside the bordered main-content columns or
/// not on a rendered editor row. Clicking on the left prefix maps to the start of
/// the visual slice; clicking beyond the visible text maps to its end. Double-width
/// characters treat the left cell as before and the right cell as after.
pub(crate) fn editor_cursor_at_screen_pos(
    x: usize,
    y: usize,
    rows: &[EditorRowGeometry],
    lines: &[Vec<char>],
    main_start_col: usize,
    main_end_col: usize,
) -> Option<(usize, usize)> {
    if x < main_start_col || x > main_end_col {
        return None;
    }
    let geometry = rows.iter().find(|geometry| geometry.screen_row == y)?;
    let line = lines.get(geometry.line_idx)?;
    let slice_start = geometry.start.min(line.len());
    let slice_end = geometry.end.min(line.len());
    let slice = &line[slice_start..slice_end];
    if slice.is_empty() {
        return Some((geometry.line_idx, slice_start));
    }
    let mut cell = geometry.content_start_col;
    for (idx, ch) in slice.iter().enumerate() {
        let width = char_display_width(*ch).max(1);
        if x < cell {
            return Some((geometry.line_idx, slice_start + idx));
        }
        if x < cell + width {
            let boundary = if x == cell { idx } else { idx + 1 };
            return Some((geometry.line_idx, slice_start + boundary));
        }
        cell += width;
    }
    Some((geometry.line_idx, slice_end))
}

pub(crate) fn wrap_editor_lines(
    lines: &[Vec<char>],
    content_width: usize,
) -> Vec<EditorVisualLine> {
    let width = content_width.max(1);
    let mut out = Vec::new();
    for (line_idx, line) in lines.iter().enumerate() {
        if line.is_empty() {
            out.push(EditorVisualLine {
                line_idx,
                start: 0,
                end: 0,
                is_first: true,
            });
            continue;
        }
        let mut start = 0usize;
        while start < line.len() {
            let mut used = 0usize;
            let mut end = start;
            while end < line.len() {
                let w = char_display_width(line[end]);
                if end > start && used + w > width {
                    break;
                }
                used += w;
                end += 1;
                if used >= width {
                    break;
                }
            }
            if end == start {
                end = (start + 1).min(line.len());
            }
            out.push(EditorVisualLine {
                line_idx,
                start,
                end,
                is_first: start == 0,
            });
            start = end;
        }
    }
    if out.is_empty() {
        out.push(EditorVisualLine {
            line_idx: 0,
            start: 0,
            end: 0,
            is_first: true,
        });
    }
    out
}

pub(crate) fn editor_visual_text(line: &[char], visual: &EditorVisualLine) -> String {
    line[visual.start.min(line.len())..visual.end.min(line.len())]
        .iter()
        .collect()
}

pub(crate) fn editor_cursor_visual(
    visuals: &[EditorVisualLine],
    lines: &[Vec<char>],
    row: usize,
    col: usize,
) -> (usize, usize) {
    let line = lines.get(row).map(Vec::as_slice).unwrap_or(&[]);
    let col = col.min(line.len());
    let candidates: Vec<usize> = visuals
        .iter()
        .enumerate()
        .filter_map(|(idx, v)| (v.line_idx == row).then_some(idx))
        .collect();
    let mut chosen = candidates.last().copied().unwrap_or(0);
    for (pos, &idx) in candidates.iter().enumerate() {
        let v = &visuals[idx];
        if col < v.end {
            chosen = idx;
            break;
        }
        if col == v.end && (v.end == line.len() || pos + 1 == candidates.len()) {
            chosen = idx;
            break;
        }
    }
    let v = &visuals[chosen];
    let cursor_cells = line[v.start.min(line.len())..col.min(line.len())]
        .iter()
        .map(|c| char_display_width(*c))
        .sum();
    (chosen, cursor_cells)
}

pub(crate) fn editor_visible_rows(
    visual_count: usize,
    override_rows: Option<usize>,
    rows: usize,
) -> usize {
    let max_rows = rows.saturating_sub(4).max(1);
    let desired = override_rows.unwrap_or_else(|| visual_count.clamp(1, AUTO_EDITOR_MAX_ROWS));
    desired.clamp(1, max_rows)
}

/// Return the visible part of an editor line for a terminal of `width` cells,
/// keeping the cursor (when present) in view, and the cursor's cell offset from
/// the start of the visible content. Uses terminal display widths so CJK/wide
/// characters and IME preedit text line up with the hardware cursor.
#[cfg(test)]
pub(crate) fn editor_visible_slice(
    line: &[char],
    cursor_col: Option<usize>,
    width: usize,
) -> (String, usize) {
    let avail = width.saturating_sub(2); // prompt prefix "> " or "  "
    match cursor_col {
        Some(col) => {
            let col = col.min(line.len());
            let max_before = width.saturating_sub(4); // leave cursor cell + one cell for IME preedit
            let mut scroll = 0usize;
            let mut before_width: usize = line[..col].iter().map(|c| char_display_width(*c)).sum();
            while before_width > max_before && scroll < col {
                before_width = before_width.saturating_sub(char_display_width(line[scroll]));
                scroll += 1;
            }
            let visible = clip_display(&line[scroll..].iter().collect::<String>(), avail);
            let cursor_cells = line[scroll..col]
                .iter()
                .map(|c| char_display_width(*c))
                .sum::<usize>()
                .min(width.saturating_sub(3));
            (visible, cursor_cells)
        }
        None => (clip_display(&line.iter().collect::<String>(), avail), 0),
    }
}
