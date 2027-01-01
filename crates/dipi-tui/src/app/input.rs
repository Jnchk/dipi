use crate::app::TuiApp;
use crate::clipboard::{copy_via_external_command, osc52_clipboard_sequence};
use crate::editor::{editor_cursor_at_screen_pos, editor_selection_char_range};
use crate::input::Key;
use crate::markdown::{LineSource, compute_search_matches};
use crate::model::{HoverDivider, ResizeHandle, SidebarAction};
use crate::notifications::{NotificationKey, NotificationLevel};
use crate::render::{layout_metrics, transcript_content_width};
use dipi_ai::types::ContentBlock;
use dipi_client::presentation::command_list::AutocompleteItem;
use dipi_client::presentation::command_list::AutocompleteKind;
use dipi_client::presentation::command_list::filter_command_items;
use dipi_client::presentation::command_list::filter_file_items;
use dipi_client::presentation::session_text::char_display_width;
use serde_json::json;
use std::collections::HashSet;

use crate::selection::{
    ScreenPos, TextSelection, clamp_screen_pos, extract_selected_text_with_metadata,
    selection_pane_bounds_with, strip_ansi_sequences,
};
use crate::sessions::{session_display_title, toggle_visible_fold_overrides};
use crate::state::save_tui_state_in;
use crate::terminal::terminal_size;
use crate::theme::{COPIED_NOTICE, COPIED_NOTIFICATION_TTL};
use crate::transcript::{
    Entry, build_transcript_with_all_overrides, compaction_status_line, ensure_blank,
};

impl TuiApp {
    pub(crate) fn clear_autocomplete(&mut self) {
        self.autocomplete_items.clear();
        self.autocomplete_selected = 0;
        self.autocomplete_start = 0;
    }
}

impl TuiApp {
    pub(crate) fn set_autocomplete(
        &mut self,
        kind: AutocompleteKind,
        start: usize,
        query: &str,
        items: Vec<AutocompleteItem>,
    ) {
        if items.is_empty() {
            self.clear_autocomplete();
            return;
        }
        let query = if kind == AutocompleteKind::Slash {
            query.trim_start_matches('/')
        } else {
            query.trim_start_matches('@')
        };
        let selected = items
            .iter()
            .position(|item| item.value == query)
            .or_else(|| {
                items.iter().position(|item| {
                    item.value.trim_end_matches('/') == query.trim_end_matches('/')
                        && item.value.starts_with(query)
                })
            })
            .unwrap_or(0);
        self.autocomplete_kind = kind;
        self.autocomplete_start = start;
        self.autocomplete_selected = selected;
        self.autocomplete_items = items;
    }
}

impl TuiApp {
    pub(crate) fn update_autocomplete(&mut self) {
        let row = self.editor.row;
        let col = self.editor.col;
        let line = self.editor.lines.get(row).cloned().unwrap_or_default();
        let col = col.min(line.len());
        let before: String = line[..col].iter().collect();
        let trimmed = before.trim_start();
        if trimmed.starts_with('/') && !trimmed.chars().any(char::is_whitespace) {
            let leading = before
                .chars()
                .count()
                .saturating_sub(trimmed.chars().count());
            let prefix = trimmed[1..].to_string();
            let items = filter_command_items(&self.command_items, &prefix);
            self.set_autocomplete(AutocompleteKind::Slash, leading, &prefix, items);
            return;
        }
        let chars: Vec<char> = before.chars().collect();
        let mut start = chars.len();
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let token: String = chars[start..].iter().collect();
        if let Some(query) = token.strip_prefix('@') {
            let items = filter_file_items(&self.workspace_dirs, &self.workspace_files, query, true);
            self.set_autocomplete(AutocompleteKind::File, start, query, items);
            return;
        }
        if !token.is_empty() && (token.contains('/') || token.starts_with('.')) {
            let items =
                filter_file_items(&self.workspace_dirs, &self.workspace_files, &token, false);
            self.set_autocomplete(AutocompleteKind::File, start, &token, items);
            return;
        }
        self.clear_autocomplete();
    }
}

impl TuiApp {
    pub(crate) fn accept_autocomplete(&mut self) {
        let Some(item) = self
            .autocomplete_items
            .get(self.autocomplete_selected)
            .cloned()
        else {
            self.clear_autocomplete();
            return;
        };
        let kind = self.autocomplete_kind;
        let start = self.autocomplete_start;
        let row = self.editor.row;
        let line = &mut self.editor.lines[row];
        let col = self.editor.col.min(line.len());
        if start <= col {
            let replacement = if kind == AutocompleteKind::Slash {
                format!("/{} ", item.value)
            } else if item.is_dir {
                item.value.clone()
            } else {
                format!("{} ", item.value)
            };
            let replacement_chars: Vec<char> = replacement.chars().collect();
            let new_col = start + replacement_chars.len();
            line.splice(start..col, replacement_chars);
            self.editor.col = new_col;
        }
        self.clear_autocomplete();
        self.dirty = true;
        if kind == AutocompleteKind::File && item.is_dir {
            self.update_autocomplete();
        }
    }
}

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
}

