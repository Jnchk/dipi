use crate::app::TuiApp;
use crate::editor::{
    EditorRowGeometry, editor_content_width, editor_cursor_visual, editor_visible_rows,
    editor_visual_text, render_editor_line_ansi, wrap_editor_lines,
};
use crate::markdown::LineSource;
use crate::model::ResizeHandle;
use crate::notifications::draw_notification_overlay;
use crate::selection::{highlight_ansi_range, overlay_ansi_columns};
use crate::sessions::unattached_center_lines;
use crate::terminal::terminal_size;
use crate::theme::{
    BOLD_CYAN, CYAN, DIM, EDITOR_FILE_REF_STYLE, GRAY, INPUT_FOOTER_BOTTOM_GAP,
    PENDING_PROMPT_CANCEL, RESET, REVERSE, bottom_button_position,
};
use crate::transcript::{StickyKind, layout_viewport};
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::terminal_caps::ColorDepth;
use dipi_client::terminal_caps::degrade_ansi_colors;
use dipi_client::terminal_caps::strip_osc8_sequences;
use std::collections::HashMap;

pub(crate) mod ansi;
pub(crate) mod footer;
pub(crate) mod frame;
pub(crate) mod header;
pub(crate) mod layout;
pub(crate) mod modal;
pub(crate) mod overlays;
pub(crate) mod sidebar;
pub(crate) use ansi::*;
pub(crate) use footer::*;
pub(crate) use layout::*;
pub(crate) use modal::*;
pub(crate) use sidebar::*;

