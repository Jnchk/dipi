use super::*;

impl TuiApp {
    pub(crate) fn sync_view_item(&mut self, id: &str) {
        if self.cleared_view_item_ids.contains(id) {
            return;
        }
        let Some(item) = self.view.item(id).cloned() else {
            if let Some(&idx) = self.view_entry_indices.get(id) {
                self.remove_entry_and_reindex(idx);
            }
            return;
        };
        let entry = Self::entry_from_view_kind(&item.kind);
        let is_streaming_assistant = matches!(
            &item.kind,
            ViewItemKind::Assistant {
                streaming: true,
                ..
            }
        );
        if let Some(&idx) = self.view_entry_indices.get(id)
            && idx < self.entries.len()
        {
            self.entries[idx] = entry;
            if is_streaming_assistant {
                self.current_assistant = Some(idx);
            } else if self.current_assistant == Some(idx)
                && matches!(
                    item.kind,
                    ViewItemKind::Assistant {
                        streaming: false,
                        ..
                    }
                )
            {
                self.current_assistant = None;
            }
            return;
        }
        self.push_view_entry(&item);
    }

    pub(crate) fn apply_view_snapshot(&mut self, snapshot: SessionSnapshot) {
        let old_key = self.current_session_key();
        let new_id = snapshot.session_id.clone();
        let new_file = snapshot.meta.session_file.clone();
        let new_key = if !new_id.is_empty() {
            format!("id:{new_id}")
        } else if !new_file.is_empty() {
            format!("file:{new_file}")
        } else {
            String::new()
        };
        let identity_changed = old_key != new_key;
        let session_changed = !old_key.is_empty() && !new_key.is_empty() && old_key != new_key;
        if session_changed {
            self.save_current_session_draft();
        }
        let Ok(view) = SessionViewModel::from_snapshot(snapshot) else {
            return;
        };
        self.view = view;
        self.entries.clear();
        self.view_entry_indices.clear();
        self.cleared_view_item_ids.clear();
        self.optimistic_pending.clear();
        self.optimistic_entry_indices.clear();
        self.compaction_status = None;
        self.current_assistant = None;
        self.fold_overrides.clear();
        self.tool_overrides.clear();
        self.thinking_overrides.clear();
        self.prompt_overrides.clear();
        self.selection = None;
        self.clear_search();
        if identity_changed {
            self.rename_target = None;
            self.context_usage = ContextUsage::default();
            self.active_skills.clear();
            self.active_mcp.clear();
            self.current_session_label.clear();
            self.clear_autocomplete();
        }
        self.current_session_id = self.view.session_id.clone();
        self.current_session_file = self.view.meta.session_file.clone();
        self.apply_view_model_meta();
        if let Some(name) = &self.view.meta.session_name {
            self.current_session_label = name.clone();
        }
        self.workspace_cwd = if self.view.meta.cwd.trim().is_empty() {
            self.workspace_cwd.clone()
        } else {
            self.view.meta.cwd.clone()
        };
        self.streaming = self.view.meta.streaming;
        self.pending_prompts = merge_pending_prompts(
            &[],
            &self.view.meta.steering_items,
            &self.view.meta.follow_up_items,
        );
        self.question_modal = None;
        self.question_hit_rows.clear();
        self.apply_question_meta(self.view.meta.question.clone());
        let items = self.view.items.clone();
        for item in &items {
            self.push_view_entry(item);
        }
        self.set_compaction_status(self.view.meta.compaction.clone());
        self.transcript_dirty = true;
        self.dirty = true;
        self.sidebar_dirty = true;
        self.context_dirty = true;
        self.needs_snapshot = false;
        if session_changed {
            self.restore_current_session_draft();
        }
        // View meta carries model/thinking/cwd/queues, while session-scoped
        // aggregates (active skills/MCP, created timestamp/label) come from
        // get_state; refresh them after every snapshot without blocking here.
        self.spawn_session_bg("state", "session_inspect", Value::Null, None);
    }

    pub(crate) fn apply_view_patch(&mut self, patch: SessionPatch) {
        if self.view.session_id.is_empty() {
            self.needs_snapshot = true;
            return;
        }
        if patch.session_id != self.view.session_id {
            return;
        }
        let previous_streaming = self.streaming;
        let previous_question = self.view.meta.question.clone();
        let effects = patch.effects.clone();
        let structural = patch.ops.iter().any(|op| {
            matches!(
                op,
                ViewOp::Upsert { .. }
                    | ViewOp::Remove { .. }
                    | ViewOp::SetToolEnd { .. }
                    | ViewOp::SetMeta { .. }
            )
        });
        let dirty_ids = match self.view.apply_patch(&patch) {
            Ok(dirty) => dirty,
            Err(_) => {
                self.needs_snapshot = true;
                return;
            }
        };
        let transcript_changed = !dirty_ids.is_empty();
        for id in dirty_ids {
            let existed = self.view_entry_indices.contains_key(&id);
            let item = self.view.item(&id).cloned();
            if let Some(item) = item {
                if !existed
                    && let ViewItemKind::User {
                        text, client_op_id, ..
                    } = &item.kind
                {
                    let matched = client_op_id
                        .as_deref()
                        .is_some_and(|op_id| self.reconcile_optimistic_user_op(op_id));
                    if !matched {
                        self.reconcile_optimistic_user(text);
                    }
                }
                self.sync_view_item(&id);
            } else if let Some(&idx) = self.view_entry_indices.get(&id) {
                self.remove_entry_and_reindex(idx);
            }
        }
        self.apply_view_meta(previous_streaming, previous_question);
        let stream_changed = previous_streaming != self.streaming;
        for effect in effects {
            self.apply_view_effect(effect);
        }
        if structural {
            self.context_dirty = true;
        }
        // Meta-only patches that do not change visible items or the streaming
        // phase must not rebuild the entire transcript (large histories would
        // otherwise freeze input during the Waiting-for-model transition).
        if transcript_changed || stream_changed {
            self.transcript_dirty = true;
        }
        self.dirty = true;
    }

    pub(crate) fn handle_view_frame(&mut self, frame: dipi_client::backend::ViewFrame) {
        match frame {
            dipi_client::backend::ViewFrame::Snapshot(snapshot) => {
                self.apply_view_snapshot(snapshot)
            }
            dipi_client::backend::ViewFrame::Patch(patch) => self.apply_view_patch(patch),
            dipi_client::backend::ViewFrame::ResyncRequired { .. } => {
                self.needs_snapshot = true;
                self.dirty = true;
            }
        }
    }
}