impl TuiApp {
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
}

impl TuiApp {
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
}

impl TuiApp {
    pub(crate) fn handle_key(&mut self, key: Key) {
        if let Key::MouseMove { x, y } = key {
            let raw = clamp_screen_pos(x, y);
            self.update_hover(raw.col, raw.row);
            return;
        }
        self.dirty = true;
        if self.delete_confirm_modal.is_some()
            && !matches!(
                key,
                Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::MouseUp { .. }
            )
        {
            self.handle_delete_confirm_key(key);
            return;
        }
        if self.question_modal.is_some()
            && !matches!(
                key,
                Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::MouseUp { .. }
            )
        {
            self.handle_question_key(key);
            return;
        }
        if self.keyboard_selecting {
            self.handle_keyboard_selection_key(key);
            return;
        }
        if matches!(key, Key::CtrlT) {
            self.begin_keyboard_transcript_selection();
            return;
        }
        if matches!(key, Key::CtrlB) {
            let (cols, _) = terminal_size();
            let (sidebar_w, _) = self.layout_widths(cols.max(20));
            if sidebar_w == 0 {
                self.notify_action("Sidebar is hidden at this width", "warning");
            } else {
                self.sidebar_focused = !self.sidebar_focused;
                if self.sidebar_focused {
                    self.clear_autocomplete();
                    self.selection = None;
                    if let Some(idx) = self
                        .sidebar_sessions
                        .iter()
                        .position(|session| self.is_current_session(session))
                    {
                        self.sidebar_keyboard_index = idx;
                    } else {
                        self.sidebar_keyboard_index = self
                            .sidebar_keyboard_index
                            .min(self.sidebar_sessions.len().saturating_sub(1));
                    }
                    self.status_message =
                        "Sidebar focused: Up/Down select, Enter open, Esc back".into();
                }
            }
            self.dirty = true;
            return;
        }
        if self.sidebar_focused {
            match key {
                Key::Up => {
                    self.sidebar_keyboard_index = self.sidebar_keyboard_index.saturating_sub(1);
                    self.dirty = true;
                    return;
                }
                Key::Down => {
                    let filtered_len = self.sidebar_filtered().len();
                    if self.sidebar_keyboard_index + 1 < filtered_len {
                        self.sidebar_keyboard_index += 1;
                    }
                    self.dirty = true;
                    return;
                }
                Key::Enter => {
                    let target = self
                        .sidebar_filtered()
                        .get(self.sidebar_keyboard_index)
                        .map(|session| session.path.clone());
                    if let Some(path) = target {
                        self.pending_action = Some(SidebarAction::SwitchSession(path));
                        self.sidebar_focused = false;
                        self.sidebar_filter.clear();
                    }
                    self.dirty = true;
                    return;
                }
                Key::Esc => {
                    if self.sidebar_filter.is_empty() {
                        self.sidebar_focused = false;
                    } else {
                        self.sidebar_filter.clear();
                        self.sidebar_keyboard_index = 0;
                        self.session_scroll = 0;
                    }
                    self.dirty = true;
                    return;
                }
                Key::Char(c) if !c.is_control() => {
                    self.sidebar_filter.push(c);
                    self.sidebar_keyboard_index = 0;
                    self.session_scroll = 0;
                    self.dirty = true;
                    return;
                }
                Key::Backspace => {
                    self.sidebar_filter.pop();
                    self.sidebar_keyboard_index = 0;
                    self.session_scroll = 0;
                    self.dirty = true;
                    return;
                }
                Key::Paste(text) => {
                    for c in text.chars() {
                        if !c.is_control() && c != '\n' && c != '\r' {
                            self.sidebar_filter.push(c);
                        }
                    }
                    self.sidebar_keyboard_index = 0;
                    self.session_scroll = 0;
                    self.dirty = true;
                    return;
                }
                Key::CtrlR => {
                    let target = self
                        .sidebar_filtered()
                        .get(self.sidebar_keyboard_index)
                        .map(|session| (*session).clone());
                    if let Some(session) = target {
                        self.sidebar_focused = false;
                        self.sidebar_filter.clear();
                        self.clear_autocomplete();
                        self.rename_target = Some(session.path.clone());
                        self.editor.set_text("/name ");
                        self.status_message = format!(
                            "Rename {}: enter a name and press Enter",
                            session_display_title(&session)
                        );
                    }
                    self.dirty = true;
                    return;
                }
                Key::Delete => {
                    let target = self
                        .sidebar_filtered()
                        .get(self.sidebar_keyboard_index)
                        .map(|session| (*session).clone());
                    if let Some(session) = target {
                        if !self.is_current_session(&session) && session.streaming {
                            self.notify_action("Cannot delete a streaming session", "error");
                        } else {
                            let label = session_display_title(&session);
                            self.sidebar_focused = false;
                            self.sidebar_filter.clear();
                            self.open_delete_confirmation_for(session.path.clone(), label);
                        }
                    }
                    self.dirty = true;
                    return;
                }
                Key::MouseDown { .. }
                | Key::MouseDrag { .. }
                | Key::MouseUp { .. }
                | Key::MouseMove { .. }
                | Key::WheelUp { .. }
                | Key::WheelDown { .. }
                | Key::CtrlQ
                | Key::CtrlC
                | Key::CtrlN => {}
                _ => return,
            }
        }
        if !self.has_session() {
            match &key {
                Key::MouseDown { .. }
                | Key::MouseDrag { .. }
                | Key::MouseUp { .. }
                | Key::WheelUp { .. }
                | Key::WheelDown { .. } => {}
                Key::CtrlN => {
                    self.pending_action = Some(SidebarAction::NewSession);
                    return;
                }
                Key::CtrlR => {
                    self.pending_action = Some(SidebarAction::ResumeRecent);
                    return;
                }
                Key::CtrlQ | Key::CtrlC => {
                    self.should_quit = true;
                    return;
                }
                _ => return,
            }
        }
        if !matches!(
            key,
            Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::MouseUp { .. }
        ) {
            self.resize_drag = None;
            if matches!(key, Key::Backspace | Key::Delete) && self.delete_selected_editor_text() {
                self.update_autocomplete();
                return;
            }
            self.selection = None;
        }
        if !self.autocomplete_items.is_empty() {
            match &key {
                Key::Up => {
                    self.autocomplete_selected = self.autocomplete_selected.saturating_sub(1);
                    return;
                }
                Key::Down => {
                    if self.autocomplete_selected + 1 < self.autocomplete_items.len() {
                        self.autocomplete_selected += 1;
                    }
                    return;
                }
                Key::Tab => {
                    self.accept_autocomplete();
                    return;
                }
                Key::Enter => {
                    let submit_slash = self.autocomplete_kind == AutocompleteKind::Slash;
                    self.accept_autocomplete();
                    if submit_slash {
                        let text = self.editor.take();
                        if !text.trim().is_empty() {
                            self.pending_slash = Some(text);
                        }
                    }
                    return;
                }
                Key::Esc => {
                    self.clear_autocomplete();
                    return;
                }
                _ => {}
            }
        }
        match key {
            Key::CtrlQ => {
                self.should_quit = true;
            }
            Key::CtrlC => {
                if self.streaming {
                    let backend = self.backend.clone();
                    let session_id = self.current_session_id.clone();
                    tokio::spawn(async move {
                        let _ = backend
                            .request(
                                "session_abort",
                                json!({"sessionId": session_id, "scope": "all"}),
                            )
                            .await;
                    });
                    self.status_message = "Cancelling generation …".into();
                } else if !self.editor.is_empty() {
                    self.editor.clear();
                    self.status_message = "Input cleared".into();
                } else {
                    self.should_quit = true;
                }
            }
            Key::Esc => {
                if self.streaming {
                    let backend = self.backend.clone();
                    let session_id = self.current_session_id.clone();
                    tokio::spawn(async move {
                        let _ = backend
                            .request(
                                "session_abort",
                                json!({"sessionId": session_id, "scope": "all"}),
                            )
                            .await;
                    });
                    self.status_message = "Cancelling generation …".into();
                }
            }
            Key::CtrlB | Key::CtrlT => {}
            Key::CtrlF => {
                self.clear_autocomplete();
                self.rename_target = None;
                self.editor.set_text("/find ");
                self.status_message = "Enter a search query and press Enter".into();
            }
            Key::CtrlN => {
                self.sidebar_focused = false;
                self.sidebar_filter.clear();
                self.pending_action = Some(SidebarAction::NewSession);
            }
            Key::CtrlU => {
                if let Some(path) = self.next_attention_session_path() {
                    self.pending_action = Some(SidebarAction::SwitchSession(path));
                } else {
                    self.notify_action("No unread or streaming sessions", "info");
                }
            }
            Key::CtrlP => {
                self.pending_slash = Some("/model".into());
                self.status_message = "Cycling model …".into();
            }
            Key::CtrlR => {
                self.clear_autocomplete();
                self.rename_target = None;
                self.editor.set_text("/name ");
                self.status_message = "Enter a session name and press Enter".into();
            }
            Key::CtrlG | Key::JumpBottom => {
                self.jump_to_bottom();
                self.status_message = "Jumped to latest output".into();
            }
            Key::ShiftTab => {
                self.pending_slash = Some("/thinking".into());
                self.status_message = "Cycling thinking level …".into();
            }
            Key::CtrlO => {
                self.toggle_visible_folds();
            }
            Key::MouseDown { x, y } => {
                self.editor.clear_selection();
                let raw = clamp_screen_pos(x, y);
                let (cols, rows) = terminal_size();
                let cols = cols.max(20);
                let rows = rows.max(1);
                if self.hit_bottom_button(raw.col, raw.row) {
                    self.jump_to_bottom();
                    self.status_message = "Jumped to latest output".into();
                    self.selection = None;
                    self.dirty = true;
                    return;
                }
                if let Some(handle) = self.divider_hit_at(raw.col, raw.row, cols, rows) {
                    self.selection = None;
                    self.resize_drag = Some(handle);
                    self.hover_divider = Some(HoverDivider {
                        handle,
                        x: raw.col,
                        y: raw.row,
                    });
                    self.dirty = true;
                    return;
                }
                if self.start_scrollbar_drag(raw.col, raw.row, cols, rows) {
                    return;
                }
                let (sidebar_w, main_w) = self.layout_widths(cols);
                let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
                let right_border_col = main_x + main_w + 1;
                if raw.col > right_border_col {
                    if let Some(group) = self.right_panel_hit_at(raw.col, raw.row) {
                        self.toggle_right_panel_group(group);
                    }
                    self.selection = None;
                    self.dirty = true;
                    return;
                }
                let (min_col, max_col) = self.selection_bounds_for_point(raw.col, raw.row, cols);
                let anchor = ScreenPos {
                    row: raw.row,
                    col: raw.col.clamp(min_col, max_col),
                };
                self.selection = Some(TextSelection {
                    anchor,
                    focus: anchor,
                    finished: false,
                    min_col,
                    max_col,
                });
            }
            Key::MouseDrag { x, y } => {
                let raw = clamp_screen_pos(x, y);
                let (cols, rows) = terminal_size();
                let cols = cols.max(20);
                let rows = rows.max(1);
                if let Some(handle) = self.resize_drag {
                    self.apply_resize_drag(handle, raw.col, raw.row, cols, rows);
                    self.hover_divider = Some(HoverDivider {
                        handle,
                        x: raw.col,
                        y: raw.row,
                    });
                    return;
                }
                if self.scrollbar_drag.is_some() {
                    self.update_scrollbar_drag(raw.row, cols, rows);
                    self.hover_scrollbar = true;
                    self.dirty = true;
                    return;
                }
                if let Some(selection) = &mut self.selection
                    && !selection.finished
                {
                    selection.focus = ScreenPos {
                        row: raw.row,
                        col: raw.col.clamp(selection.min_col, selection.max_col),
                    };
                }
            }
            Key::MouseUp { x, y } => {
                let raw = clamp_screen_pos(x, y);
                if let Some(handle) = self.resize_drag.take() {
                    let (cols, rows) = terminal_size();
                    let cols = cols.max(20);
                    let rows = rows.max(1);
                    self.apply_resize_drag(handle, raw.col, raw.row, cols, rows);
                    self.hover_divider = None;
                    self.tui_state.layout = self.layout_prefs.clone();
                    if let Err(e) = save_tui_state_in(&self.agent_dir, &self.tui_state) {
                        self.status_message = format!("Layout save failed: {e}");
                    } else {
                        let metrics = layout_metrics(cols, &self.layout_prefs);
                        let (_, main_w) = (metrics.sidebar_w, metrics.main_w);
                        let editor_rows = self.editor_rows_now(main_w, rows);
                        self.status_message = match handle {
                            ResizeHandle::Input => {
                                format!("Layout saved: input box {editor_rows} rows")
                            }
                            _ => format!(
                                "Layout saved: sidebar {} · right panel {}",
                                metrics.sidebar_w, metrics.right_w
                            ),
                        };
                    }
                    self.update_hover(raw.col, raw.row);
                    return;
                }
                if self.scrollbar_drag.take().is_some() {
                    self.update_hover(raw.col, raw.row);
                    self.dirty = true;
                    return;
                }
                let Some(mut selection) = self.selection.take() else {
                    return;
                };
                if selection.finished {
                    self.selection = Some(selection);
                    return;
                }
                selection.focus = ScreenPos {
                    row: raw.row,
                    col: raw.col.clamp(selection.min_col, selection.max_col),
                };
                if selection.anchor == selection.focus {
                    self.selection = None;
                    self.handle_click(raw.col, raw.row);
                } else {
                    let text = extract_selected_text_with_metadata(
                        &self.prev_frame,
                        &selection,
                        &self.last_copy_prefix_ends,
                        &self.last_copy_content_ends,
                        &self.last_copy_join_previous,
                        &self.last_copy_skip,
                        &self.last_copy_skip_ranges,
                    );
                    if text.is_empty() {
                        self.selection = None;
                    } else {
                        selection.finished = true;
                        self.selection = Some(selection);
                        match self.deliver_clipboard(&text) {
                            Ok(()) => {
                                self.push_notification(
                                    NotificationKey::Copied,
                                    COPIED_NOTICE,
                                    NotificationLevel::Success,
                                    Some(COPIED_NOTIFICATION_TTL),
                                );
                            }
                            Err(error) => {
                                self.notify_action(
                                    format!(
                                        "Copy failed: {}",
                                        dipi_ai::redact::redact_sensitive(&error)
                                    ),
                                    "error",
                                );
                            }
                        }
                    }
                }
            }
            Key::CtrlZ => {
                self.clear_autocomplete();
                self.editor.undo();
            }
            Key::CtrlY => {
                self.clear_autocomplete();
                self.editor.redo();
            }
            Key::CtrlLeft => {
                self.clear_autocomplete();
                self.editor.word_left();
            }
            Key::CtrlRight => {
                self.clear_autocomplete();
                self.editor.word_right();
            }
            Key::ShiftLeft => {
                self.clear_autocomplete();
                self.editor.shift_left();
            }
            Key::ShiftRight => {
                self.clear_autocomplete();
                self.editor.shift_right();
            }
            Key::ShiftUp => {
                self.clear_autocomplete();
                self.editor.shift_up();
            }
            Key::ShiftDown => {
                self.clear_autocomplete();
                self.editor.shift_down();
            }
            Key::ShiftHome => {
                self.clear_autocomplete();
                self.editor.shift_home();
            }
            Key::ShiftEnd => {
                self.clear_autocomplete();
                self.editor.shift_end();
            }
            Key::Enter => self.submit_editor(false),
            Key::CtrlEnter | Key::CtrlE => self.submit_editor(true),
            Key::Newline => self.editor.newline(),
            Key::Char(c) => self.editor.insert_char(c),
            Key::Paste(text) => {
                if text.is_empty() {
                    self.editor.clear();
                } else {
                    self.editor.insert_str(&text);
                }
            }
            Key::Backspace => self.editor.backspace(),
            Key::Delete => self.editor.delete(),
            Key::Left => self.editor.move_left(),
            Key::Right => self.editor.move_right(),
            Key::Up => {
                self.editor.arrow_up();
                self.clear_autocomplete();
                return;
            }
            Key::Down => {
                self.editor.arrow_down();
                self.clear_autocomplete();
                return;
            }
            Key::PageUp => {
                self.scroll_transcript(-10);
            }
            Key::PageDown => {
                self.scroll_transcript(10);
            }
            Key::WheelUp { x, y } => {
                let cols = terminal_size().0.max(20);
                let (sidebar_w, main_w) = self.layout_widths(cols);
                let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
                let right_border_col = main_x + main_w + 1;
                if x > right_border_col {
                    let _ = y;
                    self.scroll_right_panel(-3);
                } else if sidebar_w > 0 && x <= sidebar_w + 1 {
                    let _ = y;
                    self.session_scroll = self.session_scroll.saturating_sub(3);
                } else {
                    self.scroll_transcript(-3);
                }
            }
            Key::WheelDown { x, y } => {
                let cols = terminal_size().0.max(20);
                let (sidebar_w, main_w) = self.layout_widths(cols);
                let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
                let right_border_col = main_x + main_w + 1;
                if x > right_border_col {
                    let _ = y;
                    self.scroll_right_panel(3);
                } else if sidebar_w > 0 && x <= sidebar_w + 1 {
                    let _ = y;
                    self.session_scroll = self.session_scroll.saturating_add(3);
                } else {
                    self.scroll_transcript(3);
                }
            }
            Key::Home => self.editor.home(),
            Key::End => self.editor.end(),
            Key::MouseMove { .. } => {}
            Key::Tab => {
                self.editor.insert_char(' ');
                self.editor.insert_char(' ');
            }
        }
        self.update_autocomplete();
    }
}

