use crate::app::TuiApp;
use crate::events::TuiMsg;
use crate::model::{PromptDelivery, QuestionAction, prompt_delivery_for, prompt_request_payload};
use crate::render::pad_display;
use crate::runtime::spawn_backend_rpc;
use crate::sessions::{
    SessionChoice, session_choice_key, session_display_title, session_matches_filter,
};
use crate::theme::{ATTACHMENT_PREVIEW_STYLE, COPIED_NOTICE, MAX_PENDING_PROMPTS, RESET};
use crate::transcript::{ContextUsage, Entry};
use dipi_client::presentation::attachments::LoadedAttachment;
use dipi_client::presentation::attachments::PendingImage;
use dipi_client::presentation::attachments::PendingTextFile;
use dipi_client::presentation::attachments::load_attachment;
use dipi_client::presentation::attachments::parse_attach_path;
use dipi_client::presentation::session_text::display_cwd;
use dipi_client::presentation::session_text::format_file_size;
use dipi_client::presentation::session_text::sanitize_control_chars;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::presentation::session_text::wrap_text;
use dipi_core::agent::CompactionStatus;
use serde_json::Value;
use serde_json::json;
use std::path::Path;
use std::path::PathBuf;

impl TuiApp {
    pub(crate) fn new_bg_tag(&mut self, kind: &str, context: Option<String>) -> String {
        self.bg_seq += 1;
        let tag = format!("{kind}#{}", self.bg_seq);
        if let Some(context) = context {
            self.bg_context.insert(tag.clone(), context);
        }
        tag
    }
}

impl TuiApp {
    pub(crate) fn spawn_bg(
        &mut self,
        kind: &str,
        command: &str,
        args: Value,
        context: Option<String>,
    ) -> bool {
        let tag = self.new_bg_tag(kind, context);
        self.spawn_bg_for_tag(tag, command, args)
    }
}

impl TuiApp {
    pub(crate) fn spawn_bg_for_tag(&mut self, tag: String, command: &str, args: Value) -> bool {
        let Some(tx) = self.out_tx.clone() else {
            self.bg_context.remove(&tag);
            self.bg_session.remove(&tag);
            return false;
        };
        spawn_backend_rpc(&tx, &self.backend, tag, command, args);
        true
    }
}

impl TuiApp {
    /// Target-addressed helper: injects the currently viewed sessionId into an
    /// explicit v2 command argument object (call sites name only v2 commands).
    pub(crate) fn spawn_session_bg(
        &mut self,
        kind: &str,
        command: &str,
        args: Value,
        context: Option<String>,
    ) -> bool {
        let mut obj = match args {
            Value::Null => serde_json::Map::new(),
            Value::Object(map) => map,
            _ => return false,
        };
        let session_id = if let Some(existing) = obj
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            existing
        } else {
            if self.current_session_id.is_empty() {
                return false;
            }
            let sid = self.current_session_id.clone();
            obj.insert("sessionId".into(), json!(sid));
            sid
        };
        let tag = self.new_bg_tag(kind, context);
        self.bg_session.insert(tag.clone(), session_id);
        self.spawn_bg_for_tag(tag, command, Value::Object(obj))
    }
}

impl TuiApp {
    pub(crate) fn attach_file_async(&mut self, raw: &str) {
        let Some(target) = parse_attach_path(raw) else {
            self.notify_action("Attach failed: empty path", "error");
            self.dirty = true;
            return;
        };
        let cwd = if !self.workspace_cwd.is_empty() {
            PathBuf::from(&self.workspace_cwd)
        } else {
            std::env::current_dir().unwrap_or_default()
        };
        let path = dipi_core::config::normalize_path(Path::new(&target), &cwd);
        let Some(tx) = self.out_tx.clone() else {
            let loaded = load_attachment(&path);
            self.apply_attachment_result(loaded);
            return;
        };
        let display_path = target.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || load_attachment(&path))
                .await
                .unwrap_or_else(|e| Err(format!("attachment task failed: {e}")));
            let _ = tx.send(TuiMsg::AttachLoaded {
                path: display_path,
                result,
            });
        });
    }
}

