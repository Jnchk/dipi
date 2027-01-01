use super::*;

impl TuiApp {
    pub(crate) fn delete_selected_editor_text(&mut self) -> bool {
        let Some(selection) = self
            .selection
            .as_ref()
            .filter(|selection| selection.finished)
        else {
            return false;
        };
        let Some((start, end)) =
            editor_selection_char_range(selection, &self.editor_row_geometries, &self.editor.lines)
        else {
            return false;
        };
        self.editor.delete_range(start.0, start.1, end.0, end.1);
        self.selection = None;
        true
    }

    pub(crate) fn selection_bounds_for_point(
        &self,
        x: usize,
        y: usize,
        cols: usize,
    ) -> (usize, usize) {
        let (min_col, mut max_col) = selection_pane_bounds_with(x, cols, &self.layout_prefs);
        let (sidebar_w, main_w) = self.layout_widths(cols);
        // The main transcript selection reserves the scrollbar gutter column,
        // but editor rows have no scrollbar and use the full bordered width.
        if x > sidebar_w
            && self
                .editor_row_geometries
                .iter()
                .any(|geometry| geometry.screen_row == y)
        {
            let editor_end = if sidebar_w > 0 {
                sidebar_w.saturating_add(1).saturating_add(main_w)
            } else {
                main_w
            };
            max_col = max_col.max(editor_end.min(cols));
        }
        (min_col.max(1), max_col)
    }

    pub(crate) fn place_editor_cursor_from_click(&mut self, x: usize, y: usize) -> bool {
        if !self.has_session() {
            return false;
        }
        let cols = terminal_size().0.max(20);
        let (sidebar_w, main_w) = self.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let Some((row, col)) = editor_cursor_at_screen_pos(
            x,
            y,
            &self.editor_row_geometries,
            &self.editor.lines,
            main_x + 1,
            main_x + main_w,
        ) else {
            return false;
        };
        self.editor.row = row.min(self.editor.lines.len().saturating_sub(1));
        self.editor.col = col.min(self.editor.lines[self.editor.row].len());
        self.dirty = true;
        true
    }

    pub(crate) fn begin_keyboard_transcript_selection(&mut self) {
        if !self.has_session() {
            self.notify_action("No session transcript to select", "warning");
            return;
        }
        let (cols, _) = terminal_size();
        let cols = cols.max(20);
        let (sidebar_w, _main_w) = self.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let (min_col, max_col) = selection_pane_bounds_with(main_x + 2, cols, &self.layout_prefs);
        let (start_row, end_row) = self.transcript_screen_rows;
        let start_row = start_row.min(end_row.max(start_row));
        let start = ScreenPos {
            row: start_row,
            col: min_col,
        };
        self.selection = Some(TextSelection {
            anchor: start,
            focus: start,
            finished: false,
            min_col,
            max_col,
        });
        self.keyboard_selecting = true;
        self.clear_autocomplete();
        self.notify_action(
            "Keyboard selection: arrows move, Enter copies, Esc cancels",
            "info",
        );
        self.dirty = true;
    }