impl TuiApp {
    pub(crate) fn handle_delete_confirm_key(&mut self, key: Key) {
        let mut cancel = false;
        let mut confirm = false;
        if let Some(modal) = self.delete_confirm_modal.as_mut() {
            match key {
                Key::Left | Key::Right | Key::Up | Key::Down | Key::Tab | Key::ShiftTab => {
                    modal.selected = usize::from(modal.selected == 0);
                }
                Key::Enter => {
                    if modal.selected == 1 {
                        confirm = true;
                    } else {
                        cancel = true;
                    }
                }
                Key::Esc | Key::CtrlC => cancel = true,
                Key::Char('y' | 'Y') => confirm = true,
                Key::Char('n' | 'N') => cancel = true,
                _ => {}
            }
        }
        if confirm {
            self.confirm_delete_confirmation();
        } else if cancel {
            self.cancel_delete_confirmation();
        }
    }
}

impl TuiApp {
    pub(crate) fn handle_question_key(&mut self, key: Key) {
        if self.pending_question_answer.is_some() {
            return;
        }
        let mut submit: Option<(Option<String>, bool)> = None;
        if let Some(modal) = self.question_modal.as_mut() {
            let custom_index = modal.options.len();
            match key {
                Key::Up => {
                    modal.selected = modal.selected.saturating_sub(1);
                    if modal.selected < custom_index {
                        modal.input_mode = false;
                    }
                }
                Key::Down => {
                    modal.selected = (modal.selected + 1).min(custom_index);
                    if modal.selected < custom_index {
                        modal.input_mode = false;
                    }
                }
                Key::Enter => {
                    if modal.input_mode {
                        let answer = modal.input.trim();
                        if !answer.is_empty() {
                            submit = Some((Some(answer.to_string()), false));
                        }
                    } else if modal.selected < modal.options.len() {
                        submit = Some((Some(modal.options[modal.selected].clone()), false));
                    } else {
                        modal.input_mode = true;
                    }
                }
                Key::Esc => {
                    if modal.input_mode {
                        modal.input_mode = false;
                        modal.input.clear();
                    } else {
                        submit = Some((None, true));
                    }
                }
                Key::CtrlC => {
                    submit = Some((None, true));
                }
                Key::Backspace => {
                    if modal.input_mode {
                        modal.input.pop();
                    }
                }
                Key::Char(c) => {
                    modal.selected = custom_index;
                    modal.input_mode = true;
                    modal.input.push(c);
                }
                Key::Paste(text) if !text.is_empty() => {
                    modal.selected = custom_index;
                    modal.input_mode = true;
                    modal.input.push_str(&text);
                }
                _ => {}
            }
        }
        if let Some((answer, cancelled)) = submit {
            self.queue_question_answer(answer, cancelled);
        }
    }
}

