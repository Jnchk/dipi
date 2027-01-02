use super::*;

impl AgentSession {
    // ========================================================================
    // Model / thinking / state commands
    // ========================================================================

    pub fn available_models(&self) -> Vec<Model> {
        let available = self.registry.available_models();
        if available.is_empty() {
            self.registry.all_models()
        } else {
            available
        }
    }

    async fn apply_model_selection(&self, model: &Model) -> Result<ThinkingLevel, String> {
        let previous = *self.thinking_level.read().await;
        let clamped = model.clamp_thinking(previous);
        {
            let mut session = self.session.lock().await;
            session.append_model_change(&model.provider, &model.id)?;
            if clamped != previous {
                session.append_thinking_level_change(clamped.as_str())?;
            }
        }
        *self.model.write().await = model.clone();
        *self.thinking_level.write().await = clamped;
        if clamped != previous {
            self.emit(SessionEvent::ThinkingLevelChanged {
                level: clamped.as_str().to_string(),
            });
        }
        Ok(clamped)
    }

    pub async fn set_model(&self, provider: &str, model_id: &str) -> Result<Model, String> {
        let Some(model) = self.registry.find(provider, model_id) else {
            return Err(format!("Model not found: {provider}/{model_id}"));
        };
        self.apply_model_selection(&model).await?;
        self.refresh_system_message().await?;
        self.emit(SessionEvent::ModelChanged {
            model: model.clone(),
        });
        Ok(model)
    }

    pub async fn cycle_model(&self) -> Result<Option<Value>, String> {
        let models = self.available_models();
        if models.len() <= 1 {
            return Ok(None);
        }
        let current = self.model.read().await.clone();
        let idx = models
            .iter()
            .position(|m| m.provider == current.provider && m.id == current.id)
            .unwrap_or(0);
        let next = models[(idx + 1) % models.len()].clone();
        let thinking = self.apply_model_selection(&next).await?;
        self.refresh_system_message().await?;
        self.emit(SessionEvent::ModelChanged {
            model: next.clone(),
        });
        Ok(Some(json!({
            "model": serde_json::to_value(&next).unwrap_or(Value::Null),
            "thinkingLevel": thinking.as_str(),
            "isScoped": false
        })))
    }

    pub fn available_thinking_levels(&self, model: &Model) -> Vec<ThinkingLevel> {
        ThinkingLevel::supported_for(model.reasoning, model.thinking_level_map.as_ref())
    }

    pub async fn set_thinking_level(&self, level: ThinkingLevel) -> Result<ThinkingLevel, String> {
        let model = self.model.read().await.clone();
        let clamped = model.clamp_thinking(level);
        {
            let mut session = self.session.lock().await;
            session.append_thinking_level_change(clamped.as_str())?;
        }
        *self.thinking_level.write().await = clamped;
        self.emit(SessionEvent::ThinkingLevelChanged {
            level: clamped.as_str().to_string(),
        });
        Ok(clamped)
    }

    pub async fn cycle_thinking_level(&self) -> Result<Option<ThinkingLevel>, String> {
        let model = self.model.read().await.clone();
        let levels = self.available_thinking_levels(&model);
        if levels.len() <= 1 {
            return Ok(None);
        }
        let current = *self.thinking_level.read().await;
        let idx = levels.iter().position(|l| *l == current).unwrap_or(0);
        let next = levels[(idx + 1) % levels.len()];
        Ok(Some(self.set_thinking_level(next).await?))
    }

    pub fn set_steering_mode(&self, mode: &str) -> Result<(), String> {
        if mode != "all" && mode != "one-at-a-time" {
            return Err("mode must be \"all\" or \"one-at-a-time\"".into());
        }
        *self.steering_mode.lock().unwrap() = mode.to_string();
        Ok(())
    }

    pub fn set_follow_up_mode(&self, mode: &str) -> Result<(), String> {
        if mode != "all" && mode != "one-at-a-time" {
            return Err("mode must be \"all\" or \"one-at-a-time\"".into());
        }
        *self.follow_up_mode.lock().unwrap() = mode.to_string();
        Ok(())
    }

