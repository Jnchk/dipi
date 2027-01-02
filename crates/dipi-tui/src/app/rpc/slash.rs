use super::*;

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
            "/help" | "/clear" | "/new" | "/cd" | "/cwd" | "/copy" | "/find" | "/find-next"
            | "/find-prev" | "/quit" | "/exit" | "/reconnect" | "/name" | "/rename"
            | "/workspace-name" => {
                self.slash_local_command(command, arg, rename_target);
            }
            "/sessions" | "/resume" | "/attach" | "/file" | "/detach" | "/delete" | "/compact" => {
                self.slash_session_command(command, arg);
            }
            "/models" | "/model" | "/thinking" | "/context" | "/session" | "/skills" | "/mcp"
            | "/reload" => {
                self.slash_status_command(command, arg);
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

    fn slash_local_command(&mut self, command: &str, arg: &str, rename_target: Option<PathBuf>) {
        match command {
            "/help" => {
                self.info(dipi_client::presentation::command_list::help_text(), "info");
            }
            "/clear" => {
                self.entries.clear();
                self.view_entry_indices.clear();
                for item in &self.view.items {
                    self.cleared_view_item_ids.insert(item.id.clone());
                }
                self.optimistic_pending.clear();
                self.optimistic_entry_indices.clear();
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
            "/reconnect" => {
                self.pending_reconnect = true;
                self.notify_action("Reconnecting …", "info");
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
            _ => {}
        }
    }

    fn slash_session_command(&mut self, command: &str, arg: &str) {
        match command {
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
                    let Some(idx) = num.checked_sub(1) else {
                        self.notify_action(format!("Invalid session number: {num}"), "error");
                        return;
                    };
                    self.session_choices.get(idx).map(|s| s.path.clone())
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
                        let Some(idx) = num.checked_sub(1) else {
                            self.notify_action(format!("Invalid session number: {num}"), "error");
                            return;
                        };
                        self.session_choices.get(idx).map(|s| s.path.clone())
                    } else if Path::new(arg).is_file() {
                        Some(PathBuf::from(arg))
                    } else {
                        match self.resolve_delete_target(arg) {
                            Ok(target) => target,
                            Err(err) => {
                                self.notify_action(err, "error");
                                return;
                            }
                        }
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
            "/compact" => {
                if !self.has_session() {
                    self.notify_action("Compaction requires an active session", "warning");
                    return;
                }
                let instructions = if arg.is_empty() {
                    None
                } else {
                    Some(arg.to_string())
                };
                self.dirty = true;
                self.spawn_session_bg(
                    "slash_compact",
                    "session_compact",
                    json!({"customInstructions": instructions}),
                    None,
                );
            }
            _ => {}
        }
    }

    pub(crate) fn resolve_delete_target(&self, arg: &str) -> Result<Option<PathBuf>, String> {
        if arg.is_empty() {
            return Ok(None);
        }
        let all = || {
            self.sidebar_sessions
                .iter()
                .chain(self.session_choices.iter())
        };
        if let Some(exact) = all().find(|s| s.id == arg || s.path.to_string_lossy() == arg) {
            return Ok(Some(exact.path.clone()));
        }
        let mut matches: Vec<PathBuf> = Vec::new();
        for s in all() {
            if s.id.starts_with(arg) && !matches.contains(&s.path) {
                matches.push(s.path.clone());
            }
        }
        match matches.len() {
            0 => Ok(None),
            1 => Ok(Some(matches.remove(0))),
            _ => Err(format!("Ambiguous session prefix: {arg}")),
        }
    }

    fn slash_status_command(&mut self, command: &str, arg: &str) {
        match command {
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
            _ => {}
        }
    }
}