impl TuiApp {
    pub(crate) fn toggle_visible_folds(&mut self) {
        let visible_blocks: HashSet<usize> = self.fold_hit_rows.values().copied().collect();
        let visible_tools: HashSet<usize> = self.tool_fold_hit_rows.values().copied().collect();
        let visible_thinking: HashSet<usize> =
            self.thinking_fold_hit_rows.values().copied().collect();
        let _ = toggle_visible_fold_overrides(
            &visible_blocks,
            &visible_tools,
            &visible_thinking,
            self.details_expanded,
            &mut self.fold_overrides,
            &mut self.tool_overrides,
            &mut self.thinking_overrides,
        );
        self.transcript_dirty = true;
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn cancel_pending_prompt(&mut self, index: usize) {
        let Some(prompt) = self.pending_prompts.get(index).cloned() else {
            return;
        };
        let backend = self.backend.clone();
        let session_id = self.current_session_id.clone();
        let args = json!({
            "sessionId": session_id,
            "action": "cancel",
            "kind": if prompt.kind.rpc_kind() == "steer" { "steer" } else { "follow_up" },
            "queueId": prompt.id,
        });
        tokio::spawn(async move {
            let _ = backend.request("session_queue", args).await;
        });
    }
}

impl TuiApp {
    pub(crate) fn handle_click(&mut self, x: usize, y: usize) {
        if self.delete_confirm_modal.is_some() {
            if let Some((_, _, _, idx)) = self
                .delete_confirm_hit_rows
                .iter()
                .copied()
                .find(|(row, start, end, _)| *row == y && x >= *start && x <= *end)
            {
                if idx == 1 {
                    self.confirm_delete_confirmation();
                } else {
                    self.cancel_delete_confirmation();
                }
            }
            return;
        }
        if self.question_modal.is_some() {
            if let Some(idx) = self.question_hit_rows.get(&y).copied()
                && let Some(modal) = self.question_modal.as_mut()
            {
                if idx < modal.options.len() {
                    let answer = modal.options[idx].clone();
                    self.queue_question_answer(Some(answer), false);
                } else {
                    modal.selected = modal.options.len();
                    modal.input_mode = true;
                }
            }
            return;
        }
        if let Some(group) = self.right_panel_hit_at(x, y) {
            self.toggle_right_panel_group(group);
            return;
        }
        if let Some((start, end, index)) = self.pending_cancel_hit_rows.get(&y).copied()
            && x >= start
            && x <= end
        {
            self.cancel_pending_prompt(index);
            return;
        }
        if self.hit_bottom_button(x, y) {
            self.jump_to_bottom();
            self.status_message = "Jumped to latest output".into();
            return;
        }
        if let Some(idx) = self.autocomplete_hit_rows.get(&y).copied() {
            if idx < self.autocomplete_items.len() {
                self.autocomplete_selected = idx;
                self.accept_autocomplete();
            }
            return;
        }
        if self.place_editor_cursor_from_click(x, y) {
            return;
        }
        let cols = terminal_size().0.max(20);
        let (sidebar_w, _) = self.layout_widths(cols);
        if sidebar_w > 0 && x <= sidebar_w + 1 {
            if let Some((row, start, end)) = self.new_session_hit
                && y == row
                && x >= start
                && x <= end
            {
                self.pending_action = Some(SidebarAction::NewSession);
                return;
            }
            if let Some(path) = self.session_hit_rows.get(&y).cloned() {
                self.pending_action = Some(SidebarAction::SwitchSession(path));
                return;
            }
        }
        if let Some(block_id) = self.fold_hit_rows.get(&y).copied() {
            let current = self
                .fold_overrides
                .get(&block_id)
                .copied()
                .unwrap_or(self.details_expanded);
            self.fold_overrides.insert(block_id, !current);
            self.transcript_dirty = true;
        } else if let Some(key) = self.tool_fold_hit_rows.get(&y).copied() {
            let current = self.tool_overrides.get(&key).copied().unwrap_or(false);
            self.tool_overrides.insert(key, !current);
            self.transcript_dirty = true;
        } else if let Some(key) = self.thinking_fold_hit_rows.get(&y).copied() {
            let current = self.thinking_overrides.get(&key).copied().unwrap_or(false);
            self.thinking_overrides.insert(key, !current);
            self.transcript_dirty = true;
        } else if let Some(entry_index) = self.prompt_fold_hit_rows.get(&y).copied() {
            let current = self
                .prompt_overrides
                .get(&entry_index)
                .copied()
                .unwrap_or(false);
            self.prompt_overrides.insert(entry_index, !current);
            self.transcript_dirty = true;
        }
    }
}

impl TuiApp {
    pub(crate) fn ensure_transcript_cache(&mut self) {
        let (cols, _) = terminal_size();
        let cols = cols.max(20);
        let (_, main_w) = self.layout_widths(cols);
        let transcript_w = transcript_content_width(main_w);
        if self.transcript_dirty
            || self.cached_width != transcript_w
            || self.cached_expanded != self.details_expanded
        {
            let mut built = build_transcript_with_all_overrides(
                &self.entries,
                transcript_w,
                self.details_expanded,
                &self.fold_overrides,
                &self.tool_overrides,
                &self.thinking_overrides,
                &self.prompt_overrides,
                self.streaming,
            );
            if let Some(status) = &self.compaction_status
                && let Some(line) = compaction_status_line(status)
            {
                ensure_blank(&mut built.lines);
                built.lines.push(line);
                ensure_blank(&mut built.lines);
            }
            self.cached_rendered = built.lines;
            self.cached_fold_lines = built.fold_lines;
            self.cached_tool_fold_lines = built.tool_fold_lines;
            self.cached_thinking_fold_lines = built.thinking_fold_lines;
            self.cached_prompt_fold_lines = built.prompt_fold_lines;
            self.cached_fold_blocks = built.fold_blocks;
            self.cached_child_folds = built.child_folds;
            self.cached_width = transcript_w;
            self.cached_expanded = self.details_expanded;
            self.cached_activity_status = built.activity_status;
            self.transcript_dirty = false;
            self.search_dirty = true;
        }
    }
}

impl TuiApp {
    pub(crate) fn update_search_matches(&mut self) {
        if self.search_query.is_empty() {
            self.search_matches.clear();
            self.search_current = None;
            self.search_dirty = false;
            return;
        }
        if !self.search_dirty {
            return;
        }
        self.ensure_transcript_cache();
        self.search_matches = compute_search_matches(
            &self.cached_rendered,
            &self.search_query,
            self.search_case_sensitive,
        );
        if self.search_matches.is_empty() {
            self.search_current = None;
        } else {
            let current = self
                .search_current
                .unwrap_or(0)
                .min(self.search_matches.len() - 1);
            self.search_current = Some(current);
        }
        self.search_dirty = false;
    }
}

impl TuiApp {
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
}

impl TuiApp {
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
}

impl TuiApp {
    pub(crate) fn deliver_clipboard(&mut self, text: &str) -> Result<(), String> {
        if self.terminal_caps.osc52 {
            self.pending_clipboard_escape = Some(osc52_clipboard_sequence(text));
            return Ok(());
        }
        if let Some(command) = self.clipboard_command.clone() {
            return copy_via_external_command(&command, text);
        }
        Err(
        "Copy unavailable: terminal does not support OSC 52 (set DIPI_OSC52=1 or configure DIPI_CLIPBOARD_COMMAND=wl-copy|xclip|xsel|clip.exe)"
            .into(),
    )
    }
}

impl TuiApp {
    pub(crate) fn copy_text_with_notice(&mut self, text: String, notice: String) {
        if text.is_empty() {
            self.notify_action("Nothing to copy", "warning");
            return;
        }
        match self.deliver_clipboard(&text) {
            Ok(()) => {
                self.push_notification(
                    NotificationKey::Copied,
                    notice,
                    NotificationLevel::Success,
                    Some(COPIED_NOTIFICATION_TTL),
                );
                self.dirty = true;
            }
            Err(error) => {
                self.notify_action(
                    format!("Copy failed: {}", dipi_ai::redact::redact_sensitive(&error)),
                    "error",
                );
            }
        }
    }
}

impl TuiApp {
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
}

impl TuiApp {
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
}

impl TuiApp {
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
}

impl TuiApp {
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

impl TuiApp {
    pub(crate) fn assistant_messages_latest_first(&self) -> Vec<String> {
        self.entries
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::Assistant { blocks, .. } => {
                    let text = blocks
                        .iter()
                        .filter_map(|block| block.as_text())
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    if text.is_empty() { None } else { Some(text) }
                }
                _ => None,
            })
            .collect()
    }
}