    pub async fn get_state(&self) -> Value {
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let cwd = self.cwd.read().await.clone();
        let session = self.session.lock().await;
        let mut map = serde_json::Map::new();
        map.insert(
            "model".into(),
            serde_json::to_value(&model).unwrap_or(Value::Null),
        );
        map.insert("cwd".into(), json!(cwd.to_string_lossy()));
        map.insert("thinkingLevel".into(), json!(thinking.as_str()));
        map.insert("isStreaming".into(), json!(self.is_streaming()));
        map.insert(
            "isCompacting".into(),
            json!(self.is_compacting.load(Ordering::SeqCst)),
        );
        map.insert(
            "steeringMode".into(),
            json!(self.steering_mode.lock().unwrap().clone()),
        );
        map.insert(
            "followUpMode".into(),
            json!(self.follow_up_mode.lock().unwrap().clone()),
        );
        if let Some(file) = &session.session_file {
            map.insert("sessionFile".into(), json!(file.to_string_lossy()));
        }
        map.insert("sessionId".into(), json!(session.session_id));
        map.insert("sessionCreated".into(), json!(session.header.timestamp));
        if let Some(name) = session.get_session_name() {
            map.insert("sessionName".into(), json!(name));
        }
        map.insert("workspaceName".into(), json!(session.get_workspace_name()));
        map.insert(
            "autoCompactionEnabled".into(),
            json!(self.auto_compaction_enabled.load(Ordering::SeqCst)),
        );
        map.insert("messageCount".into(), json!(session.message_count()));
        drop(session);
        // Capabilities actually injected into this session's system prompt /
        // tool list (not the full enabled config): skills appear in the prompt
        // only when model invocation is enabled and a file-reading tool is
        // selected; MCP servers appear when they are connected and have active
        // tools in the current selection.
        let selection = self.selection.read().await.clone();
        let skills_injected = selection
            .all_declared
            .iter()
            .any(|name| name == "read" || name == "bash");
        let active_skills: Vec<Value> = if skills_injected {
            let resources = self.resources.lock().await;
            resources
                .resources
                .skills
                .iter()
                .filter(|skill| !skill.disable_model_invocation)
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "description": skill.description,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let mcp = self.mcp_handle();
        let mut mcp_counts: BTreeMap<String, usize> = BTreeMap::new();
        for tool in &mcp.tools {
            if selection.mcp_active.contains(&tool.exposed_name)
                && mcp
                    .statuses
                    .get(&tool.server)
                    .is_some_and(|status| status.connected)
            {
                *mcp_counts.entry(tool.server.clone()).or_default() += 1;
            }
        }
        let active_mcp: Vec<Value> = mcp_counts
            .into_iter()
            .map(|(name, tool_count)| json!({"name": name, "toolCount": tool_count}))
            .collect();
        map.insert("activeSkills".into(), json!(active_skills));
        map.insert("activeMcp".into(), json!(active_mcp));
        map.insert("mcpPrompts".into(), json!(mcp.prompts_json()));
        let live_compaction = self.live.lock().ok().and_then(|l| l.compaction.clone());
        map.insert(
            "compaction".into(),
            serde_json::to_value(live_compaction).unwrap_or(Value::Null),
        );
        map.insert(
            "pendingMessageCount".into(),
            json!(self.pending_count().await),
        );
        Value::Object(map)
    }

    pub async fn get_messages(&self) -> Vec<AgentMessage> {
        let session = self.session.lock().await;
        session.build_session_context(None).messages
    }

    pub async fn get_session_stats(&self) -> Value {
        let model = self.model.read().await.clone();
        let session = self.session.lock().await;
        let tokens = session.estimate_context_tokens_fast();
        let window = if model.context_window > 0 {
            Some(model.context_window)
        } else {
            None
        };
        session.compute_stats(Some(tokens), window)
    }

    pub async fn export_html(
        &self,
        output_path: Option<&std::path::Path>,
    ) -> Result<PathBuf, String> {
        let session = self.session.lock().await;
        export_session_html(&session, output_path)
    }

    pub async fn get_commands(&self) -> Vec<Value> {
        let mut commands: Vec<Value> = crate::commands::BUILTIN_COMMANDS
            .iter()
            .map(|cmd| {
                json!({
                    "name": cmd.name,
                    "description": cmd.description,
                    "source": "builtin",
                    "aliases": cmd.aliases,
                    "completable": cmd.completable,
                })
            })
            .collect();
        commands.extend(self.resources.lock().await.commands_json());
        let mcp = self.mcp_handle();
        // Use the sanitized prompt catalog (redacted, control-stripped, bounded)
        // so server-controlled MCP metadata cannot leak secrets or raw control
        // characters through command listings.
        for prompt in mcp.prompts_json() {
            let server = prompt.get("server").and_then(Value::as_str).unwrap_or("");
            let name = prompt.get("name").and_then(Value::as_str).unwrap_or("");
            let args: Vec<String> = prompt
                .get("arguments")
                .and_then(Value::as_array)
                .map(|args| {
                    args.iter()
                        .filter_map(|arg| {
                            let arg_name = arg.get("name").and_then(Value::as_str)?;
                            if arg
                                .get("required")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                            {
                                Some(format!("{arg_name} (required)"))
                            } else {
                                Some(arg_name.to_string())
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut description = prompt
                .get("description")
                .and_then(Value::as_str)
                .or_else(|| prompt.get("title").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            if !args.is_empty() {
                if !description.is_empty() {
                    description.push(' ');
                }
                description.push_str(&format!("[args: {}]", args.join(", ")));
            }
            commands.push(json!({
                "name": format!("mcp:{server}:{name}"),
                "description": description,
                "source": "mcp",
                "sourceInfo": {"server": server, "prompt": name}
            }));
        }
        commands
    }

    pub async fn get_entries(&self, since: Option<&str>) -> Result<Value, String> {
        let session = self.session.lock().await;
        let entries = session.get_entries();
        let start = if let Some(since) = since {
            let idx = entries
                .iter()
                .position(|e| e.id == since)
                .ok_or_else(|| format!("Entry not found: {since}"))?;
            idx + 1
        } else {
            0
        };
        let list: Vec<Value> = entries[start..].iter().map(|e| e.to_value()).collect();
        Ok(json!({
            "entries": list,
            "leafId": session.get_leaf_id()
        }))
    }

    pub async fn get_tree(&self) -> Value {
        let session = self.session.lock().await;
        json!({
            "tree": session.get_tree_value(),
            "leafId": session.get_leaf_id()
        })
    }

    pub async fn get_last_assistant_text(&self) -> Option<String> {
        self.session.lock().await.get_last_assistant_text()
    }

    pub async fn get_first_user_message(&self) -> Option<String> {
        self.session.lock().await.get_first_user_message()
    }

    pub async fn set_session_name(&self, name: &str) -> Result<(), String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Session name cannot be empty".into());
        }
        {
            let mut session = self.session.lock().await;
            let entry = session.append_session_info(Some(trimmed))?;
            self.emit(SessionEvent::EntryAppended {
                entry: entry.to_value(),
            });
        }
        self.emit(SessionEvent::SessionInfoChanged {
            name: Some(trimmed.to_string()),
        });
        Ok(())
    }

    pub async fn get_session_name(&self) -> Option<String> {
        self.session.lock().await.get_session_name()
    }

    pub async fn get_workspace_name(&self) -> Option<String> {
        self.session.lock().await.get_workspace_name()
    }

    /// Set or clear the session's persisted workspace label. `None` (or a blank
    /// string) clears the attribute from the JSONL header.
    pub async fn set_workspace_name(&self, name: Option<&str>) -> Result<Option<String>, String> {
        let normalized = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        {
            let mut session = self.session.lock().await;
            let previous = session.header.extra.get("workspaceName").cloned();
            session.set_workspace_name(normalized.as_deref())?;
            if let Err(err) = session.persist_snapshot() {
                // Persistence failed: keep in-memory header consistent with disk.
                match previous {
                    Some(value) => {
                        session.header.extra.insert("workspaceName".into(), value);
                    }
                    None => {
                        session.header.extra.remove("workspaceName");
                    }
                }
                return Err(err);
            }
        }
        Ok(normalized)
    }

    pub async fn new_session(&self) -> Result<(), String> {
        // Match session replacement semantics: stop the active response and
        // discard queued prompts before replacing the session, otherwise old
        // streaming events/messages can leak into the brand-new session.
        self.discard_queue_and_abort().await;
        {
            let mut session = self.session.lock().await;
            session.new_session(None, None)?;
        }
        self.reset_live_state(None);
        Ok(())
    }

    pub async fn switch_session(&self, path: &std::path::Path) -> Result<(), String> {
        self.discard_queue_and_abort().await;
        let custom_dir = self.session.lock().await.custom_session_dir.clone();
        let opened =
            SessionManager::open(path, &self.paths.agent_dir, custom_dir.as_deref(), true)?;
        let context = opened.build_session_context(None);
        let new_cwd = opened.cwd.clone();
        let previous_model = self.model.read().await.clone();
        let model = context
            .model
            .as_ref()
            .and_then(|(provider, model_id)| self.registry.find(provider, model_id))
            .or_else(|| {
                self.registry
                    .default_model_with_settings(&self.settings, None)
                    .ok()
            })
            .unwrap_or(previous_model);
        let saved_thinking = opened
            .build_path(None)
            .iter()
            .rev()
            .find_map(|entry| {
                (entry.kind == "thinking_level_change")
                    .then(|| entry.get_str("thinkingLevel"))
                    .flatten()
                    .and_then(ThinkingLevel::parse)
            })
            .or_else(|| {
                opened
                    .header
                    .extra
                    .get("thinkingLevel")
                    .and_then(|value| value.as_str())
                    .and_then(ThinkingLevel::parse)
            });
        let thinking = model.clamp_thinking(saved_thinking.unwrap_or_else(|| {
            crate::model_registry::resolve_session_model_settings(&self.settings, &model)
        }));
        let compaction = {
            let mut session = self.session.lock().await;
            *session = opened;
            latest_persisted_compaction(&session)
        };
        *self.cwd.write().await = new_cwd.clone();
        *self.model.write().await = model;
        *self.thinking_level.write().await = thinking;
        self.reset_live_state(compaction);
        {
            let mut resources = self.resources.lock().await;
            resources.options.cwd = new_cwd.clone();
        }
        self.reload_resources().await;
        Ok(())
    }

    pub async fn fork(&self, entry_id: &str) -> Result<(String, PathBuf), String> {
        self.discard_queue_and_abort().await;
        let (text, path, compaction) = {
            let mut session = self.session.lock().await;
            let entries = session.get_entries();
            let text = entries
                .iter()
                .find(|e| e.id == entry_id)
                .and_then(|e| e.message())
                .map(|m| match m {
                    AgentMessage::User(u) => u.content.text(),
                    AgentMessage::Assistant(a) => a.text(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            let path = session.create_branched_session(entry_id, None)?;
            let compaction = latest_persisted_compaction(&session);
            (text, path, compaction)
        };
        self.reset_live_state(compaction);
        Ok((text, path))
    }

    pub async fn clone_session(&self) -> Result<PathBuf, String> {
        self.discard_queue_and_abort().await;
        let (path, compaction) = {
            let mut session = self.session.lock().await;
            let leaf = session
                .get_leaf_id()
                .map(|s| s.to_string())
                .ok_or_else(|| "Cannot clone session: no current entry selected".to_string())?;
            let path = session.create_branched_session(&leaf, None)?;
            let compaction = latest_persisted_compaction(&session);
            (path, compaction)
        };
        self.reset_live_state(compaction);
        Ok(path)
    }

    pub async fn get_fork_messages(&self) -> Vec<(String, String)> {
        self.session.lock().await.get_fork_messages()
    }
}
