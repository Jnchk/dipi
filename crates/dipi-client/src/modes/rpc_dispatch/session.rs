use super::*;

pub(crate) async fn handle(
    session: &Arc<AgentSession>,
    id: Option<Value>,
    command: String,
    value: Value,
) -> Result<Value, Value> {
    let err = |msg: String| response_error(id.clone(), &command, msg);
    let _ = (&session, &id, &command, &value, &err);
    match command.as_str() {
        "new_session" => match session.new_session().await {
            Ok(()) => Ok(response_success(
                id,
                "new_session",
                Some(json!({"cancelled": false})),
            )),
            Err(e) => Err(err(e)),
        },
        "export_html" => {
            let output = as_string(&value, "outputPath").map(PathBuf::from);
            match session.export_html(output.as_deref()).await {
                Ok(path) => Ok(response_success(
                    id,
                    "export_html",
                    Some(json!({"path": path.to_string_lossy()})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "switch_session" => {
            let Some(path) = as_string(&value, "sessionPath") else {
                return Err(err("switch_session requires sessionPath".into()));
            };
            match session.switch_session(Path::new(&path)).await {
                Ok(()) => Ok(response_success(
                    id,
                    "switch_session",
                    Some(json!({"cancelled": false})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "fork" => {
            let Some(entry_id) = as_string(&value, "entryId") else {
                return Err(err("fork requires entryId".into()));
            };
            match session.fork(&entry_id).await {
                Ok((text, _path)) => Ok(response_success(
                    id,
                    "fork",
                    Some(json!({"text": text, "cancelled": false})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "clone" => match session.clone_session().await {
            Ok(_) => Ok(response_success(
                id,
                "clone",
                Some(json!({"cancelled": false})),
            )),
            Err(e) => Err(err(e)),
        },
        "get_fork_messages" => {
            let messages: Vec<Value> = session
                .get_fork_messages()
                .await
                .into_iter()
                .map(|(entry_id, text)| json!({"entryId": entry_id, "text": text}))
                .collect();
            Ok(response_success(
                id,
                "get_fork_messages",
                Some(json!({"messages": messages})),
            ))
        }
        "set_workspace_name" => {
            let Some(raw) = value.get("name") else {
                return Err(err(
                    "set_workspace_name requires name (string, null, or \"-\")".into(),
                ));
            };
            let name = match raw {
                Value::Null => None,
                Value::String(s) => {
                    let trimmed = s.trim();
                    (trimmed != "-" && !trimmed.is_empty()).then_some(trimmed)
                }
                _ => {
                    return Err(err(
                        "set_workspace_name name must be a string or null".into()
                    ));
                }
            };
            match session.set_workspace_name(name).await {
                Ok(name) => Ok(response_success(
                    id,
                    "set_workspace_name",
                    Some(json!({"workspaceName": name})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "set_session_name" => {
            let Some(name) = as_string(&value, "name") else {
                return Err(err("set_session_name requires name".into()));
            };
            match session.set_session_name(&name).await {
                Ok(()) => Ok(response_success(id, "set_session_name", None)),
                Err(e) => Err(err(e)),
            }
        }
        "get_skills" => {
            let skills = {
                let resources = session.resources.lock().await;
                resources.resources.skills.clone()
            };
            let list: Vec<Value> = skills
                .iter()
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "description": skill.description,
                        "filePath": skill.file_path.to_string_lossy(),
                    })
                })
                .collect();
            Ok(response_success(
                id,
                "get_skills",
                Some(json!({"skills": list})),
            ))
        }
        "get_mcp" => {
            let mcp = session.mcp_handle();
            let list: Vec<Value> = mcp
                .statuses
                .values()
                .map(|status| {
                    json!({
                        "name": status.name,
                        "transport": status.transport,
                        "toolCount": status.tool_count,
                        "connected": status.connected,
                        "error": status.error,
                    })
                })
                .collect();
            Ok(response_success(
                id,
                "get_mcp",
                Some(json!({"servers": list, "prompts": mcp.prompts_json()})),
            ))
        }
        "reload_resources" => {
            session.reload_resources().await;
            Ok(response_success(id, "reload_resources", None))
        }
        "list_sessions" => {
            let file = session.session_file().await;
            let dir = session
                .paths
                .session_dir
                .clone()
                .unwrap_or_else(|| session.paths.agent_dir.join("sessions"));
            let current_id = session.session_id().await;
            let current_streaming = session.is_streaming();
            let sessions = session_list_values(
                &dir,
                &current_id,
                file.as_deref().map(Path::new),
                current_streaming,
            );
            Ok(response_success(
                id,
                "list_sessions",
                Some(json!({"sessions": sessions})),
            ))
        }
        "resolve_session" => {
            let Some(query) = as_string(&value, "query") else {
                return Err(err("resolve_session requires query".into()));
            };
            let cwd = session.cwd().await;
            let path = dipi_session::resolve_session_path(
                &query,
                &session.paths.agent_dir,
                session.paths.session_dir.as_deref(),
                &cwd,
            );
            Ok(response_success(
                id,
                "resolve_session",
                Some(json!({
                    "path": path.map(|p| p.to_string_lossy().to_string())
                })),
            ))
        }
        "set_cwd" => {
            let Some(path) = as_string(&value, "cwd").or_else(|| as_string(&value, "path")) else {
                return Err(err("set_cwd requires cwd".into()));
            };
            match session.set_cwd(Path::new(&path)).await {
                Ok(cwd) => Ok(response_success(
                    id,
                    "set_cwd",
                    Some(json!({"cwd": cwd.to_string_lossy()})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "get_commands" => {
            let commands = session.get_commands().await;
            Ok(response_success(
                id,
                "get_commands",
                Some(json!({
                    "commands": commands,
                    "helpText": crate::presentation::command_list::help_text(),
                })),
            ))
        }
        other => Err(err(format!("Unknown command: {other}"))),
    }
}
