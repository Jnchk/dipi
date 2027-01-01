use super::*;

impl TuiApp {
    pub(crate) fn emit_frame(
        &mut self,
        out: &mut String,
        frame: &[String],
        cursor_row: usize,
        cursor_col: usize,
        cols: usize,
        rows: usize,
    ) {
        let cursor_row_1 = cursor_row.min(rows.saturating_sub(1)) + 1;
        let cursor_col_1 = cursor_col.min(cols.max(1));

        let size = (cols, rows);
        let resized = self.last_size != size || self.prev_frame.len() != rows;
        if resized {
            self.prev_frame = vec![String::new(); rows];
            self.last_size = size;
            self.prev_cursor = None;
        }
        if let Some(escape) = self.pending_clipboard_escape.take() {
            out.push_str(&escape);
        }
        let mut updates = String::new();
        if resized {
            // One clear on startup or terminal resize only.
            updates.push_str("\x1b[2J");
        }
        updates.push_str(&frame_row_updates(&mut self.prev_frame, frame));
        let cursor_pos = (cursor_row_1, cursor_col_1);
        let cursor_moved = self.prev_cursor != Some(cursor_pos);
        let cursor_cmd = format!("\x1b[{};{}H\x1b[?25h", cursor_row_1, cursor_col_1);
        if !updates.is_empty() {
            if self.terminal_caps.synchronized_output {
                out.push_str("\x1b[?2026h");
                out.push_str(&updates);
                out.push_str(&cursor_cmd);
                out.push_str("\x1b[?2026l");
            } else {
                out.push_str(&updates);
                out.push_str(&cursor_cmd);
            }
        } else if cursor_moved {
            out.push_str(&cursor_cmd);
        }
        if cursor_moved || !updates.is_empty() {
            self.prev_cursor = Some(cursor_pos);
        }
    }
}
