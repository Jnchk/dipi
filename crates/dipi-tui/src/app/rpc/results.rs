use super::*;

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
                | "slash_compact"
                | "prompt"
                | "answer_question"
        );
        if session_scoped && !session_matches {
            if kind == "prompt"
                && let Some(ctx) = context.as_deref()
                && let Ok(parsed) = serde_json::from_str::<Value>(ctx)
                && let Some(op_id) = parsed.get("op_id").and_then(Value::as_str)
            {
                self.prompt_draft_backups.remove(op_id);
            }
            return;
        }
        match kind {
            "state" | "stats" | "commands" | "files" | "sessions" | "live" | "compaction"
            | "context" | "request_snapshot" | "answer_question" => {
                self.handle_state_rpc_result(kind, result, context);
            }
            "resume_recent"
            | "delete_flow"
            | "prompt"
            | "slash_new"
            | "slash_set_cwd"
            | "slash_sessions"
            | "slash_resolve_resume"
            | "slash_switch"
            | "slash_resolve_delete"
            | "slash_delete"
            | "slash_compact" => {
                self.handle_session_rpc_result(kind, result, context);
            }
            "slash_models"
            | "slash_model_cycle"
            | "slash_model_find"
            | "slash_set_model"
            | "slash_thinking_cycle"
            | "slash_set_thinking"
            | "slash_context"
            | "slash_name_show"
            | "slash_set_name"
            | "slash_rename" => {
                self.handle_model_rpc_result(kind, result, context);
            }
            "slash_workspace_show"
            | "slash_set_workspace"
            | "slash_session"
            | "slash_skills"
            | "slash_mcp"
            | "slash_reload"
            | "slash_mcp_prompt"
            | "slash_models_for_cycle" => {
                self.handle_info_rpc_result(kind, result, context);
            }
            _ => {}
        }
        self.dirty = true;
    }

    fn handle_state_rpc_result(
        &mut self,
        kind: &str,
        result: Result<Value, String>,
        context: Option<String>,
    ) {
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
            _ => {}
        }
    }

    fn handle_session_rpc_result(
        &mut self,
        kind: &str,
        result: Result<Value, String>,
        context: Option<String>,
    ) {
        match kind {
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
                let delivery = parsed
                    .get("delivery")
                    .and_then(|v| v.as_str())
                    .unwrap_or("normal");
                if let Err(e) = result {
                    if !op_id.is_empty() {
                        self.remove_optimistic_prompt(&op_id, &text);
                    }
                    if !text.is_empty() && self.editor.is_empty() {
                        self.editor.set_text(&text);
                    }
                    if let Some(mut backup) = self.prompt_draft_backups.remove(&op_id) {
                        if self.pending_images.is_empty() {
                            self.pending_images = backup.pending_images;
                        } else {
                            backup.pending_images.append(&mut self.pending_images);
                            self.pending_images = backup.pending_images;
                        }
                        if self.pending_text_files.is_empty() {
                            self.pending_text_files = backup.pending_text_files;
                        } else {
                            backup
                                .pending_text_files
                                .append(&mut self.pending_text_files);
                            self.pending_text_files = backup.pending_text_files;
                        }
                    }
                    if delivery == "normal" {
                        self.streaming = false;
                        self.needs_snapshot = true;
                    }
                    self.prompt_rpc_failed = true;
                    self.notify_action(format!("Prompt failed: {e}"), "error");
                    self.dirty = true;
                } else if !op_id.is_empty() {
                    self.prompt_draft_backups.remove(&op_id);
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
            "slash_compact" => match result {
                Ok(_) => self.notify_action("Compaction started", "info"),
                Err(e) => self.notify_action(format!("Compaction failed to start: {e}"), "error"),
            },
            _ => {}
        }
    }

    fn handle_model_rpc_result(
        &mut self,
        kind: &str,
        result: Result<Value, String>,
        context: Option<String>,
    ) {
        match kind {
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
                    let field = |m: &Value, key: &str| {
                        m.get(key)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_lowercase()
                    };
                    let full = |m: &Value| {
                        let provider = field(m, "provider");
                        let id = field(m, "id");
                        if provider.is_empty() {
                            id
                        } else if id.is_empty() {
                            provider
                        } else {
                            format!("{provider}/{id}")
                        }
                    };
                    // Prefer exact provider/id, id, and display-name matches before
                    // substring matches so e.g. "gpt-5.1" never resolves to
                    // "gpt-5.1-codex" just because it appears earlier in the list.
                    let found = models
                        .iter()
                        .find(|m| {
                            full(m) == query || field(m, "id") == query || field(m, "name") == query
                        })
                        .or_else(|| models.iter().find(|m| field(m, "id").contains(&query)))
                        .or_else(|| {
                            models.iter().find(|m| {
                                let name = field(m, "name");
                                let combined = full(m);
                                name.contains(&query) || combined.contains(&query)
                            })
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
            _ => {}
        }
    }

    fn handle_info_rpc_result(
        &mut self,
        kind: &str,
        result: Result<Value, String>,
        context: Option<String>,
    ) {
        match kind {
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
    }
}