impl TuiApp {
    pub(crate) fn render(&mut self, out: &mut String) {
        self.sync_notifications();
        let (cols, rows) = terminal_size();
        let cols = cols.max(20);
        let rows = rows.max(1);
        let width = cols;
        let (sidebar_w, main_w) = self.layout_widths(cols);
        let transcript_w = transcript_content_width(main_w);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        self.ensure_transcript_cache();
        self.update_search_matches();
        let header_h = 1usize;
        let input_footer_content = self.input_footer_content();
        let input_footer_text_rows = input_footer_required_rows(main_w, &input_footer_content);
        let input_footer_rows = input_footer_text_rows + INPUT_FOOTER_BOTTOM_GAP;
        let pending_block = build_pending_prompt_block(&self.pending_prompts, main_w);
        let attachment_preview_rows = self.attachment_preview_block(main_w);
        let pending_rows = pending_block.rows.len() + attachment_preview_rows.len();
        let editor_visuals = wrap_editor_lines(&self.editor.lines, editor_content_width(main_w));
        let editor_rows = editor_visible_rows(
            editor_visuals.len(),
            self.layout_prefs.input_rows,
            rows.saturating_sub(input_footer_rows.saturating_add(pending_rows)),
        );
        let transcript_h =
            transcript_height_for(rows, editor_rows, input_footer_rows, pending_rows);
        let max_screen_row = rows.saturating_sub(1).max(1);
        let selection_start_row = 2.min(max_screen_row);
        let selection_end_row = (1 + transcript_h).clamp(selection_start_row, max_screen_row);
        self.transcript_screen_rows = (selection_start_row, selection_end_row);
        let mut scrollbar_cells: Vec<Option<(char, &'static str)>> = vec![None; transcript_h];
        let pointer_hover = self.hover_divider;
        // The autocomplete menu overlays the bottom of the transcript instead of
        // shrinking it, so opening `/` or `@` never shifts history rows.
        let body_h = rows.saturating_sub(2);
        let mut frame: Vec<String> = vec![String::new(); rows];
        let mut pending_cancel_hit_rows: HashMap<usize, (usize, usize, usize)> = HashMap::new();
        let (sidebar_lines, session_hit_rows, new_session_hit) =
            self.build_sidebar_lines(sidebar_w, body_h);
        let jump_button = if self.has_session()
            && !self.follow_bottom
            && self.question_modal.is_none()
            && self.delete_confirm_modal.is_none()
            && self.autocomplete_items.is_empty()
        {
            bottom_button_position(sidebar_w, main_w, transcript_h)
        } else {
            None
        };
        self.bottom_button_hit = jump_button;
        let border_glyph = |row0: usize, handle: ResizeHandle| -> String {
            if pointer_hover.is_some_and(|h| h.handle == handle && h.y == row0 + 1) {
                styled_line(BOLD_CYAN, "↔", 1)
            } else {
                styled_line(GRAY, "│", 1)
            }
        };
        // Initialize body rows with sidebar/left separator, padded main area, and
        // the right vertical border (leaving the right panel space blank).
        for (bi, line) in sidebar_lines.iter().enumerate().take(body_h) {
            let row = bi + 1;
            if row >= rows {
                break;
            }
            let prefix = if sidebar_w > 0 {
                format!("{line}{}", border_glyph(row, ResizeHandle::Sidebar))
            } else {
                String::new()
            };
            frame[row] = format!(
                "{prefix}{}{}",
                " ".repeat(main_w),
                border_glyph(row, ResizeHandle::Right)
            );
        }
        let put_main = |frame: &mut Vec<String>, row: usize, main_line: String| {
            if row >= rows {
                return;
            }
            let prefix = if sidebar_w > 0 {
                let line = sidebar_lines
                    .get(row.saturating_sub(1))
                    .cloned()
                    .unwrap_or_else(|| " ".repeat(sidebar_w));
                format!("{line}{}", border_glyph(row, ResizeHandle::Sidebar))
            } else {
                String::new()
            };
            let padded = pad_ansi_to_width(&main_line, main_w);
            frame[row] = format!("{prefix}{padded}{}", border_glyph(row, ResizeHandle::Right));
        };
        let put_transcript =
            |frame: &mut Vec<String>,
             row: usize,
             main_line: String,
             scrollbar: Option<(char, &'static str)>| {
                if row >= rows {
                    return;
                }
                let prefix = if sidebar_w > 0 {
                    let line = sidebar_lines
                        .get(row.saturating_sub(1))
                        .cloned()
                        .unwrap_or_else(|| " ".repeat(sidebar_w));
                    format!("{line}{}", border_glyph(row, ResizeHandle::Sidebar))
                } else {
                    String::new()
                };
                let padded = pad_ansi_to_width(&main_line, transcript_w);
                let scrollbar = match scrollbar {
                    Some((glyph, style)) => format!("{style}{glyph}{RESET}"),
                    None => " ".to_string(),
                };
                frame[row] = format!(
                    "{prefix}{padded}{scrollbar}{}",
                    border_glyph(row, ResizeHandle::Right)
                );
            };

        let mut fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut tool_fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut thinking_fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut prompt_fold_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut copy_prefix_ends = vec![0usize; rows];
        let mut copy_content_ends = vec![0usize; rows];
        let mut copy_join_previous = vec![false; rows];
        let mut copy_skip = vec![false; rows];
        let mut copy_skip_ranges: Vec<Option<(usize, usize)>> = vec![None; rows];
        let mut copy_sources: Vec<Option<LineSource>> = vec![None; rows];
        let mut sticky_h = 0usize;
        if !self.has_session() {
            let lines = unattached_center_lines(&self.workspace_cwd);
            let start = header_h + transcript_h.saturating_sub(lines.len()) / 2;
            for (offset, (text, style)) in lines.into_iter().enumerate() {
                let row = start + offset;
                if row >= header_h + transcript_h || row >= rows.saturating_sub(1) {
                    break;
                }
                let text = truncate_chars(&text, main_w);
                let left = main_w.saturating_sub(display_width(&text)) / 2;
                let line = if style.is_empty() {
                    format!("{}{text}", " ".repeat(left))
                } else {
                    format!("{style}{}{text}{RESET}", " ".repeat(left))
                };
                put_main(&mut frame, row, line);
            }
        } else {
            let len = self.cached_rendered.len();
            let max_scroll = len.saturating_sub(transcript_h);
            if let Some(line_idx) = self.pending_scroll_to_line.take() {
                let target = line_idx.saturating_sub(transcript_h / 2).min(max_scroll);
                self.follow_bottom = false;
                self.scroll_pin_top = Some(target);
            }
            let scroll_from_bottom = if self.follow_bottom {
                self.scroll_pin_top = None;
                0
            } else {
                let top = self.scroll_pin_top.unwrap_or(max_scroll).min(max_scroll);
                self.scroll_pin_top = Some(top);
                scroll_offset_for_pinned_top(len, transcript_h, top)
            };
            self.scroll_from_bottom = scroll_from_bottom;
            let (view_start, view_end, sticky_headers) = layout_viewport(
                len,
                &self.cached_fold_blocks,
                &self.cached_child_folds,
                transcript_h,
                scroll_from_bottom,
            );
            self.last_view_top = view_end.saturating_sub(transcript_h);
            let current_top = max_scroll.saturating_sub(scroll_from_bottom);
            let geometry = scrollbar_geometry(len, transcript_h, current_top);
            scrollbar_cells = scrollbar_track_cells(
                geometry,
                transcript_h,
                self.scrollbar_drag.is_some() || self.hover_scrollbar,
            );
            let scrollbar_cell = |row: usize| -> Option<(char, &'static str)> {
                row.checked_sub(header_h)
                    .and_then(|offset| scrollbar_cells.get(offset).copied().flatten())
            };
            let mut sticky_row = header_h;
            for sticky_header in &sticky_headers {
                sticky_h += 1 + sticky_header.summary_len;
                if sticky_row < rows.saturating_sub(1) {
                    put_transcript(
                        &mut frame,
                        sticky_row,
                        String::new(),
                        scrollbar_cell(sticky_row),
                    );
                }
                sticky_row += 1;
                for line in &self.cached_rendered[sticky_header.summary_start
                    ..sticky_header.summary_start + sticky_header.summary_len]
                {
                    if sticky_row < rows.saturating_sub(1) {
                        put_transcript(
                            &mut frame,
                            sticky_row,
                            line.to_ansi_with_frame(
                                transcript_w,
                                self.animation_frame,
                                self.terminal_caps.osc8,
                            ),
                            scrollbar_cell(sticky_row),
                        );
                        let y = sticky_row + 1;
                        match sticky_header.kind {
                            StickyKind::Fold(block_id) => {
                                fold_hit_rows.insert(y, block_id);
                            }
                            StickyKind::Tool(key) => {
                                tool_fold_hit_rows.insert(y, key);
                            }
                            StickyKind::Thinking(key) => {
                                thinking_fold_hit_rows.insert(y, key);
                            }
                        }
                    }
                    sticky_row += 1;
                }
            }
            let content_row_start = header_h + sticky_h;
            let visible_end = view_end.min(self.cached_rendered.len());
            if view_start < visible_end {
                for (i, line) in self.cached_rendered[view_start..visible_end]
                    .iter()
                    .enumerate()
                {
                    let row = content_row_start + i;
                    if row < header_h + transcript_h && row < rows.saturating_sub(1) {
                        let ranges = if self.search_matches.is_empty() {
                            Vec::new()
                        } else {
                            self.search_ranges_for_line(view_start + i)
                        };
                        let rendered_line = if ranges.is_empty() {
                            line.to_ansi_with_frame(
                                transcript_w,
                                self.animation_frame,
                                self.terminal_caps.osc8,
                            )
                        } else {
                            line.with_search_highlights(&ranges).to_ansi_with_frame(
                                transcript_w,
                                self.animation_frame,
                                self.terminal_caps.osc8,
                            )
                        };
                        put_transcript(&mut frame, row, rendered_line, scrollbar_cell(row));
                        if line.copy_prefix_width > 0 {
                            let content_start = (main_x + 1) + line.copy_prefix_width;
                            copy_prefix_ends[row] = content_start;
                            let content_width =
                                line.text_width().saturating_sub(line.copy_prefix_width);
                            if content_width > 0 {
                                copy_content_ends[row] = content_start + content_width - 1;
                            }
                        }
                        if line.copy_join_previous {
                            copy_join_previous[row] = true;
                        }
                        copy_skip[row] = line.copy_skip;
                        copy_sources[row] = line.source;
                        if let Some(block) = self.cached_fold_lines.get(&(view_start + i)) {
                            fold_hit_rows.insert(row + 1, *block);
                        }
                        if let Some(key) = self.cached_tool_fold_lines.get(&(view_start + i)) {
                            tool_fold_hit_rows.insert(row + 1, *key);
                        }
                        if let Some(key) = self.cached_thinking_fold_lines.get(&(view_start + i)) {
                            thinking_fold_hit_rows.insert(row + 1, *key);
                        }
                        if let Some(key) = self.cached_prompt_fold_lines.get(&(view_start + i)) {
                            prompt_fold_hit_rows.insert(row + 1, *key);
                        }
                    }
                }
            } else if rows > content_row_start {
                put_transcript(
                    &mut frame,
                    content_row_start,
                    styled_line(
                        DIM,
                        "    Start typing a message, or /help for commands.",
                        transcript_w,
                    ),
                    scrollbar_cell(content_row_start),
                );
            }
        }
        self.render_header_bar(&mut frame, width);
        // Autocomplete popup overlays the bottom transcript rows above the editor.
        let mut autocomplete_hit_rows: HashMap<usize, usize> = HashMap::new();
        let (autocomplete_visible, autocomplete_offset) =
            autocomplete_overlay_geometry(transcript_h, self.autocomplete_items.len());
        if autocomplete_visible > 0 {
            let selected = self
                .autocomplete_selected
                .min(self.autocomplete_items.len().saturating_sub(1));
            let first = selected.saturating_sub(autocomplete_visible.saturating_sub(1));
            let end = self
                .autocomplete_items
                .len()
                .min(first + autocomplete_visible);
            let base_row = header_h + autocomplete_offset;
            for (slot, idx) in (first..end).enumerate() {
                let row = base_row + slot;
                if row >= header_h + transcript_h || row >= rows.saturating_sub(1) {
                    break;
                }
                let item = &self.autocomplete_items[idx];
                let marker = if idx == selected { "▸" } else { " " };
                let text = format!(" {marker} {}  {}", item.label, item.description);
                let style = if idx == selected { REVERSE } else { "" };
                put_main(&mut frame, row, styled_line(style, &text, main_w));
                autocomplete_hit_rows.insert(row + 1, idx);
            }
        }
        // Pending steer/queue prompts sit at the bottom of the chat window,
        // pushing the transcript viewport upward (max 5, newest at bottom).
        let pending_start = header_h + transcript_h;
        for (offset, pending_row) in pending_block.rows.iter().enumerate() {
            let row_idx = pending_start + offset;
            if row_idx >= rows.saturating_sub(1) {
                break;
            }
            if let Some(line) = pending_row {
                put_main(&mut frame, row_idx, line.clone());
            }
        }
        let attachment_start = pending_start + pending_block.rows.len();
        for (offset, line) in attachment_preview_rows.iter().enumerate() {
            let row_idx = attachment_start + offset;
            if row_idx >= rows.saturating_sub(1) {
                break;
            }
            put_main(&mut frame, row_idx, line.clone());
        }
        let cancel_w = display_width(PENDING_PROMPT_CANCEL);
        for hit in &pending_block.cancel_hits {
            let row_idx = pending_start + hit.row_offset;
            if row_idx >= rows.saturating_sub(1) {
                continue;
            }
            let abs_start = main_x + hit.button_start_col;
            let abs_end = abs_start + cancel_w.saturating_sub(1);
            pending_cancel_hit_rows.insert(row_idx + 1, (abs_start, abs_end, hit.prompt_index));
        }
        // Editor separator (draggable horizontally) and wrapped editor lines.
        let sep_idx = header_h + transcript_h + pending_rows;
        if sep_idx < rows {
            let sep_hover_col = pointer_hover.and_then(|h| {
                (h.handle == ResizeHandle::Input && h.y == sep_idx + 1)
                    .then(|| h.x.saturating_sub(main_x + 1))
                    .filter(|idx| *idx < main_w)
            });
            put_main(
                &mut frame,
                sep_idx,
                divider_line_ansi(main_w, sep_hover_col),
            );
        }
        let editor_start = sep_idx + 1;
        let (cursor_visual_idx, cursor_cells) = editor_cursor_visual(
            &editor_visuals,
            &self.editor.lines,
            self.editor.row,
            self.editor.col,
        );
        let start_visual = if cursor_visual_idx >= editor_rows {
            cursor_visual_idx + 1 - editor_rows
        } else {
            0
        };
        let mut cursor_row = editor_start;
        let mut cursor_col = main_x + 3;
        self.editor_row_geometries.clear();
        if editor_start < rows.saturating_sub(1) {
            for (offset, visual_idx) in
                (start_visual..editor_visuals.len().min(start_visual + editor_rows)).enumerate()
            {
                let row = editor_start + offset;
                if row >= rows - 1 {
                    break;
                }
                let visual = &editor_visuals[visual_idx];
                let visible = editor_visual_text(&self.editor.lines[visual.line_idx], visual);
                let prefix = if visual.line_idx == 0 && visual.is_first {
                    "> "
                } else {
                    "  "
                };
                let style = if self.has_session() { CYAN } else { DIM };
                let token_style = if self.has_session() {
                    EDITOR_FILE_REF_STYLE
                } else {
                    DIM
                };
                let line_ansi = render_editor_line_ansi(
                    prefix,
                    &self.editor.lines[visual.line_idx],
                    visual.start,
                    &visible,
                    style,
                    token_style,
                    main_w,
                );
                put_main(&mut frame, row, line_ansi);
                // Editor selection copy uses the same clean content metadata as
                // thinking blocks: strip the `> `/two-space prefix, exclude
                // frame padding, preserve real trailing spaces, and join
                // soft-wrapped continuation rows without inserting newlines.
                let content_start = main_x + 3;
                let content_width = display_width(&visible);
                copy_prefix_ends[row] = content_start;
                if content_width > 0 {
                    copy_content_ends[row] = content_start + content_width - 1;
                }
                if !visual.is_first {
                    copy_join_previous[row] = true;
                }
                self.editor_row_geometries.push(EditorRowGeometry {
                    screen_row: row + 1,
                    line_idx: visual.line_idx,
                    start: visual.start,
                    end: visual.end,
                    content_start_col: content_start,
                    content_width,
                });
                if visual_idx == cursor_visual_idx {
                    cursor_row = row;
                    cursor_col = (main_x + 3 + cursor_cells).min(main_x + main_w).min(cols);
                }
            }
        }
        for (screen_row, start_col, end_col) in self.editor_keyboard_selection_screen_ranges() {
            let row_idx = screen_row.saturating_sub(1);
            if let Some(line) = frame.get_mut(row_idx) {
                *line = highlight_ansi_range(line, start_col, end_col);
            }
        }
        // Input footer (part of the input box, below the editor and above the
        // fixed key-hints footer): cwd | status on the left, model | thinking |
        // context on the right, with two-line fallback on narrow widths.
        let input_footer_start = editor_start + editor_rows;
        for (offset, line) in
            render_input_footer_rows(&input_footer_content, self.animation_frame, main_w)
                .into_iter()
                .take(input_footer_text_rows)
                .enumerate()
        {
            let row = input_footer_start + offset;
            if row >= rows.saturating_sub(1) {
                break;
            }
            put_main(&mut frame, row, line);
        }
        // Fixed key-hints footer.
        if rows > 0 {
            let status = if self.has_session() {
                footer_text(self.streaming)
            } else {
                " Ctrl+N new session · Ctrl+R resume latest session · Ctrl+Q quit".to_string()
            };
            frame[rows - 1] = styled_line(DIM, &status, width);
        }
        if let Some(selection) = self
            .selection
            .filter(|selection| selection.finished || selection.anchor != selection.focus)
        {
            let (start, end) = selection.normalized();
            for (idx, line) in frame.iter_mut().enumerate() {
                let row = idx + 1;
                if row < start.row || row > end.row {
                    continue;
                }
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
                *line = highlight_ansi_range(line, start_col, end_col);
            }
        }
        let mut question_hit_rows: HashMap<usize, usize> = HashMap::new();
        let mut delete_confirm_hit_rows: Vec<(usize, usize, usize, usize)> = Vec::new();
        if let Some(modal) = &self.delete_confirm_modal {
            let modal_rows = build_delete_confirm_modal_rows(modal, main_w);
            let max_h = transcript_h.saturating_sub(1).max(1);
            let shown = modal_rows.len().min(max_h);
            let start = header_h + transcript_h.saturating_sub(shown) / 2;
            for (offset, (text, style, hits)) in modal_rows.into_iter().take(shown).enumerate() {
                let row = start + offset;
                if row >= header_h + transcript_h {
                    break;
                }
                let rendered = if style.is_empty() {
                    pad_ansi_to_width(&text, main_w)
                } else {
                    styled_line(style, &text, main_w)
                };
                put_main(&mut frame, row, rendered);
                for (hit_start, hit_end, idx) in hits {
                    delete_confirm_hit_rows.push((
                        row + 1,
                        main_x + hit_start,
                        main_x + hit_end,
                        idx,
                    ));
                }
            }
        } else if let Some(modal) = &self.question_modal {
            let modal_rows = build_question_modal_rows(modal, main_w);
            let max_h = transcript_h.saturating_sub(1).max(1);
            let shown = modal_rows.len().min(max_h);
            let start = header_h + transcript_h.saturating_sub(shown) / 2;
            for (offset, (text, style, hit)) in modal_rows.into_iter().take(shown).enumerate() {
                let row = start + offset;
                if row >= header_h + transcript_h {
                    break;
                }
                put_main(&mut frame, row, styled_line(style, &text, main_w));
                if let Some(idx) = hit {
                    question_hit_rows.insert(row + 1, idx);
                }
            }
        }
        if let Some((button_row, start_col, end_col)) = jump_button {
            let row_idx = button_row.saturating_sub(1);
            if let Some(line) = frame.get_mut(row_idx) {
                *line = overlay_ansi_columns(
                    line,
                    start_col,
                    end_col,
                    "\x1b[1;38;5;16;48;5;81m[↓]\x1b[0m",
                );
            }
            if row_idx < copy_skip_ranges.len() {
                copy_skip_ranges[row_idx] = Some((start_col, end_col));
            }
        }
        self.render_right_panel_into(&mut frame, rows, body_h, main_x, main_w, cols);
        self.apply_frame_overlays(&mut frame, cols, rows);
        self.emit_frame(out, &frame, cursor_row, cursor_col, cols, rows);
        self.fold_hit_rows = fold_hit_rows;
        self.tool_fold_hit_rows = tool_fold_hit_rows;
        self.thinking_fold_hit_rows = thinking_fold_hit_rows;
        self.prompt_fold_hit_rows = prompt_fold_hit_rows;
        self.session_hit_rows = session_hit_rows;
        self.new_session_hit = new_session_hit;
        self.autocomplete_hit_rows = autocomplete_hit_rows;
        self.last_copy_prefix_ends = copy_prefix_ends;
        self.last_copy_content_ends = copy_content_ends;
        self.last_copy_join_previous = copy_join_previous;
        self.last_copy_skip = copy_skip;
        self.last_copy_skip_ranges = copy_skip_ranges;
        self.last_copy_sources = copy_sources;
        self.question_hit_rows = question_hit_rows;
        self.delete_confirm_hit_rows = delete_confirm_hit_rows;
        self.pending_cancel_hit_rows = pending_cancel_hit_rows;
    }
}
