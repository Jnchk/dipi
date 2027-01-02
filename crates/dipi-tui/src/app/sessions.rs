use crate::app::TuiApp;
use crate::editor::{SessionInputDraft, restore_editor_state};
use crate::events::TuiMsg;
use crate::model::DeleteConfirmModal;
use crate::sessions::{
    SessionChoice, observe_session_unread, session_choice_key, session_matches_filter,
    sync_tui_state_with_sessions,
};
use crate::state::save_tui_state_in;
use dipi_client::presentation::command_list::AutocompleteItem;
use dipi_client::presentation::command_list::builtin_commands;
use serde_json::Value;
use serde_json::json;
use std::path::PathBuf;

impl TuiApp {
    pub(crate) fn current_session_key(&self) -> String {
        if !self.current_session_id.is_empty() {
            format!("id:{}", self.current_session_id)
        } else if !self.current_session_file.is_empty() {
            format!("file:{}", self.current_session_file)
        } else {
            String::new()
        }
    }
}

impl TuiApp {
    pub(crate) fn save_current_session_draft(&mut self) {
        let key = self.current_session_key();
        if key.is_empty() {
            return;
        }
        let empty_text = self.editor.is_empty();
        if empty_text && self.pending_images.is_empty() && self.pending_text_files.is_empty() {
            self.session_input_drafts.remove(&key);
        } else {
            self.session_input_drafts.insert(
                key,
                SessionInputDraft {
                    lines: self.editor.lines.clone(),
                    row: self.editor.row,
                    col: self.editor.col,
                    pending_images: self.pending_images.clone(),
                    pending_text_files: self.pending_text_files.clone(),
                },
            );
        }
    }
}