impl TuiApp {
    pub(crate) fn handle_rpc_result(&mut self, tag: &str, result: Result<Value, String>) {
        let kind = tag.split('#').next().unwrap_or(tag);
        let context = self.bg_context.remove(tag);
        let session_id = self.bg_session.remove(tag);
        let session_matches = session_id
            .as_deref()
            .is_none_or(|sid| sid == self.current_session_id);
        let session_scoped = matches!(
            kind,
            "state"
                | "stats"
                | "compaction"
                | "context"
                | "slash_set_model"
                | "slash_model_cycle"
                | "slash_model_find"
                | "slash_set_thinking"
                | "slash_thinking_cycle"
                | "slash_context"
                | "slash_name_show"
                | "slash_set_name"
                | "slash_rename"
                | "slash_workspace_show"
                | "slash_set_workspace"
                | "slash_session"
                | "slash_skills"
                | "slash_mcp"
                | "slash_mcp_prompt"
                | "slash_reload"
                | "slash_models"
                | "slash_set_cwd"
        );
        if session_scoped && !session_matches {
            return;
        }
        match kind {
            "state" => {
                if let Ok(state) = result {
                    let state_id = state.get("sessionId").and_then(Value::as_str).unwrap_or("");
                    if self.current_session_id.is_empty()
                        || state_id.is_empty()
                        || state_id == self.current_session_id
                    {
                        self.apply_state_value(&state);
                        self.dirty = true;
                    }
                }
            }
            "stats" => {
                let matches = context
                    .as_deref()
                    .is_none_or(|sid| sid.is_empty() || sid == self.current_session_id);
                if matches && let Ok(stats) = result {
                    self.apply_context_stats(&stats);
                }
            }
            "commands" => {
                let matches = context
                    .as_deref()
                    .is_none_or(|sid| sid.is_empty() || sid == self.current_session_id);
                if matches && let Ok(data) = result {
                    self.apply_commands_data(&data);
                    self.update_autocomplete();
                }
            }
            "files" => {
                let matches = context
                    .as_deref()
                    .is_none_or(|sid| sid.is_empty() || sid == self.current_session_id);
                if matches && let Ok(data) = result {
                    self.apply_workspace_data(&data);
                    self.update_autocomplete();
                }
            }
            "sessions" => {
                if let Ok(data) = result
                    && let Some(list) = data.get("sessions").cloned()
                    && let Ok(parsed) = serde_json::from_value::<Vec<SessionChoice>>(list)
                {
                    self.apply_sidebar_sessions(parsed);
                }
            }
            "live" => {
                if let Ok(data) = result {
                    self.apply_live_sessions_data(&data);
                }
            }
            "compaction" => {
                if let Ok(state) = result {
                    let state_id = state.get("sessionId").and_then(Value::as_str).unwrap_or("");
                    if (state_id.is_empty() || state_id == self.current_session_id)
                        && let Some(compaction) = state.get("compaction").cloned()
                        && let Ok(Some(status)) =
                            serde_json::from_value::<Option<CompactionStatus>>(compaction)
                    {
                        self.apply_compaction_status(&status);
                    }
                }
            }
            "context" => {
                if let Ok(stats) = result {
                    let _ = ContextUsage::from_stats(&stats).map(|u| {
                        self.context_usage = u;
                        self.dirty = true;
                    });
                }
            }
            "request_snapshot" => {}
            "answer_question" => match result {
                Ok(_) => {
                    let cancelled = context.as_deref() == Some("cancelled");
                    if cancelled {
                        self.status_message = "Cancelling question …".into();
                    } else {
                        self.status_message = "Answer sent".into();
                    }
                }
                Err(e) => {
                    self.notify_action(format!("Answer failed: {e}"), "error");
                }
            },
            "resume_recent" => match result {
                Ok(data) => {
                    let sessions: Vec<SessionChoice> = data
                        .get("sessions")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    self.sidebar_sessions = sessions.clone();
                    if let Some(target) = sessions.first().cloned() {
                        self.save_current_session_draft();
                        self.start_switch_session(
                            json!({"sessionPath": target.path.to_string_lossy()}),
                        );
                    } else {
                        self.status_message = "No saved sessions to resume".into();
                        self.dirty = true;
                    }
                }
                Err(e) => self.notify_action(format!("List sessions failed: {e}"), "error"),
            },
            "delete_flow" => match result {
                Ok(_) => {
                    let ctx: Value = context
                        .as_deref()
                        .and_then(|c| serde_json::from_str(c).ok())
                        .unwrap_or(Value::Null);
                    if let Some(old_key) = ctx.get("old_key").and_then(Value::as_str) {
                        self.session_input_drafts.remove(old_key);
                    }
                    let path = ctx.get("path").and_then(Value::as_str).unwrap_or("");
                    self.notify_action(format!("Deleted session {path}"), "success");
                    self.sidebar_dirty = true;
                }
                Err(e) => self.notify_action(format!("Delete session failed: {e}"), "error"),
            },
            "prompt" => {
                let context = context.unwrap_or_default();
                let parsed: Value = serde_json::from_str(&context).unwrap_or(Value::Null);
                let op_id = parsed
                    .get("op_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = parsed
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Err(e) = result {
                    if !op_id.is_empty() {
                        self.optimistic_pending.retain(|(id, _)| id != &op_id);
                        if let Some(idx) = self.entries.iter().rposition(
                            |entry| matches!(entry, Entry::User { text: t, .. } if *t == text),
                        ) {
                            self.remove_entry_and_reindex(idx);
                        }
                    }
                    self.notify_action(format!("Prompt failed: {e}"), "error");
                    self.dirty = true;
                }
            }
            "slash_new" => match result {
                Ok(_) => {
                    self.sidebar_dirty = true;
                    self.status_message = "Started a new session".into();
                    self.dirty = true;
                }
                Err(e) => {
                    let message = format!("New session failed: {e}");
                    if self.has_session() {
                        self.notify_action(message, "error");
                    } else {
                        self.status_message = message;
                    }
                    self.dirty = true;
                }
            },
            "slash_set_cwd" => match result {
                Ok(data) => {
                    if let Some(cwd) = data.get("cwd").and_then(|v| v.as_str()) {
                        self.workspace_cwd = cwd.to_string();
                    }
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    self.notify_action(
                        format!("Working directory: {}", display_cwd(&self.workspace_cwd)),
                        "success",
                    );
                }
                Err(e) => self.notify_action(format!("Change directory failed: {e}"), "error"),
            },
            "slash_sessions" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    let list: Vec<SessionChoice> = data
                        .get("sessions")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    let list: Vec<SessionChoice> = if arg.is_empty() {
                        list
                    } else {
                        list.into_iter()
                            .filter(|session| session_matches_filter(session, &arg))
                            .collect()
                    };
                    self.session_choices = list.clone();
                    if list.is_empty() {
                        if arg.is_empty() {
                            self.info("No sessions found", "info");
                        } else {
                            self.info(format!("No sessions matching: {arg}"), "info");
                        }
                    } else {
                        let mut msg = if arg.is_empty() {
                            String::from("Sessions:\n")
                        } else {
                            format!("Sessions matching \"{arg}\":\n")
                        };
                        for (i, info) in list.iter().enumerate() {
                            let key = session_choice_key(info);
                            let mut tags = Vec::new();
                            if info.streaming {
                                tags.push("streaming");
                            }
                            if self.unread_sessions.contains(&key) {
                                tags.push("unread");
                            }
                            let tag_text = if tags.is_empty() {
                                String::new()
                            } else {
                                format!(" [{}]", tags.join(", "))
                            };
                            msg.push_str(&format!(
                                "  {}. {} [{}]{} {} ({} msgs) {}\n",
                                i + 1,
                                session_display_title(info),
                                info.id,
                                tag_text,
                                info.cwd,
                                info.message_count,
                                info.path.display()
                            ));
                        }
                        msg.push_str("Use /resume <number|id|path>");
                        self.info(msg, "info");
                    }
                }
                Err(e) => self.notify_action(format!("List sessions failed: {e}"), "error"),
            },
            "slash_resolve_resume" => match result {
                Ok(data) => {
                    if let Some(path) = data.get("path").and_then(|v| v.as_str()) {
                        self.save_current_session_draft();
                        let path = PathBuf::from(path);
                        self.start_switch_session(json!({"sessionPath": path.to_string_lossy()}));
                    } else {
                        self.notify_action(
                            "No matching session. Run /sessions to list sessions.",
                            "error",
                        );
                    }
                }
                Err(e) => self.notify_action(format!("Resolve session failed: {e}"), "error"),
            },
            "slash_switch" => match result {
                Ok(_) => {
                    self.rename_target = None;
                    self.sidebar_dirty = true;
                }
                Err(e) => self.notify_action(format!("Resume failed: {e}"), "error"),
            },
            "slash_resolve_delete" => match result {
                Ok(data) => {
                    if let Some(path) = data.get("path").and_then(|v| v.as_str()) {
                        let path = path.to_string();
                        self.spawn_bg(
                            "slash_delete",
                            "session_delete",
                            json!({"sessionPath": path}),
                            Some(path),
                        );
                    } else {
                        let arg = context.unwrap_or_default();
                        self.notify_action(format!("No session matching: {arg}"), "error");
                    }
                }
                Err(e) => self.notify_action(format!("Resolve session failed: {e}"), "error"),
            },
            "slash_delete" => match result {
                Ok(_) => {
                    let path = context.unwrap_or_default();
                    self.notify_action(format!("Deleted session {path}"), "success");
                    self.sidebar_dirty = true;
                }
                Err(e) => self.notify_action(format!("Delete session failed: {e}"), "error"),
            },
            "slash_models" => match result {
                Ok(data) => {
                    let models = data
                        .get("models")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let mut msg = String::from("Available models:\n");
                    for m in models.iter().take(40) {
                        let provider = m.get("provider").and_then(|v| v.as_str()).unwrap_or("?");
                        let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                        let name = m.get("name").and_then(|v| v.as_str()).unwrap_or(id);
                        msg.push_str(&format!("  {provider}/{id}  ({name})\n"));
                    }
                    if models.len() > 40 {
                        msg.push_str(&format!("  … {} more\n", models.len() - 40));
                    }
                    self.info(msg, "info");
                }
                Err(e) => self.notify_action(format!("List models failed: {e}"), "error"),
            },
            "slash_model_cycle" => match result {
                Ok(data) if !data.is_null() => {
                    if let Some(model) = data.get("model") {
                        self.apply_model_value(model);
                    }
                    let model = data
                        .get("model")
                        .and_then(|m| m.get("id"))
                        .and_then(|v| v.as_str())
                        .or_else(|| data.get("model").and_then(|v| v.as_str()))
                        .unwrap_or("?");
                    self.notify_action(format!("Switched model: {model}"), "success");
                    self.context_dirty = true;
                }
                Ok(_) => self.notify_action("Only one model is available", "info"),
                Err(e) => self.notify_action(format!("Cycle model failed: {e}"), "error"),
            },
            "slash_model_find" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    let models = data
                        .get("models")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let query = arg.to_lowercase();
                    let found = models.iter().find(|m| {
                        let provider = m.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                        let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let name = m.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        format!("{provider}/{id}").to_lowercase() == query
                            || id.to_lowercase() == query
                            || id.to_lowercase().contains(&query)
                            || name.to_lowercase().contains(&query)
                    });
                    match found {
                        Some(model) => {
                            let provider =
                                model.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                            let model_id = model.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            self.spawn_session_bg(
                                "slash_set_model",
                                "session_set_model",
                                json!({"provider": provider, "modelId": model_id}),
                                None,
                            );
                        }
                        None => self.notify_action(format!("Model not found: {arg}"), "error"),
                    }
                }
                Err(e) => self.notify_action(format!("List models failed: {e}"), "error"),
            },
            "slash_set_model" => match result {
                Ok(data) => {
                    self.apply_model_value(&data);
                    let p = data.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                    let id = data.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    self.notify_action(format!("Model set to {p}/{id}"), "success");
                    self.context_dirty = true;
                }
                Err(e) => self.notify_action(format!("Set model failed: {e}"), "error"),
            },
            "slash_thinking_cycle" => match result {
                Ok(data) if !data.is_null() => {
                    let level = data.get("level").and_then(|v| v.as_str()).unwrap_or("off");
                    self.current_thinking = level.to_string();
                    self.dirty = true;
                    self.notify_action(format!("Thinking level: {level}"), "success");
                }
                Ok(_) => self.notify_action("This model does not support thinking levels", "info"),
                Err(e) => self.notify_action(format!("Cycle thinking failed: {e}"), "error"),
            },
            "slash_set_thinking" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    let clamped = data.get("level").and_then(|v| v.as_str()).unwrap_or(&arg);
                    self.current_thinking = clamped.to_string();
                    self.dirty = true;
                    self.notify_action(format!("Thinking level: {clamped}"), "success");
                }
                Err(e) => self.notify_action(format!("Set thinking failed: {e}"), "error"),
            },
            "slash_context" => match result {
                Ok(stats) => {
                    if let Some(usage) = ContextUsage::from_stats(&stats) {
                        self.context_usage = usage;
                        self.info(usage.detail_text(), "info");
                    } else {
                        self.info("Context usage unavailable", "info");
                    }
                }
                Err(e) => self.notify_action(format!("Context stats failed: {e}"), "error"),
            },
            "slash_name_show" => match result {
                Ok(state) => {
                    let name = state
                        .get("sessionName")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    self.notify_action(
                        format!("Session name: {}", name.unwrap_or_else(|| "(none)".into())),
                        "info",
                    );
                }
                Err(e) => self.notify_action(format!("Session name failed: {e}"), "error"),
            },
            "slash_set_name" | "slash_rename" => match result {
                Ok(_) => {
                    let name = context.unwrap_or_default();
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    self.notify_action(format!("Session named: {name}"), "success");
                }
                Err(e) => self.notify_action(e, "error"),
            },
            "slash_workspace_show" => match result {
                Ok(state) => {
                    let name = state
                        .get("workspaceName")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    self.notify_action(
                        format!(
                            "Workspace name: {}",
                            name.unwrap_or_else(|| "(none)".into())
                        ),
                        "info",
                    );
                }
                Err(e) => self.notify_action(format!("Workspace name failed: {e}"), "error"),
            },
            "slash_set_workspace" => match result {
                Ok(data) => {
                    let arg = context.unwrap_or_default();
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    if arg == "-" {
                        self.notify_action("Workspace name cleared", "success");
                    } else {
                        let name = data
                            .get("workspaceName")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&arg);
                        self.notify_action(format!("Workspace name set: {name}"), "success");
                    }
                }
                Err(e) => self.notify_action(format!("Workspace name failed: {e}"), "error"),
            },
            "slash_session" => match result {
                Ok(state) => {
                    let id = state
                        .get("sessionId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let file = state
                        .get("sessionFile")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(in-memory)");
                    let model = state
                        .get("model")
                        .and_then(|m| m.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let provider = state
                        .get("model")
                        .and_then(|m| m.get("provider"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let level = state
                        .get("thinkingLevel")
                        .and_then(|v| v.as_str())
                        .unwrap_or("off");
                    let count = state
                        .get("messageCount")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let cwd = state
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .map(display_cwd)
                        .unwrap_or_else(|| display_cwd(&self.workspace_cwd));
                    let workspace_name = state
                        .get("workspaceName")
                        .and_then(|v| v.as_str())
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or("(none)");
                    self.info(
                    format!("Session {id}\nCwd: {cwd}\nWorkspace name: {workspace_name}\nFile: {file}\nModel: {provider}/{model} (thinking {level})\nMessages: {count}\n{}", self.context_usage.detail_text()),
                    "info",
                );
                }
                Err(e) => self.notify_action(format!("Session info failed: {e}"), "error"),
            },
            "slash_skills" => match result {
                Ok(data) => {
                    let skills = data
                        .get("skills")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if skills.is_empty() {
                        self.info("No skills loaded", "info");
                    } else {
                        let mut msg = String::from("Skills:\n");
                        for skill in &skills {
                            let name = skill.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                            let desc = skill
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let path = skill.get("filePath").and_then(|v| v.as_str()).unwrap_or("");
                            msg.push_str(&format!("  - {name}: {desc}\n    {path}\n"));
                        }
                        self.info(msg, "info");
                    }
                }
                Err(e) => self.notify_action(format!("List skills failed: {e}"), "error"),
            },
            "slash_mcp" => match result {
                Ok(data) => {
                    let servers = data
                        .get("servers")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if servers.is_empty() {
                        self.info("No MCP servers configured or connected", "info");
                    } else {
                        let mut msg = String::from("MCP servers:\n");
                        for server in &servers {
                            let name = server.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                            let transport = server
                                .get("transport")
                                .and_then(|v| v.as_str())
                                .unwrap_or("?");
                            let tool_count = server
                                .get("toolCount")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let state = if server
                                .get("connected")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                            {
                                "connected".to_string()
                            } else {
                                format!(
                                    "error: {}",
                                    server.get("error").and_then(|v| v.as_str()).unwrap_or("")
                                )
                            };
                            msg.push_str(&format!(
                                "  - {name} [{transport}] {tool_count} tools ({state})\n"
                            ));
                        }
                        self.info(msg, "info");
                    }
                    let prompts = data
                        .get("prompts")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if !prompts.is_empty() {
                        let mut msg = String::from("MCP prompts:\n");
                        for prompt in &prompts {
                            let server =
                                prompt.get("server").and_then(|v| v.as_str()).unwrap_or("?");
                            let name = prompt.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                            let title = prompt
                                .get("title")
                                .or_else(|| prompt.get("description"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            msg.push_str(&format!("  - /mcp:{server}:{name}"));
                            if !title.is_empty() {
                                msg.push_str(&format!(" — {title}"));
                            }
                            let args = prompt
                                .get("arguments")
                                .and_then(|v| v.as_array())
                                .cloned()
                                .unwrap_or_default();
                            if !args.is_empty() {
                                msg.push_str(" [");
                                for (i, a) in args.iter().enumerate() {
                                    if i > 0 {
                                        msg.push_str(", ");
                                    }
                                    let arg_name =
                                        a.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                                    msg.push_str(arg_name);
                                    if a.get("required").and_then(|v| v.as_bool()).unwrap_or(false)
                                    {
                                        msg.push_str(" (required)");
                                    }
                                }
                                msg.push(']');
                            }
                            msg.push('\n');
                        }
                        self.info(msg, "info");
                    }
                }
                Err(e) => self.notify_action(format!("List MCP failed: {e}"), "error"),
            },
            "slash_reload" => match result {
                Ok(_) => {
                    self.notify_action("Reloaded configuration and resources", "success");
                    self.sidebar_dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                }
                Err(e) => self.notify_action(format!("Reload failed: {e}"), "error"),
            },
            "slash_mcp_prompt" => match result {
                Ok(data) => {
                    let context = context.unwrap_or_default();
                    let parsed: Value = serde_json::from_str(&context).unwrap_or(Value::Null);
                    let server = parsed.get("server").and_then(Value::as_str).unwrap_or("");
                    let prompt_name = parsed.get("name").and_then(Value::as_str).unwrap_or("");
                    let text = data
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let images = data
                        .get("images")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let mut added_images = 0usize;
                    for (idx, image) in images.iter().enumerate() {
                        let Some(data) = image.get("data").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let mime_type = image
                            .get("mimeType")
                            .and_then(|v| v.as_str())
                            .unwrap_or("image/png")
                            .to_string();
                        let size = (data.len() as u64).saturating_mul(3) / 4;
                        if size > 10 * 1024 * 1024 {
                            continue;
                        }
                        self.pending_images.push(PendingImage {
                            name: format!("mcp-{server}-{prompt_name}-{}.png", idx + 1),
                            mime_type,
                            data: data.to_string(),
                            size,
                        });
                        added_images += 1;
                    }
                    if !text.is_empty() {
                        self.editor.set_text(&text);
                        let image_note = if added_images > 0 {
                            format!(" (+{added_images} image(s))")
                        } else {
                            String::new()
                        };
                        self.notify_action(
                            format!(
                                "Loaded MCP prompt {server}/{prompt_name}{image_note} into input"
                            ),
                            "success",
                        );
                    } else if added_images > 0 {
                        self.notify_action(
                            format!("Loaded {added_images} image attachment(s) from MCP prompt"),
                            "success",
                        );
                    } else {
                        self.notify_action("MCP prompt returned no content", "error");
                    }
                }
                Err(e) => self.notify_action(format!("MCP prompt failed: {e}"), "error"),
            },
            "slash_models_for_cycle" => {}
            _ => {}
        }
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn handle_slash_command(&mut self, text: &str) {
        let trimmed = text.trim();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let command = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        let rename_target = if matches!(command, "/name" | "/rename") {
            self.rename_target.take()
        } else {
            self.rename_target = None;
            None
        };
        if let Some(rest) = command.strip_prefix("/mcp:") {
            let Some((server, prompt_name)) = rest.split_once(':') else {
                self.notify_action(
                    "Usage: /mcp:<server>:<prompt> [key=value ... | JSON object]",
                    "error",
                );
                self.dirty = true;
                return;
            };
            if server.trim().is_empty() || prompt_name.trim().is_empty() {
                self.notify_action(
                    "Usage: /mcp:<server>:<prompt> [key=value ... | JSON object]",
                    "error",
                );
                self.dirty = true;
                return;
            }
            let context = json!({"server": server, "name": prompt_name}).to_string();
            self.spawn_session_bg(
                "slash_mcp_prompt",
                "session_mcp_prompt",
                json!({"server": server, "name": prompt_name, "arguments": arg}),
                Some(context),
            );
            self.dirty = true;
            return;
        }
        match command {
            "/help" => {
                self.info(dipi_client::presentation::command_list::help_text(), "info");
            }
            "/clear" => {
                self.entries.clear();
                self.view_entry_indices.clear();
                self.current_assistant = None;
                self.jump_to_bottom();
                self.fold_overrides.clear();
                self.tool_overrides.clear();
                self.thinking_overrides.clear();
                self.prompt_overrides.clear();
                self.selection = None;
                self.pending_images.clear();
                self.pending_text_files.clear();
                self.clear_search();
            }
            "/new" => {
                self.save_current_session_draft();
                let cwd = if arg.is_empty() {
                    None
                } else {
                    Some(arg.to_string())
                };
                self.start_new_session(cwd);
            }
            "/cd" | "/cwd" => {
                if arg.is_empty() {
                    let cwd = self.workspace_cwd.clone();
                    self.notify_action(format!("cwd {}", display_cwd(&cwd)), "info");
                } else {
                    self.spawn_session_bg(
                        "slash_set_cwd",
                        "session_set_cwd",
                        json!({"cwd": arg}),
                        None,
                    );
                }
            }
            "/copy" => {
                let mut words = arg.split_whitespace();
                let kind = words.next().unwrap_or("");
                let kind = if kind.is_empty() {
                    if self.selection.is_some() {
                        "selection"
                    } else {
                        "message"
                    }
                } else {
                    kind
                };
                let selection_raw = kind == "selection" && words.next() == Some("raw");
                let nth = if kind == "selection" {
                    1usize
                } else {
                    match words.next() {
                        None => 1usize,
                        Some(raw) => match raw.parse::<usize>() {
                            Ok(n) if n >= 1 => n,
                            _ => {
                                self.notify_action(
                                    "Copy index must be a positive number",
                                    "warning",
                                );
                                return;
                            }
                        },
                    }
                };
                match kind {
                "selection" if selection_raw => match self.selection_as_raw_text() {
                    Some(text) => {
                        self.copy_text_with_notice(text, "Copied raw selection".into())
                    }
                    None => self.notify_action("No selected content to copy", "warning"),
                },
                "selection" => match self.selection_as_text() {
                    Some(text) => self.copy_text_with_notice(text, COPIED_NOTICE.into()),
                    None => self.notify_action("No selected content to copy", "warning"),
                },
                "message" | "msg" | "assistant" => {
                    let target = self.assistant_messages_latest_first().get(nth - 1).cloned();
                    match target {
                        Some(text) => self.copy_text_with_notice(
                            text,
                            "Copied assistant message".into(),
                        ),
                        None => self.notify_action("No assistant message to copy", "warning"),
                    }
                }
                "prompt" | "user" => {
                    let target = self.user_prompts_latest_first().get(nth - 1).cloned();
                    match target {
                        Some(text) => {
                            self.copy_text_with_notice(text, "Copied user prompt".into())
                        }
                        None => self.notify_action("No user prompt to copy", "warning"),
                    }
                }
                "code" => {
                    let target = self.code_blocks_latest_first().get(nth - 1).cloned();
                    match target {
                        Some(text) => {
                            self.copy_text_with_notice(text, "Copied code block".into())
                        }
                        None => self.notify_action("No code block to copy", "warning"),
                    }
                }
                "tool" => {
                    let target = self.tool_outputs_latest_first().get(nth - 1).cloned();
                    match target {
                        Some(text) => {
                            self.copy_text_with_notice(text, "Copied tool output".into())
                        }
                        None => self.notify_action("No tool output to copy", "warning"),
                    }
                }
                _ => self.notify_action(
                    format!(
                        "Unknown copy target: {kind}. Use selection, message, prompt, code, or tool"
                    ),
                    "warning",
                ),
            }
            }
            "/find" => {
                if arg.is_empty() {
                    self.clear_search();
                    self.transcript_dirty = true;
                    self.notify_action("Search cleared", "info");
                } else {
                    let (case_sensitive, query) = if let Some(rest) = arg
                        .strip_prefix("--case")
                        .or_else(|| arg.strip_prefix("-c"))
                    {
                        (true, rest.trim())
                    } else if let Some(rest) = arg
                        .strip_prefix("--ignore-case")
                        .or_else(|| arg.strip_prefix("-i"))
                    {
                        (false, rest.trim())
                    } else {
                        (false, arg)
                    };
                    if query.is_empty() {
                        self.notify_action("Usage: /find [--case] <query>", "warning");
                    } else {
                        self.set_search(query.to_string(), case_sensitive);
                        self.show_search_status();
                    }
                }
            }
            "/find-next" | "/find-prev" => {
                if self.search_query.is_empty() {
                    self.notify_action("No active search; use /find <query>", "warning");
                } else {
                    self.update_search_matches();
                    let len = self.search_matches.len();
                    if len == 0 {
                        self.notify_action(format!("No matches for {}", self.search_query), "info");
                    } else {
                        let current = self.search_current.unwrap_or(0);
                        let next = if command == "/find-next" {
                            (current + 1) % len
                        } else {
                            (current + len - 1) % len
                        };
                        self.search_current = Some(next);
                        self.pending_scroll_to_line = Some(self.search_matches[next].line);
                        self.dirty = true;
                        self.show_search_status();
                    }
                }
            }
            "/quit" | "/exit" => {
                self.should_quit = true;
            }
            "/sessions" => {
                self.spawn_bg(
                    "slash_sessions",
                    "session_list",
                    json!({"limit": 200}),
                    Some(arg.to_string()),
                );
            }
            "/resume" => {
                let target: Option<PathBuf> = if arg.is_empty() {
                    self.session_choices.first().map(|s| s.path.clone())
                } else if let Ok(num) = arg.parse::<usize>() {
                    self.session_choices
                        .get(num.saturating_sub(1))
                        .map(|s| s.path.clone())
                } else if Path::new(arg).is_file() {
                    Some(PathBuf::from(arg))
                } else {
                    self.session_choices
                        .iter()
                        .find(|session| session_matches_filter(session, arg))
                        .map(|session| session.path.clone())
                };
                match target {
                    Some(path) => {
                        self.save_current_session_draft();
                        self.start_switch_session(json!({"sessionPath": path.to_string_lossy()}));
                    }
                    None => {
                        if self.spawn_bg(
                            "slash_resolve_resume",
                            "session_resolve",
                            json!({"query": arg}),
                            Some(arg.to_string()),
                        ) {}
                    }
                }
            }
            "/attach" | "/file" => {
                if arg.is_empty() {
                    if self.attachment_count() == 0 {
                        self.info("No attachments. Use /attach <path>", "info");
                    } else {
                        let total = self.attachment_count();
                        let mut msg = format!("Attachments ({total}):\n");
                        let mut idx = 1usize;
                        for image in &self.pending_images {
                            msg.push_str(&format!(
                                "  {idx}. {}\n",
                                Self::attachment_kind_label_image(image)
                            ));
                            idx += 1;
                        }
                        for file in &self.pending_text_files {
                            msg.push_str(&format!(
                                "  {idx}. {}\n",
                                Self::attachment_kind_label_text(file)
                            ));
                            idx += 1;
                        }
                        msg.push_str(
                        "Use /detach <n> to remove one, /detach to clear, /attach <path> to add/replace",
                    );
                        self.info(msg, "info");
                    }
                } else if self.out_tx.is_some() {
                    self.attach_file_async(arg);
                } else {
                    self.attach_file(arg);
                }
            }
            "/detach" => {
                let total = self.attachment_count();
                if total == 0 {
                    self.notify_action("No attachments", "info");
                } else if arg.is_empty() {
                    self.pending_images.clear();
                    self.pending_text_files.clear();
                    self.notify_action("Cleared attachments", "success");
                } else if let Ok(n) = arg.parse::<usize>() {
                    match self.remove_attachment_by_index(n) {
                        Some(name) => {
                            let remaining = self.attachment_count();
                            self.notify_action(
                                format!("Removed attachment {name} ({remaining} remaining)"),
                                "success",
                            );
                        }
                        None => {
                            self.notify_action(format!("Invalid attachment number: {n}"), "error")
                        }
                    }
                } else {
                    self.notify_action("Usage: /detach [n]", "error");
                }
            }
            "/delete" => {
                if arg.is_empty() {
                    self.open_delete_current_confirmation();
                } else {
                    let target: Option<PathBuf> = if let Ok(num) = arg.parse::<usize>() {
                        self.session_choices
                            .get(num.saturating_sub(1))
                            .map(|s| s.path.clone())
                    } else if Path::new(arg).is_file() {
                        Some(PathBuf::from(arg))
                    } else {
                        self.sidebar_sessions
                            .iter()
                            .chain(self.session_choices.iter())
                            .find(|s| {
                                s.id == arg
                                    || (!arg.is_empty() && s.id.starts_with(arg))
                                    || s.path.to_string_lossy() == arg
                            })
                            .map(|s| s.path.clone())
                    };
                    match target {
                        Some(path) => {
                            let path = path.to_string_lossy().into_owned();
                            self.spawn_bg(
                                "slash_delete",
                                "session_delete",
                                json!({"sessionPath": path}),
                                Some(path),
                            );
                        }
                        None => {
                            self.spawn_bg(
                                "slash_resolve_delete",
                                "session_resolve",
                                json!({"query": arg}),
                                Some(arg.to_string()),
                            );
                        }
                    }
                }
            }
            "/models" => {
                self.spawn_session_bg("slash_models", "session_models", Value::Null, None);
            }
            "/model" => {
                if arg.is_empty() {
                    self.spawn_session_bg(
                        "slash_model_cycle",
                        "session_cycle_model",
                        Value::Null,
                        None,
                    );
                } else {
                    self.spawn_session_bg(
                        "slash_model_find",
                        "session_models",
                        Value::Null,
                        Some(arg.to_string()),
                    );
                }
            }
            "/thinking" => {
                if arg.is_empty() {
                    self.spawn_session_bg(
                        "slash_thinking_cycle",
                        "session_cycle_thinking",
                        Value::Null,
                        None,
                    );
                } else if dipi_ai::ThinkingLevel::parse(arg).is_some() {
                    self.spawn_session_bg(
                        "slash_set_thinking",
                        "session_set_thinking",
                        json!({"level": arg}),
                        Some(arg.to_string()),
                    );
                } else {
                    self.notify_action(format!("Invalid thinking level: {arg}"), "error");
                }
            }
            "/context" => {
                self.spawn_session_bg("slash_context", "session_stats", Value::Null, None);
            }
            "/compact" => {
                let instructions = if arg.is_empty() {
                    None
                } else {
                    Some(arg.to_string())
                };
                self.dirty = true;
                let session_id = self.current_session_id.clone();
                let backend = self.backend.clone();
                let args = json!({"sessionId": session_id, "customInstructions": instructions});
                tokio::spawn(async move {
                    if !args["sessionId"].as_str().unwrap_or("").is_empty() {
                        let _ = backend.request("session_compact", args).await;
                    }
                });
            }
            "/name" | "/rename" => {
                if arg.is_empty() {
                    if rename_target.is_some() {
                        self.notify_action("Enter a session name", "warning");
                    } else {
                        self.spawn_session_bg(
                            "slash_name_show",
                            "session_inspect",
                            Value::Null,
                            None,
                        );
                    }
                } else if let Some(path) = rename_target {
                    self.spawn_bg(
                        "slash_rename",
                        "session_rename",
                        json!({"sessionPath": path.to_string_lossy(), "name": arg}),
                        Some(arg.to_string()),
                    );
                } else {
                    self.spawn_session_bg(
                        "slash_set_name",
                        "session_rename",
                        json!({"name": arg}),
                        Some(arg.to_string()),
                    );
                }
            }
            "/workspace-name" => {
                if arg.is_empty() {
                    self.spawn_session_bg(
                        "slash_workspace_show",
                        "session_inspect",
                        Value::Null,
                        None,
                    );
                } else {
                    let clear = arg == "-";
                    let payload = if clear {
                        json!({"name": null})
                    } else {
                        json!({"name": arg})
                    };
                    self.spawn_session_bg(
                        "slash_set_workspace",
                        "session_set_workspace_name",
                        payload,
                        Some(arg.to_string()),
                    );
                }
            }
            "/session" => {
                self.spawn_session_bg("slash_session", "session_inspect", Value::Null, None);
            }
            "/skills" => {
                self.spawn_session_bg("slash_skills", "session_skills", Value::Null, None);
            }
            "/mcp" => {
                self.spawn_session_bg("slash_mcp", "session_mcp", Value::Null, None);
            }
            "/reload" => {
                self.spawn_session_bg(
                    "slash_reload",
                    "session_reload_resources",
                    Value::Null,
                    None,
                );
            }
            "/reconnect" => {
                self.pending_reconnect = true;
                self.notify_action("Reconnecting …", "info");
            }
            _ => {
                if self.is_compacting() {
                    self.dirty = true;
                    return;
                }
                let delivery = prompt_delivery_for(self.streaming, false);
                self.spawn_prompt(text.to_string(), delivery);
            }
        }
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn attach_file(&mut self, raw: &str) {
        let Some(target) = parse_attach_path(raw) else {
            self.notify_action("Attach failed: empty path", "error");
            self.dirty = true;
            return;
        };
        let cwd = if !self.workspace_cwd.is_empty() {
            PathBuf::from(&self.workspace_cwd)
        } else {
            std::env::current_dir().unwrap_or_default()
        };
        let path = dipi_core::config::normalize_path(Path::new(&target), &cwd);
        let loaded = load_attachment(&path);
        self.apply_attachment_result(loaded);
    }
}

impl TuiApp {
    pub(crate) fn apply_attachment_result(&mut self, loaded: Result<LoadedAttachment, String>) {
        match loaded {
            Ok(LoadedAttachment::Image(image)) => {
                let name = image.name.clone();
                let replaced = self
                    .pending_images
                    .iter()
                    .position(|existing| existing.name == name)
                    .map(|idx| {
                        self.pending_images.remove(idx);
                        true
                    })
                    .or_else(|| {
                        self.pending_text_files
                            .iter()
                            .position(|existing| existing.name == name)
                            .map(|idx| {
                                self.pending_text_files.remove(idx);
                                true
                            })
                    })
                    .unwrap_or(false);
                let detail = Self::attachment_kind_label_image(&image);
                self.pending_images.push(image);
                if replaced {
                    self.notify_action(format!("Replaced attachment {detail}"), "success");
                } else {
                    self.notify_action(format!("Attached {detail}"), "success");
                }
            }
            Ok(LoadedAttachment::Text(file)) => {
                let name = file.name.clone();
                let replaced = self
                    .pending_text_files
                    .iter()
                    .position(|existing| existing.name == name)
                    .map(|idx| {
                        self.pending_text_files.remove(idx);
                        true
                    })
                    .or_else(|| {
                        self.pending_images
                            .iter()
                            .position(|existing| existing.name == name)
                            .map(|idx| {
                                self.pending_images.remove(idx);
                                true
                            })
                    })
                    .unwrap_or(false);
                let detail = Self::attachment_kind_label_text(&file);
                self.pending_text_files.push(file);
                if replaced {
                    self.notify_action(format!("Replaced attachment {detail}"), "success");
                } else {
                    self.notify_action(format!("Attached {detail}"), "success");
                }
            }
            Err(e) => {
                self.notify_action(format!("Attach failed: {e}"), "error");
            }
        }
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn attachment_count(&self) -> usize {
        self.pending_images.len() + self.pending_text_files.len()
    }
}

impl TuiApp {
    pub(crate) fn attachment_kind_label_image(image: &PendingImage) -> String {
        format!(
            "[image] {} ({}, {})",
            image.name,
            image.mime_type,
            format_file_size(image.size)
        )
    }
}

impl TuiApp {
    pub(crate) fn attachment_kind_label_text(file: &PendingTextFile) -> String {
        format!(
            "[file] {}{} ({})",
            file.name,
            if file.truncated { " (truncated)" } else { "" },
            format_file_size(file.size)
        )
    }
}

impl TuiApp {
    pub(crate) fn attachment_detail_list(&self) -> String {
        let mut parts = Vec::new();
        for image in &self.pending_images {
            parts.push(Self::attachment_kind_label_image(image));
        }
        for file in &self.pending_text_files {
            parts.push(Self::attachment_kind_label_text(file));
        }
        parts.join(" · ")
    }
}

impl TuiApp {
    pub(crate) fn attachment_preview_block(&self, main_w: usize) -> Vec<String> {
        if self.attachment_count() == 0 || main_w == 0 {
            return Vec::new();
        }
        let raw = sanitize_control_chars(&dipi_ai::redact::redact_sensitive(&format!(
            " Attachments: {}",
            self.attachment_detail_list()
        )));
        let mut lines = wrap_text(&raw, main_w);
        if lines.is_empty() {
            lines.push(String::new());
        }
        if lines.len() > 3 {
            lines.truncate(3);
            let last = lines.pop().unwrap_or_default();
            let truncated = format!("{} …", truncate_chars(&last, main_w.saturating_sub(2)));
            lines.push(truncated);
        }
        lines
            .into_iter()
            .map(|line| {
                format!(
                    "{ATTACHMENT_PREVIEW_STYLE}{}{RESET}",
                    pad_display(&line, main_w)
                )
            })
            .collect()
    }
}

impl TuiApp {
    pub(crate) fn remove_attachment_by_index(&mut self, index: usize) -> Option<String> {
        if index == 0 || index > self.attachment_count() {
            return None;
        }
        if index <= self.pending_images.len() {
            Some(self.pending_images.remove(index - 1).name)
        } else {
            Some(
                self.pending_text_files
                    .remove(index - 1 - self.pending_images.len())
                    .name,
            )
        }
    }
}

impl TuiApp {
    pub(crate) fn prompt_payload_estimated_bytes(&self, message: &str) -> usize {
        use dipi_client::presentation::attachments::{MAX_IMAGE_BYTES, base64_encoded_len};
        let mut total = message.len().saturating_add(2048);
        for file in &self.pending_text_files {
            total = total
                .saturating_add(file.name.len())
                .saturating_add(file.content.len())
                .saturating_add(64);
        }
        for image in &self.pending_images {
            let encoded_len = image
                .data
                .len()
                .max(base64_encoded_len(image.size.min(MAX_IMAGE_BYTES)));
            total = total
                .saturating_add(image.name.len())
                .saturating_add(image.mime_type.len())
                .saturating_add(encoded_len)
                .saturating_add(128);
        }
        total
    }
}

impl TuiApp {
    pub(crate) fn validate_prompt_payload_size(&self, text: &str) -> Result<(), String> {
        use dipi_client::presentation::attachments::{
            MAX_IMAGE_BYTES, MAX_PROMPT_FRAME_BYTES, base64_encoded_len,
        };
        let max_b64 = base64_encoded_len(MAX_IMAGE_BYTES);
        for image in &self.pending_images {
            if image.size > MAX_IMAGE_BYTES || image.data.len() > max_b64 {
                return Err(format!(
                    "Image {} is too large ({} raw / {} base64; max 10 MB raw, {} base64); compress or remove it before sending",
                    image.name,
                    format_file_size(image.size),
                    format_file_size(image.data.len() as u64),
                    format_file_size(max_b64 as u64)
                ));
            }
        }
        let estimated = self.prompt_payload_estimated_bytes(text);
        if estimated > MAX_PROMPT_FRAME_BYTES {
            return Err(format!(
                "Prompt too large after base64 encoding (~{} > {}); compress or remove attachments",
                format_file_size(estimated as u64),
                format_file_size(MAX_PROMPT_FRAME_BYTES as u64)
            ));
        }
        Ok(())
    }
}

impl TuiApp {
    pub(crate) fn spawn_prompt(&mut self, text: String, delivery: PromptDelivery) {
        let has_text = !text.trim().is_empty();
        let has_attachments = self.attachment_count() > 0;
        if !has_text && !has_attachments {
            return;
        }
        if let Err(message) = self.validate_prompt_payload_size(&text) {
            self.notify_action(message, "error");
            self.dirty = true;
            return;
        }
        let mut message = String::new();
        for file in self.pending_text_files.drain(..) {
            message.push_str(&format!(
                "<file name=\"{}\">\n{}\n</file>\n",
                file.name, file.content
            ));
        }
        message.push_str(&text);
        let image_count = self.pending_images.len();
        let images: Vec<Value> = self
            .pending_images
            .drain(..)
            .map(|image| {
                json!({
                    "data": image.data,
                    "mimeType": image.mime_type,
                })
            })
            .collect();
        let mut payload = prompt_request_payload(message, images, delivery.send_mode());
        // Show the initial "Waiting for model" placeholder immediately, before the
        // backend emits its first event.
        self.streaming = true;
        self.dirty = true;
        self.transcript_dirty = true;
        if self.out_tx.is_some() {
            let op_id = uuid::Uuid::new_v4().simple().to_string();
            if delivery == PromptDelivery::Normal && has_text {
                self.entries.push(Entry::User {
                    text: text.clone(),
                    image_count,
                });
                self.optimistic_pending.push((op_id.clone(), text.clone()));
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("clientOpId".into(), json!(op_id));
                }
            }
            let context = json!({"op_id": op_id, "text": text}).to_string();
            self.spawn_session_bg("prompt", "session_send", payload, Some(context));
            return;
        }
        let backend = self.backend.clone();
        let session_id = self.current_session_id.clone();
        let mut v2_payload = payload.clone();
        if let Some(obj) = v2_payload.as_object_mut() {
            obj.insert("sessionId".into(), json!(session_id));
        }
        tokio::spawn(async move {
            let _ = backend.request("session_send", v2_payload).await;
        });
    }
}

impl TuiApp {
    pub(crate) fn submit_editor(&mut self, as_queue: bool) {
        let current = self.editor.text();
        let has_content = !current.trim().is_empty() || self.attachment_count() > 0;
        let is_slash = current.trim_start().starts_with('/');
        if !is_slash && self.is_compacting() {
            // Keep the draft intact while compaction is running; the user may
            // keep typing, but messages cannot be sent until it completes.
            self.dirty = true;
            return;
        }
        if self.streaming
            && has_content
            && !is_slash
            && self.pending_prompts.len() >= MAX_PENDING_PROMPTS
        {
            self.status_message = "Cannot queue: pending limit reached (max 5)".into();
            self.dirty = true;
            return;
        }
        if has_content
            && !is_slash
            && let Err(message) = self.validate_prompt_payload_size(&current)
        {
            self.notify_action(message, "error");
            self.dirty = true;
            return;
        }
        let text = self.editor.take();
        if text.trim().is_empty() && self.attachment_count() == 0 {
            return;
        }
        if text.trim_start().starts_with('/') {
            self.pending_slash = Some(text);
        } else {
            self.jump_to_bottom();
            let delivery = prompt_delivery_for(self.streaming, as_queue);
            self.spawn_prompt(text, delivery);
        }
    }
}

impl TuiApp {
    pub(crate) fn queue_question_answer(&mut self, answer: Option<String>, cancelled: bool) {
        let Some(modal) = &self.question_modal else {
            return;
        };
        if answer.is_none() && !cancelled {
            return;
        }
        self.pending_question_answer = Some(QuestionAction {
            question_id: modal.question_id.clone(),
            answer,
            cancelled,
        });
        self.status_message = "Submitting answer …".into();
        self.dirty = true;
    }
}
