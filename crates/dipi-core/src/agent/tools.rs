use super::*;

/// Compare serialized system-message values by their derived content while
/// ignoring the generation timestamp, which changes on every rebuild.
fn system_message_value_equal(existing: &Value, fresh: &Value) -> bool {
    if existing == fresh {
        return true;
    }
    let (Some(existing_obj), Some(fresh_obj)) = (existing.as_object(), fresh.as_object()) else {
        return false;
    };
    existing_obj.len() == fresh_obj.len()
        && existing_obj
            .iter()
            .all(|(key, value)| key == "timestamp" || fresh_obj.get(key) == Some(value))
}

impl AgentSession {
    pub(crate) async fn build_current_system_message(&self) -> Result<SystemMessage, String> {
        let resources = self.resources.lock().await;
        let model = self.model.read().await.clone();
        let selection = self.selection.read().await.clone();
        let mcp = self.mcp_handle();
        let mcp_descriptions: BTreeMap<String, String> = mcp
            .tools
            .iter()
            .map(|t| (t.exposed_name.clone(), t.description.clone()))
            .collect();
        let snippets = self
            .tool_registry
            .tool_snippets(&selection.all_declared, &mcp_descriptions);
        let guidelines = self.tool_registry.tool_guidelines(&selection.all_declared);
        let cwd = self.cwd.read().await.clone();
        let mcp_section = self.mcp_section();
        let input = SystemPromptInput {
            cwd: &cwd,
            selected_tools: &selection.all_declared,
            tool_snippets: &snippets,
            tool_guidelines: &guidelines,
            resources: &resources.resources,
            model: Some(&model),
            mcp_section,
        };
        Ok(build_system_prompt(&input))
    }

    pub(crate) async fn ensure_system_message(&self) -> Result<(), String> {
        let session = self.session.lock().await;
        let context = session.build_session_context(None);
        if context
            .messages
            .iter()
            .any(|m| matches!(m, AgentMessage::System(_)))
        {
            return Ok(());
        }
        drop(session);
        let system = self.build_current_system_message().await?;
        let mut session = self.session.lock().await;
        session.append_message(&AgentMessage::System(system))?;
        Ok(())
    }

    /// Rebuild the current system prompt and write it into every stored system
    /// message slot: plain `System` message entries and the active compaction
    /// checkpoint's embedded `systemMessage`. Returns whether anything matched.
    pub(crate) async fn apply_current_system_message(&self) -> Result<bool, String> {
        let system = self.build_current_system_message().await?;
        let value = serde_json::to_value(AgentMessage::System(system))
            .map_err(|e| format!("serialize system prompt: {e}"))?;
        let mut session = self.session.lock().await;
        let mut changed = false;
        for entry in &mut session.entries {
            if entry.kind == "message" && matches!(entry.message(), Some(AgentMessage::System(_))) {
                if !entry
                    .fields
                    .get("message")
                    .is_some_and(|existing| system_message_value_equal(existing, &value))
                {
                    entry.fields.insert("message".into(), value.clone());
                    changed = true;
                }
            } else if entry.kind == "compaction"
                && entry.fields.contains_key("systemMessage")
                && !entry
                    .fields
                    .get("systemMessage")
                    .is_some_and(|existing| system_message_value_equal(existing, &value))
            {
                entry.fields.insert("systemMessage".into(), value.clone());
                changed = true;
            }
        }
        Ok(changed)
    }

    pub async fn refresh_system_message(&self) -> Result<(), String> {
        if self.apply_current_system_message().await? {
            self.session.lock().await.persist_snapshot()?;
        }
        Ok(())
    }