    pub(crate) fn handle_keyboard_selection_key(&mut self, key: Key) {
        let (_, rows) = terminal_size();
        let rows = rows.max(1);
        let (start_row, end_row) = self.transcript_screen_rows;
        let start_row = start_row.min(end_row).min(rows);
        let end_row = end_row.max(start_row).min(rows);
        let mut finish = false;
        let mut cancel = false;
        match key {
            Key::Up => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = selection.focus.row.saturating_sub(1).max(start_row);
                    selection.finished = false;
                }
            }
            Key::Down => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = (selection.focus.row + 1).min(end_row);
                    selection.finished = false;
                }
            }
            Key::Left => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col =
                        selection.focus.col.saturating_sub(1).max(selection.min_col);
                    selection.finished = false;
                }
            }
            Key::Right => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col = (selection.focus.col + 1).min(selection.max_col);
                    selection.finished = false;
                }
            }
            Key::PageUp => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = selection.focus.row.saturating_sub(10).max(start_row);
                    selection.finished = false;
                }
            }
            Key::PageDown => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.row = (selection.focus.row + 10).min(end_row);
                    selection.finished = false;
                }
            }
            Key::Home | Key::ShiftHome => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col = selection.min_col;
                    selection.finished = false;
                }
            }
            Key::End | Key::ShiftEnd => {
                if let Some(selection) = self.selection.as_mut() {
                    selection.focus.col = selection.max_col;
                    selection.finished = false;
                }
            }
            Key::Enter => finish = true,
            Key::Esc | Key::CtrlC | Key::CtrlT => cancel = true,
            _ => {}
        }
        if finish {
            let text = self.selection_as_text();
            self.keyboard_selecting = false;
            match text {
                Some(text) if !text.is_empty() => {
                    if let Some(selection) = self.selection.as_mut() {
                        selection.finished = true;
                    }
                    self.copy_text_with_notice(text, COPIED_NOTICE.into());
                }
                _ => {
                    self.selection = None;
                    self.notify_action("No selected content to copy", "warning");
                }
            }
        } else if cancel {
            self.keyboard_selecting = false;
            self.selection = None;
            self.dirty = true;
        } else {
            self.dirty = true;
        }
    }

    pub(crate) fn selection_as_text(&self) -> Option<String> {
        if let Some(selection) = self.selection
            && !self.prev_frame.is_empty()
        {
            let text = extract_selected_text_with_metadata(
                &self.prev_frame,
                &selection,
                &self.last_copy_prefix_ends,
                &self.last_copy_content_ends,
                &self.last_copy_join_previous,
                &self.last_copy_skip,
                &self.last_copy_skip_ranges,
            );
            if !text.is_empty() {
                return Some(text);
            }
        }
        self.editor.selection_text()
    }

    pub(crate) fn selection_as_raw_text(&self) -> Option<String> {
        let selection = self.selection?;
        if self.prev_frame.is_empty() {
            return None;
        }
        let (start, end) = selection.normalized();
        let mut out_lines: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<(usize, u16, usize)> =
            std::collections::HashSet::new();
        for row in start.row..=end.row {
            let row_idx = row.saturating_sub(1);
            let Some(frame_line) = self.prev_frame.get(row_idx) else {
                continue;
            };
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
            if let Some(source) = self.last_copy_sources.get(row_idx).copied().flatten()
                && let Some(raw_lines) = self.raw_source_lines(source)
            {
                for (idx, line) in raw_lines.into_iter().enumerate() {
                    let key = (
                        source.entry,
                        source.block,
                        source.line_start.saturating_add(idx),
                    );
                    if seen.insert(key) {
                        out_lines.push(line);
                    }
                }
                continue;
            }
            if self.last_copy_skip.get(row_idx).copied().unwrap_or(false) {
                continue;
            }
            let plain = strip_ansi_sequences(frame_line);
            let exclude_before = self
                .last_copy_prefix_ends
                .get(row_idx)
                .copied()
                .unwrap_or(0);
            let content_end = self
                .last_copy_content_ends
                .get(row_idx)
                .copied()
                .unwrap_or(0);
            let mut text = String::new();
            let mut col = 1usize;
            for ch in plain.chars() {
                let w = char_display_width(ch).max(1);
                let cell_start = col;
                let cell_end = col.saturating_add(w).saturating_sub(1);
                let within_selection = cell_end >= start_col && cell_start <= end_col;
                let within_content =
                    cell_start >= exclude_before && (content_end == 0 || cell_start <= content_end);
                if within_selection && within_content {
                    text.push(ch);
                }
                col += w;
            }
            out_lines.push(text.trim_end().to_string());
        }
        while out_lines.last().is_some_and(|line| line.is_empty()) {
            out_lines.pop();
        }
        if out_lines.is_empty() {
            None
        } else {
            Some(out_lines.join("\n"))
        }
    }

    pub(crate) fn raw_source_lines(&self, source: LineSource) -> Option<Vec<String>> {
        let entry = self.entries.get(source.entry)?;
        match entry {
            Entry::User { text, .. } if source.block == u16::MAX => {
                Some(text.split('\n').map(str::to_string).collect())
            }
            Entry::Assistant { blocks, .. } => {
                let ContentBlock::Text { text, .. } = blocks.get(source.block as usize)? else {
                    return None;
                };
                let lines: Vec<&str> = text.split('\n').collect();
                if lines.is_empty() {
                    return None;
                }
                let start = source.line_start.min(lines.len() - 1);
                let end = source.line_end.min(lines.len() - 1).max(start);
                Some(
                    lines[start..=end]
                        .iter()
                        .map(|line| (*line).to_string())
                        .collect(),
                )
            }
            _ => None,
        }
    }

    pub(crate) fn editor_keyboard_selection_screen_ranges(&self) -> Vec<(usize, usize, usize)> {
        let Some(((sr, sc), (er, ec))) = self.editor.selection_range() else {
            return Vec::new();
        };
        let mut ranges = Vec::new();
        for geo in &self.editor_row_geometries {
            let line_idx = geo.line_idx;
            if line_idx < sr || line_idx > er {
                continue;
            }
            let Some(line) = self.editor.lines.get(line_idx) else {
                continue;
            };
            let sel_start = if line_idx == sr {
                sc.min(line.len())
            } else {
                0
            };
            let sel_end = if line_idx == er {
                ec.min(line.len())
            } else {
                line.len()
            };
            let lo = sel_start.max(geo.start);
            let hi = sel_end.min(geo.end);
            if lo >= hi {
                continue;
            }
            let offset: usize = line[geo.start.min(lo)..lo]
                .iter()
                .map(|c| char_display_width(*c))
                .sum();
            let width: usize = line[lo..hi].iter().map(|c| char_display_width(*c)).sum();
            if width == 0 {
                continue;
            }
            let start = geo.content_start_col + offset;
            let end = start + width - 1;
            ranges.push((geo.screen_row, start, end));
        }
        ranges
    }
}