impl TuiApp {
    pub(crate) fn user_prompts_latest_first(&self) -> Vec<String> {
        self.entries
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::User { text, .. } if !text.is_empty() => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
}

impl TuiApp {
    pub(crate) fn code_blocks_latest_first(&self) -> Vec<String> {
        let mut blocks_out = Vec::new();
        for entry in self.entries.iter().rev() {
            let Entry::Assistant { blocks, .. } = entry else {
                continue;
            };
            for block in blocks.iter().rev() {
                if let Some(text) = block.as_text() {
                    let mut extracted =
                        dipi_client::presentation::markdown::fenced_code_blocks(text);
                    extracted.reverse();
                    for block in extracted {
                        blocks_out.push(block.code);
                    }
                }
            }
        }
        blocks_out
    }
}

impl TuiApp {
    pub(crate) fn tool_outputs_latest_first(&self) -> Vec<String> {
        let mut outputs = Vec::new();
        for entry in self.entries.iter().rev() {
            match entry {
                Entry::Tool { output, .. } if !output.is_empty() => {
                    outputs.push(output.clone());
                }
                Entry::ToolResult { content, .. } if !content.is_empty() => {
                    outputs.push(content.clone());
                }
                _ => {}
            }
        }
        outputs
    }
}

impl TuiApp {
    pub(crate) fn clear_search(&mut self) {
        self.search_query.clear();
        self.search_case_sensitive = false;
        self.search_matches.clear();
        self.search_current = None;
        self.search_dirty = false;
        self.pending_scroll_to_line = None;
    }
}

impl TuiApp {
    pub(crate) fn show_search_status(&mut self) {
        if self.search_matches.is_empty() {
            self.notify_action(format!("No matches for {}", self.search_query), "info");
        } else {
            let current = self.search_current.unwrap_or(0) + 1;
            let total = self.search_matches.len();
            let suffix = if self.search_case_sensitive {
                " (case-sensitive)"
            } else {
                ""
            };
            self.notify_action(
                format!("Match {current}/{total} for {}{suffix}", self.search_query),
                "info",
            );
        }
    }
}

impl TuiApp {
    pub(crate) fn set_search(&mut self, query: String, case_sensitive: bool) {
        self.search_query = query;
        self.search_case_sensitive = case_sensitive;
        self.search_current = None;
        self.search_dirty = true;
        self.search_matches.clear();
        self.update_search_matches();
        if let Some(first) = self.search_matches.first() {
            self.pending_scroll_to_line = Some(first.line);
        }
        self.transcript_dirty = true;
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn search_ranges_for_line(&self, line_idx: usize) -> Vec<(usize, usize, bool)> {
        let mut ranges = Vec::new();
        for (idx, m) in self.search_matches.iter().enumerate() {
            if m.line == line_idx {
                ranges.push((m.start_col, m.end_col, Some(idx) == self.search_current));
            }
        }
        ranges
    }
}