impl TuiApp {
    pub(crate) fn restore_current_session_draft(&mut self) {
        let key = self.current_session_key();
        let draft = if key.is_empty() {
            None
        } else {
            self.session_input_drafts.get(&key).cloned()
        };
        if let Some(draft) = draft {
            restore_editor_state(&mut self.editor, draft.lines, draft.row, draft.col);
            self.pending_images = draft.pending_images;
            self.pending_text_files = draft.pending_text_files;
        } else {
            self.editor.clear();
            self.pending_images.clear();
            self.pending_text_files.clear();
        }
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn is_current_session(&self, session: &SessionChoice) -> bool {
        (!self.current_session_id.is_empty() && session.id == self.current_session_id)
            || (!self.current_session_file.is_empty()
                && session.path.to_string_lossy() == self.current_session_file)
    }
}

impl TuiApp {
    pub(crate) fn observe_sidebar_unread(&mut self, sessions: &[SessionChoice]) -> bool {
        let current_id = self.current_session_id.clone();
        let current_file = self.current_session_file.clone();
        let mut changed = observe_session_unread(
            sessions,
            &current_id,
            &current_file,
            &mut self.unread_sessions,
            &mut self.sidebar_seen_counts,
            &mut self.sidebar_seen_streaming,
        );
        let state_changed = sync_tui_state_with_sessions(
            &mut self.tui_state,
            sessions,
            &current_id,
            &current_file,
            &self.unread_sessions,
        );
        if state_changed {
            let _ = save_tui_state_in(&self.agent_dir, &self.tui_state);
            changed = true;
        }
        changed
    }
}

impl TuiApp {
    pub(crate) fn sidebar_filtered(&self) -> Vec<&SessionChoice> {
        let query = self.sidebar_filter.trim();
        self.sidebar_sessions
            .iter()
            .filter(|session| session_matches_filter(session, query))
            .collect()
    }
}

impl TuiApp {
    pub(crate) fn apply_sidebar_sessions(&mut self, parsed: Vec<SessionChoice>) {
        let mut changed = parsed != self.sidebar_sessions;
        self.sidebar_sessions = parsed;
        if self.sidebar_sessions.is_empty() {
            self.sidebar_keyboard_index = 0;
            self.sidebar_focused = false;
            self.sidebar_filter.clear();
        } else {
            let filtered_len = self.sidebar_filtered().len();
            if filtered_len == 0 {
                self.sidebar_keyboard_index = 0;
            } else if self.sidebar_keyboard_index >= filtered_len {
                self.sidebar_keyboard_index = filtered_len - 1;
            }
        }
        let snapshot = self.sidebar_sessions.clone();
        if self.observe_sidebar_unread(&snapshot) {
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
    }
}

impl TuiApp {
    pub(crate) fn apply_live_sessions_data(&mut self, data: &Value) {
        let Some(list) = data.get("sessions").and_then(|v| v.as_array()) else {
            return;
        };
        struct LiveSessionUpdate {
            id: String,
            file: String,
            message_count: Option<usize>,
            streaming: bool,
        }
        let updates: Vec<LiveSessionUpdate> = list
            .iter()
            .map(|live| LiveSessionUpdate {
                id: live
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                file: live
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                message_count: live
                    .get("messageCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize),
                streaming: live
                    .get("isStreaming")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
            .collect();
        let mut changed = false;
        let mut needs_full_refresh = false;
        for update in updates {
            let mut matched = false;
            for session in &mut self.sidebar_sessions {
                if (!update.id.is_empty() && session.id == update.id)
                    || (!update.file.is_empty() && session.path.to_string_lossy() == update.file)
                {
                    matched = true;
                    if session.streaming != update.streaming {
                        session.streaming = update.streaming;
                        changed = true;
                    }
                    if let Some(count) = update.message_count
                        && session.message_count != count
                    {
                        session.message_count = count;
                        changed = true;
                    }
                    break;
                }
            }
            if !matched && !update.id.is_empty() {
                needs_full_refresh = true;
            }
        }
        let snapshot = self.sidebar_sessions.clone();
        if self.observe_sidebar_unread(&snapshot) {
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
        if needs_full_refresh {
            self.sidebar_dirty = true;
        }
    }
}

impl TuiApp {
    pub(crate) fn apply_commands_data(&mut self, data: &Value) {
        let mut command_items = builtin_commands();
        if let Some(list) = data.get("commands").and_then(|v| v.as_array()) {
            for command in list {
                let Some(name) = command.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                if command_items.iter().any(|item| item.value == name) {
                    continue;
                }
                let description = command
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let source = command.get("source").and_then(|v| v.as_str());
                let label = if source == Some("skill") {
                    format!("{name} [skill]")
                } else {
                    name.to_string()
                };
                command_items.push(AutocompleteItem {
                    value: name.to_string(),
                    label,
                    description,
                    is_dir: false,
                });
            }
        }
        self.command_items = command_items;
    }
}

impl TuiApp {
    pub(crate) fn apply_workspace_data(&mut self, data: &Value) {
        if let Some(cwd) = data.get("cwd").and_then(|v| v.as_str()) {
            self.workspace_cwd = cwd.to_string();
        }
        self.workspace_dirs = data
            .get("dirs")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        self.workspace_files = data
            .get("files")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
    }
}

impl TuiApp {
    pub(crate) fn next_attention_session_path(&self) -> Option<PathBuf> {
        let len = self.sidebar_sessions.len();
        if len == 0 {
            return None;
        }
        let current_pos = self
            .sidebar_sessions
            .iter()
            .position(|session| self.is_current_session(session));
        let start = current_pos.map(|idx| (idx + 1) % len).unwrap_or(0);
        for offset in 0..len {
            let session = &self.sidebar_sessions[(start + offset) % len];
            if self.is_current_session(session) {
                continue;
            }
            let unread = self.unread_sessions.contains(&session_choice_key(session));
            if unread || session.streaming {
                return Some(session.path.clone());
            }
        }
        None
    }
}

impl TuiApp {
    pub(crate) fn new_session_request_args(&self, cwd: Option<String>) -> Value {
        let cwd = cwd.or_else(|| {
            if self.workspace_cwd.trim().is_empty() {
                None
            } else {
                Some(self.workspace_cwd.clone())
            }
        });
        let mut init_options = serde_json::Map::new();
        if let Some(model) = self.view.meta.model.as_ref() {
            if let Some(provider) = model.get("provider").and_then(Value::as_str)
                && !provider.is_empty()
            {
                init_options.insert("provider".into(), json!(provider));
            }
            if let Some(id) = model.get("id").and_then(Value::as_str)
                && !id.is_empty()
            {
                init_options.insert("model".into(), json!(id));
            }
        }
        if !self.current_thinking.trim().is_empty() {
            init_options.insert("thinking".into(), json!(self.current_thinking));
        }
        let mut args = json!({});
        if let Some(cwd) = cwd.filter(|c| !c.trim().is_empty()) {
            args["cwd"] = json!(cwd);
        }
        if !init_options.is_empty() {
            args["options"] = Value::Object(init_options);
        }
        args
    }

    pub(crate) fn start_new_session(&mut self, cwd: Option<String>) {
        self.rename_target = None;
        let tag = self.new_bg_tag("slash_new", None);
        let Some(tx) = self.out_tx.clone() else {
            self.bg_context.remove(&tag);
            return;
        };
        let backend = self.backend.clone();
        let args = self.new_session_request_args(cwd);
        tokio::spawn(async move {
            let result = async {
                let data = backend.request("session_create", args).await?;
                let sid = data
                    .get("sessionId")
                    .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "session_create did not return a sessionId".to_string())?
                    .to_string();
                if let Err(err) = backend
                    .request("session_view_subscribe", json!({"sessionId": sid}))
                    .await
                {
                    let _ = backend
                        .request("session_delete", json!({"sessionId": sid}))
                        .await;
                    return Err(err);
                }
                Ok(data)
            }
            .await;
            let _ = tx.send(TuiMsg::Rpc { tag, result });
        });
    }
}

impl TuiApp {
    pub(crate) fn start_switch_session(&mut self, query: Value) {
        self.rename_target = None;
        let tag = self.new_bg_tag("slash_switch", None);
        let Some(tx) = self.out_tx.clone() else {
            self.bg_context.remove(&tag);
            return;
        };
        let backend = self.backend.clone();
        tokio::spawn(async move {
            let result = async {
                let data = backend.request("session_open", query).await?;
                let sid = data
                    .get("sessionId")
                    .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "session_open did not return a sessionId".to_string())?
                    .to_string();
                backend
                    .request("session_view_subscribe", json!({"sessionId": sid}))
                    .await?;
                Ok(data)
            }
            .await;
            let _ = tx.send(TuiMsg::Rpc { tag, result });
        });
    }
}

impl TuiApp {
    pub(crate) fn open_delete_current_confirmation(&mut self) {
        if self.current_session_file.is_empty() {
            self.notify_action("Current session has no session file to delete", "error");
            return;
        }
        let path = PathBuf::from(&self.current_session_file);
        let label = if self.current_session_label.trim().is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Current session".into())
        } else {
            self.current_session_label.clone()
        };
        self.open_delete_confirmation_for(path, label);
    }
}

impl TuiApp {
    pub(crate) fn open_delete_confirmation_for(&mut self, path: PathBuf, label: String) {
        if self.question_modal.is_some() {
            self.notify_action("Answer or cancel the pending question first", "error");
            return;
        }
        self.autocomplete_items.clear();
        self.selection = None;
        self.hover_divider = None;
        self.hover_sidebar_row = None;
        self.hover_scrollbar = false;
        self.delete_confirm_hit_rows.clear();
        self.delete_confirm_modal = Some(DeleteConfirmModal {
            path,
            label,
            selected: 0,
        });
        self.status_message = "Confirm session deletion".into();
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn cancel_delete_confirmation(&mut self) {
        self.delete_confirm_modal = None;
        self.delete_confirm_hit_rows.clear();
        self.status_message = "Delete cancelled".into();
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn confirm_delete_confirmation(&mut self) {
        let Some(modal) = self.delete_confirm_modal.take() else {
            return;
        };
        self.delete_confirm_hit_rows.clear();
        self.pending_delete_session = Some(modal.path);
        self.status_message = "Deleting session …".into();
        self.dirty = true;
    }
}