    pub async fn set_cwd(&self, path: &std::path::Path) -> Result<PathBuf, String> {
        let current = self.cwd.read().await.clone();
        let expanded = crate::config::expand_tilde(path);
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            current.join(expanded)
        };
        let normalized = crate::config::normalize_path(&candidate, &current);
        if !normalized.is_dir() {
            return Err(format!(
                "Working directory does not exist: {}",
                normalized.display()
            ));
        }
        let previous_header_cwd = {
            let session = self.session.lock().await;
            session.header.cwd.clone()
        };
        {
            let mut session = self.session.lock().await;
            session.set_cwd(&normalized)?;
        }
        *self.cwd.write().await = normalized.clone();
        {
            let mut resources = self.resources.lock().await;
            resources.options.cwd = normalized.clone();
            resources.reload();
        }
        let failed = match self.apply_current_system_message().await {
            Ok(_) => self.session.lock().await.persist_snapshot().err(),
            Err(err) => Some(err),
        };
        if let Some(err) = failed {
            {
                let mut session = self.session.lock().await;
                session.cwd = current.clone();
                session.header.cwd = previous_header_cwd;
            }
            *self.cwd.write().await = current.clone();
            {
                let mut resources = self.resources.lock().await;
                resources.options.cwd = current;
                resources.reload();
            }
            let _ = self.apply_current_system_message().await;
            return Err(err);
        }
        self.emit(SessionEvent::CwdChanged {
            cwd: normalized.to_string_lossy().to_string(),
        });
        Ok(normalized)
    }

    pub(crate) async fn execute_ask_user_tool(
        &self,
        tool_call_id: &str,
        args: Value,
        cancel: dipi_ai::CancelToken,
    ) -> ToolResult {
        let Some(question) = args
            .get("question")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|q| !q.is_empty())
        else {
            return ToolResult::error("Validation failed: question is required");
        };
        let mut options = Vec::new();
        if let Some(arr) = args.get("options").and_then(|v| v.as_array()) {
            for item in arr.iter().take(8) {
                let label = item
                    .as_str()
                    .or_else(|| item.get("label").and_then(|v| v.as_str()))
                    .or_else(|| item.get("text").and_then(|v| v.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(label) = label {
                    options.push(label.to_string());
                }
            }
        }
        let question = question.to_string();
        let question_id = tool_call_id.to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut pending = self.pending_question.lock().unwrap();
            if pending.is_some() {
                return ToolResult::error(
                    "Another question is already waiting for the user; wait for its answer or abort first",
                );
            }
            *pending = Some(PendingQuestion {
                question_id: question_id.clone(),
                sender: tx,
            });
        }
        self.emit(SessionEvent::QuestionAsked {
            question_id: question_id.clone(),
            question: question.clone(),
            options: options.clone(),
        });
        let answer_fut = std::pin::pin!(rx);
        let cancel_fut = std::pin::pin!(cancel.cancelled());
        let reply = match futures_util::future::select(answer_fut, cancel_fut).await {
            futures_util::future::Either::Left((reply, _)) => match reply {
                Ok(reply) => reply,
                Err(_) => QuestionReply::Cancelled,
            },
            futures_util::future::Either::Right(_) => QuestionReply::Cancelled,
        };
        {
            let mut pending = self.pending_question.lock().unwrap();
            if pending
                .as_ref()
                .is_some_and(|p| p.question_id == question_id)
            {
                *pending = None;
            }
        }
        match reply {
            QuestionReply::Answer(answer) => {
                self.emit(SessionEvent::QuestionAnswered {
                    question_id,
                    answer: Some(answer.clone()),
                    cancelled: false,
                });
                ToolResult::text(format!("User answered: {answer}"))
            }
            QuestionReply::Cancelled => {
                self.emit(SessionEvent::QuestionAnswered {
                    question_id,
                    answer: None,
                    cancelled: true,
                });
                ToolResult::error("Question cancelled by user")
            }
        }
    }

    pub async fn answer_question(
        &self,
        question_id: Option<&str>,
        answer: Option<&str>,
        cancelled: bool,
    ) -> Result<(), String> {
        let trimmed = answer.map(str::trim).filter(|s| !s.is_empty());
        if !cancelled && trimmed.is_none() {
            return Err("answer_question requires a non-empty answer or cancelled=true".into());
        }
        let reply = if cancelled {
            QuestionReply::Cancelled
        } else {
            QuestionReply::Answer(trimmed.unwrap().to_string())
        };
        let mut pending = self.pending_question.lock().unwrap();
        let Some(current) = pending.as_ref() else {
            return Err("No question is currently waiting for an answer".into());
        };
        if let Some(id) = question_id.filter(|id| !id.trim().is_empty())
            && current.question_id != id
        {
            return Err(format!("Question id mismatch: {id}"));
        }
        let pending = pending.take().expect("checked above");
        pending
            .sender
            .send(reply)
            .map_err(|_| "Question is no longer active".to_string())
    }

    pub(crate) async fn execute_cd_tool(&self, args: Value) -> ToolResult {
        let Some(path) = args
            .get("path")
            .or_else(|| args.get("cwd"))
            .and_then(|v| v.as_str())
        else {
            return ToolResult::error("Validation failed: path is required");
        };
        if path.trim().is_empty() {
            return ToolResult::error("Validation failed: path is required");
        }
        match self.set_cwd(std::path::Path::new(path)).await {
            Ok(cwd) => ToolResult::text(format!("Working directory changed to {}", cwd.display())),
            Err(e) => ToolResult::error(e),
        }
    }

    pub(crate) async fn execute_mcp_get_prompt_tool(
        &self,
        args: Value,
        cancel: dipi_ai::CancelToken,
    ) -> ToolResult {
        let server = args
            .get("server")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(server) = server else {
            return ToolResult::error("Validation failed: server is required");
        };
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(name) = name else {
            return ToolResult::error("Validation failed: name is required");
        };
        let args_text = match args.get("arguments") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(Value::Object(map)) => match serde_json::to_string(map) {
                Ok(s) => s,
                Err(e) => return ToolResult::error(format!("Invalid arguments: {e}")),
            },
            Some(_) => {
                return ToolResult::error(
                    "Validation failed: arguments must be a string or object",
                );
            }
        };
        match self
            .fetch_mcp_prompt(server, name, &args_text, Some(&cancel))
            .await
        {
            Ok(result) => {
                let (content, _path) = prompt_result_to_content(&result);
                ToolResult {
                    content,
                    details: Some(json!({})),
                    structured_content: None,
                    is_error: false,
                }
            }
            Err(e) => ToolResult::error(e),
        }
    }

    pub(crate) fn mcp_section(&self) -> Option<String> {
        let mcp = self.mcp_handle();
        if mcp.statuses.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        for status in mcp.statuses.values() {
            lines.extend(status.prompt_lines());
        }
        let prompt_lines = mcp.prompt_catalog_lines();
        if !prompt_lines.is_empty() {
            lines.push("Available MCP prompts (call mcp_get_prompt with server and name):".into());
            lines.extend(prompt_lines.into_iter().map(|line| format!("  {line}")));
        }
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\n"))
        }
    }

    pub(crate) async fn build_tool_definitions(&self) -> Vec<ToolDefinition> {
        let selection = self.selection.read().await.clone();
        let mcp = self.mcp_handle();
        let mut tools = Vec::new();
        for name in &selection.builtin_active {
            if let Some(def) = self.tool_registry.tool_definition(name) {
                tools.push(def);
            }
        }
        let mcp_defs = mcp.tool_definitions();
        for name in &selection.mcp_active {
            if let Some(def) = mcp_defs.iter().find(|d| &d.name == name) {
                tools.push(def.clone());
            }
        }
        tools
    }

    pub async fn run_bash(
        &self,
        command: &str,
        exclude_from_context: bool,
        id: Option<String>,
    ) -> Value {
        self.run_bash_with_cancel(command, exclude_from_context, id, None)
            .await
    }

    pub async fn run_bash_with_cancel(
        &self,
        command: &str,
        exclude_from_context: bool,
        id: Option<String>,
        cancel_token: Option<dipi_ai::CancelToken>,
    ) -> Value {
        let cancel = cancel_token.unwrap_or_default();
        let bash_key = format!(
            "{}:{}",
            id.clone().unwrap_or_default(),
            uuid::Uuid::new_v4()
        );
        self.bash_abort_tokens
            .lock()
            .unwrap()
            .insert(bash_key.clone(), cancel.clone());
        let session = self.session.lock().await;
        let starting_session_id = session.session_id.clone();
        let starting_session_file = session.session_file.clone();
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let ctx = ToolContext {
            cwd: session.cwd.clone(),
            session_id: Some(session.session_id.clone()),
            session_file: session.session_file.clone(),
            provider: Some(model.provider.clone()),
            model: Some(model.id.clone()),
            thinking_level: Some(thinking.as_str().to_string()),
            shell_path: self.settings.shell_path.clone(),
            shell_command_prefix: self.settings.shell_command_prefix.clone(),
            model_supports_images: model.supports_images(),
            session_control: self.session_control(),
            origin_chain: Vec::new(),
            origin_depth: 0,
            callback_hops: 0,
            active_request_id: self.current_origin().and_then(|o| o.request_id),
            tool_call_id: id.clone(),
        };
        drop(session);
        let last_for_update = Arc::new(StdMutex::new(String::new()));
        let id_for_update = id.clone();
        let event_bus = self.events.lock().unwrap().clone();
        let update_cb: UpdateCallback = Arc::new(move |partial: ToolResult| {
            let new_text = partial
                .content
                .iter()
                .filter_map(|b| b.as_text())
                .collect::<Vec<_>>()
                .join("\n");
            let mut prev = last_for_update.lock().unwrap();
            let delta = if new_text.starts_with(prev.as_str()) {
                new_text[prev.len()..].to_string()
            } else {
                new_text.clone()
            };
            *prev = new_text;
            if !delta.is_empty() {
                event_bus.emit(SessionEvent::BashExecutionUpdate {
                    id: id_for_update.clone(),
                    delta,
                });
            }
        });
        let result = self
            .tool_registry
            .execute(
                "bash",
                json!({"command": command}),
                &ctx,
                cancel.clone(),
                Some(update_cb),
            )
            .await;
        self.bash_abort_tokens.lock().unwrap().remove(&bash_key);
        let structured = result.structured_content.as_ref();
        let cancelled = structured
            .and_then(|v| v.get("cancelled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let timed_out = structured
            .and_then(|v| v.get("timed_out"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let exit_code = if cancelled || timed_out {
            None
        } else {
            structured
                .and_then(|v| v.get("exit_code"))
                .and_then(Value::as_i64)
                .map(|code| code as i32)
                .or(if result.is_error { Some(1) } else { Some(0) })
        };
        let raw_text = result
            .content
            .iter()
            .filter_map(|b| b.as_text())
            .collect::<Vec<_>>()
            .join("\n");
        let output = match structured
            .and_then(|v| v.get("rendered_output"))
            .and_then(Value::as_str)
        {
            Some("") => {
                if result.is_error {
                    raw_text
                } else {
                    "(no output)".to_string()
                }
            }
            Some(rendered) => rendered.to_string(),
            None => raw_text,
        };
        let details = result.details.clone().unwrap_or(Value::Null);
        let truncated = details
            .get("truncation")
            .and_then(|t| t.get("truncated"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let full_output_path = details
            .get("fullOutputPath")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let full_output_error = details
            .get("fullOutputError")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        // Persist BashExecutionMessage only into the session that started it.
        let mut session = self.session.lock().await;
        let same_session = session.session_id == starting_session_id
            && session.session_file == starting_session_file;
        let persist_error = if same_session {
            let bash_msg = AgentMessage::BashExecution(BashExecutionMessage {
                command: command.to_string(),
                output: output.clone(),
                exit_code,
                cancelled,
                truncated,
                full_output_path: full_output_path.clone(),
                full_output_error: full_output_error.clone(),
                exclude_from_context: if exclude_from_context {
                    Some(true)
                } else {
                    None
                },
                timestamp: now_ms(),
            });
            session.append_message(&bash_msg).err()
        } else {
            None
        };
        drop(session);
        if let Some(err) = &persist_error {
            self.emit_persistence_error(err).await;
        }
        let mut response = serde_json::Map::new();
        response.insert("output".into(), json!(output));
        response.insert(
            "exitCode".into(),
            match exit_code {
                Some(c) => json!(c),
                None => Value::Null,
            },
        );
        response.insert("cancelled".into(), json!(cancelled));
        response.insert("timedOut".into(), json!(timed_out));
        response.insert("truncated".into(), json!(truncated));
        if let Some(p) = full_output_path {
            response.insert("fullOutputPath".into(), json!(p));
        }
        if let Some(e) = full_output_error {
            response.insert("fullOutputError".into(), json!(e));
        }
        if let Some(e) = persist_error {
            response.insert("persistError".into(), json!(e));
        }
        Value::Object(response)
    }

    pub fn abort_bash(&self) {
        for token in self.bash_abort_tokens.lock().unwrap().values() {
            token.cancel();
        }
    }

    pub async fn reload_resources(&self) {
        {
            let mut resources = self.resources.lock().await;
            resources.reload();
        }
        let include_project = self.resources.lock().await.options.include_project;
        let cwd = self.cwd.read().await.clone();
        let agent_dir = self.paths.agent_dir.clone();
        let manager = if self.no_mcp {
            McpManager::default()
        } else {
            let loaded = dipi_mcp::load_mcp_config(&agent_dir, &cwd, include_project);
            let (servers, _) = dipi_mcp::resolve_servers(&loaded, &cwd, &BTreeMap::new());
            McpManager::connect_all(&servers).await
        };
        let old = {
            let mut slot = self.mcp.write().unwrap();
            std::mem::replace(&mut *slot, Arc::new(manager))
        };
        old.shutdown().await;
        let mcp_names: Vec<String> = self
            .mcp_handle()
            .tools
            .iter()
            .map(|t| t.exposed_name.clone())
            .collect();
        let selection = self.recompute_selection(&mcp_names);
        *self.selection.write().await = selection;
        if let Err(err) = self.refresh_system_message().await {
            self.emit_persistence_error(&err).await;
        }
    }

    pub fn recompute_selection(&self, mcp_tools: &[String]) -> ToolSelection {
        resolve_tool_selection(crate::tools_registry::ToolSelectionInput {
            settings: &self.settings,
            cli_tools: self.cli_tools.as_deref(),
            exclude_tools: self.exclude_tools.as_deref(),
            no_builtin_tools: self.no_builtin_tools,
            no_tools: self.no_tools,
            mcp_tools,
        })
    }
}
