use super::*;

impl TuiApp {
    pub(crate) fn handle_click(&mut self, x: usize, y: usize) {
        let (cols, _) = terminal_size();
        let cols = cols.max(20);
        let (sidebar_w, main_w) = self.layout_widths(cols);
        let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
        let in_main = x > main_x && x <= main_x + main_w;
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
            let box_w = main_w.saturating_sub(2).clamp(20, 78);
            let in_question_box = x >= main_x + 2 && x <= main_x + box_w + 1;
            if in_question_box
                && let Some(idx) = self.question_hit_rows.get(&y).copied()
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
        if in_main && let Some(idx) = self.autocomplete_hit_rows.get(&y).copied() {
            if idx < self.autocomplete_items.len() {
                self.autocomplete_selected = idx;
                self.accept_autocomplete();
            }
            return;
        }
        if self.place_editor_cursor_from_click(x, y) {
            return;
        }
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
            return;
        }
        if !in_main {
            return;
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
