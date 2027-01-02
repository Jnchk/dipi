use super::*;

impl TuiApp {
    pub(crate) fn handle_key(&mut self, key: Key) {
        if self.delete_confirm_modal.is_some() || self.question_modal.is_some() {
            match key {
                Key::MouseUp { x, y } => {
                    let raw = clamp_screen_pos(x, y);
                    self.handle_click(raw.col, raw.row);
                }
                Key::MouseDown { .. }
                | Key::MouseDrag { .. }
                | Key::MouseMove { .. }
                | Key::WheelUp { .. }
                | Key::WheelDown { .. } => {}
                other => {
                    if self.delete_confirm_modal.is_some() {
                        self.handle_delete_confirm_key(other);
                    } else {
                        self.handle_question_key(other);
                    }
                }
            }
            return;
        }
        if let Key::MouseMove { x, y } = key {
            let raw = clamp_screen_pos(x, y);
            self.update_hover(raw.col, raw.row);
            return;
        }
        self.dirty = true;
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
        if self.sidebar_focused && self.handle_sidebar_key(key.clone()) {
            return;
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
                if !text.is_empty() {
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
                self.editor.insert_str("  ");
            }
        }
        self.update_autocomplete();
    }

    fn handle_sidebar_key(&mut self, key: Key) -> bool {
        match key {
            Key::Up => {
                self.sidebar_keyboard_index = self.sidebar_keyboard_index.saturating_sub(1);
                self.dirty = true;
                return true;
            }
            Key::Down => {
                let filtered_len = self.sidebar_filtered().len();
                if self.sidebar_keyboard_index + 1 < filtered_len {
                    self.sidebar_keyboard_index += 1;
                }
                self.dirty = true;
                return true;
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
                return true;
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
                return true;
            }
            Key::Char(c) if !c.is_control() => {
                self.sidebar_filter.push(c);
                self.sidebar_keyboard_index = 0;
                self.session_scroll = 0;
                self.dirty = true;
                return true;
            }
            Key::Backspace => {
                self.sidebar_filter.pop();
                self.sidebar_keyboard_index = 0;
                self.session_scroll = 0;
                self.dirty = true;
                return true;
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
                return true;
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
                return true;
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
                return true;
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
            _ => return false,
        }
        false
    }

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
