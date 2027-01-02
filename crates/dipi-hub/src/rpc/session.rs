use super::params::*;
use super::*;

fn session_file_roots(
    agent_dir: &std::path::Path,
    custom: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let mut roots = vec![agent_dir.join("sessions")];
    if let Some(custom) = custom {
        roots.push(custom.to_path_buf());
    }
    roots
}

fn validated_live_session_file(file: &str, roots: &[PathBuf]) -> Result<String, String> {
    if file.is_empty() {
        return Ok(String::new());
    }
    let real = dipi_session::validate_session_file_path(std::path::Path::new(file), roots)?;
    Ok(real.to_string_lossy().into_owned())
}

async fn session_bash_response(
    hub: &Arc<Hub>,
    launch: &RpcLaunchContext,
    value: &Value,
    id: Option<Value>,
    cancel: Option<&dipi_ai::CancelToken>,
) -> Value {
    let command_name = "session_bash";
    let Some(sid) = as_str(value, "sessionId") else {
        return rewrite_response(
            modes::response_error(
                id,
                command_name,
                "session_bash requires sessionId".to_string(),
            ),
            command_name,
        );
    };
    let entry = match live_entry(hub, sid, launch).await {
        Ok(entry) => entry,
        Err(e) => return response_error(id, command_name, Some(&e.code), e.message),
    };
    let Some(command) = as_str(value, "command") else {
        return rewrite_response(
            modes::response_error(id, command_name, "bash requires command".to_string()),
            command_name,
        );
    };
    let exclude = as_bool(value, "excludeFromContext");
    let bash_id = id.as_ref().and_then(Value::as_str).map(str::to_string);
    let result = entry
        .session
        .run_bash_with_cancel(command, exclude, bash_id, cancel.cloned())
        .await;
    rewrite_response(response_success(id, "bash", Some(result)), command_name)
}

pub(crate) async fn handle(
    hub: &Arc<Hub>,
    requester: &Requester,
    launch: &RpcLaunchContext,
    id: Option<Value>,
    command: String,
    value: Value,
    cancel: Option<&dipi_ai::CancelToken>,
) -> Value {
    let err = |code: &str, message: String| -> Value {
        response_error(id.clone(), &command, Some(code), message)
    };
    let err_control = |e: ControlError| -> Value {
        response_error(id.clone(), &command, Some(&e.code), e.message)
    };
    let _ = (
        hub,
        requester,
        launch,
        &id,
        &command,
        &value,
        &err,
        &err_control,
    );
    match command.as_str() {
        "session_list" => {
            let filter = ListFilter {
                live_only: as_bool(&value, "liveOnly"),
                filter: as_str(&value, "filter").map(str::to_string),
                limit: as_u64(&value, "limit").map(|v| v as usize),
                offset: as_u64(&value, "offset").map(|v| v as usize),
            };
            match hub
                .list_sessions_internal(
                    requester,
                    filter,
                    launch.options.as_ref(),
                    launch.cwd.as_deref(),
                )
                .await
            {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_resolve" => {
            let query = match as_str(&value, "query") {
                Some(q) if !q.trim().is_empty() => q.trim(),
                _ => return err("invalid_argument", "session_resolve requires query".into()),
            };
            let (agent_dir, custom_session_dir, cwd) =
                hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
            let path = dipi_session::resolve_session_path(
                query,
                &agent_dir,
                custom_session_dir.as_deref(),
                &cwd,
            );
            response_success(
                id,
                &command,
                Some(json!({"path": path.map(|p| p.to_string_lossy().to_string())})),
            )
        }
        "session_create" => {
            let options = value.get("options").cloned().unwrap_or(Value::Null);
            let cwd_override = as_str(&value, "cwd").map(str::to_string);
            let base_options = launch.options.clone().unwrap_or_default();
            let mut merged_options =
                serde_json::to_value(&base_options).unwrap_or_else(|_| json!({}));
            if !options.is_null() {
                if !options.is_object() {
                    return err("invalid_argument", "options must be a JSON object".into());
                }
                dipi_core::config::deep_merge(&mut merged_options, &options);
            }
            let mut args = match serde_json::from_value::<CliArgs>(merged_options) {
                Ok(args) => args,
                Err(e) => return err("invalid_argument", format!("Invalid options: {e}")),
            };
            // Session selection belongs to this request only: connection launch
            // defaults must not make later "new session" requests reopen/fork an
            // old session, while explicit request options (used by attached TUI
            // startup) keep the embedded CLI selection semantics.
            let explicit = |key: &str| options.as_object().is_some_and(|obj| obj.contains_key(key));
            if !explicit("session") {
                args.session = None;
            }
            if !explicit("session_id") {
                args.session_id = None;
            }
            if !explicit("fork") {
                args.fork = None;
            }
            if !explicit("continue_session") {
                args.continue_session = false;
            }
            if !explicit("resume") {
                args.resume = false;
            }
            if !explicit("name") {
                args.name = None;
            }
            if !explicit("no_session") {
                args.no_session = false;
            }
            args.messages.clear();
            args.file_args.clear();
            if args.agent_dir.is_none() {
                args.agent_dir = hub.inner.config.default_agent_dir.clone();
            }
            let base_cwd = launch
                .cwd
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let cwd = match cwd_override.as_deref() {
                Some(raw) if !raw.trim().is_empty() => {
                    match Hub::resolve_working_dir(&base_cwd, raw) {
                        Ok(cwd) => cwd,
                        Err(e) => return err("invalid_argument", e),
                    }
                }
                _ => base_cwd,
            };
            match hub.build_entry(args, cwd.clone()).await {
                Ok((entry, state, diagnostics)) => {
                    let sid = state.get("sessionId").cloned().unwrap_or(Value::Null);
                    let _ = entry;
                    response_success(
                        id,
                        &command,
                        Some(json!({
                            "state": state,
                            "sessionId": sid,
                            "diagnostics": diagnostics,
                        })),
                    )
                }
                Err(e) => err("invalid_argument", e),
            }
        }
        "session_open" => {
            let query = as_str(&value, "sessionId")
                .or_else(|| as_str(&value, "sessionPath"))
                .or_else(|| as_str(&value, "query"))
                .unwrap_or("")
                .to_string();
            let mut options = launch.options.clone().unwrap_or_default();
            if options.agent_dir.is_none() {
                options.agent_dir = hub.inner.config.default_agent_dir.clone();
            }
            let base_cwd = launch
                .cwd
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let (_, custom_session_dir, _) = hub.launch_dirs(Some(&options), Some(&base_cwd));
            match hub
                .open_session_from_launch(&query, options, base_cwd, custom_session_dir)
                .await
            {
                Ok((entry, state, diagnostics)) => {
                    let sid = state.get("sessionId").cloned().unwrap_or(Value::Null);
                    if let Some(sid) = sid.as_str() {
                        hub.notify_control();
                        let _ = sid;
                    }
                    let _ = entry;
                    response_success(
                        id,
                        &command,
                        Some(json!({
                            "state": state,
                            "sessionId": sid,
                            "diagnostics": diagnostics,
                        })),
                    )
                }
                Err(e) => {
                    let code = if e.starts_with("Session not found") {
                        "session_not_found"
                    } else {
                        "invalid_argument"
                    };
                    err(code, e)
                }
            }
        }
        "session_delete" => {
            let target = [
                value.get("sessionId"),
                value.get("sessionPath"),
                value.get("path"),
            ]
            .into_iter()
            .find_map(|slot| {
                slot.and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();
            if target.trim().is_empty() {
                return err(
                    "invalid_argument",
                    "session_delete requires sessionId or sessionPath".into(),
                );
            }
            let (agent_dir, custom_session_dir, cwd) =
                hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
            let roots = session_file_roots(&agent_dir, custom_session_dir.as_deref());
            let mut live = match hub.find_live_unique(&target).await {
                Ok(live) => live,
                Err(e) => return err("invalid_argument", e),
            };
            if live.is_none()
                && let Ok(Some(path)) = dipi_session::resolve_session_path_unique(
                    &target,
                    &agent_dir,
                    custom_session_dir.as_deref(),
                    &cwd,
                )
            {
                live = match hub.find_live_unique(&path.to_string_lossy()).await {
                    Ok(live) => live,
                    Err(e) => return err("invalid_argument", e),
                };
            }
            if let Some((entry, state)) = live {
                let sid = state
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let raw_file = state
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let file = match validated_live_session_file(&raw_file, &roots) {
                    Ok(file) => file,
                    Err(e) => return err("invalid_argument", e),
                };
                if !file.is_empty() {
                    match std::fs::remove_file(&file) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            return err(
                                "storage_error",
                                format!("Cannot delete session file {file}: {e}"),
                            );
                        }
                    }
                }
                // Only mutate live session state (discard pending prompts and
                // abort active generation) after the file removal succeeded;
                // a storage failure must leave the session untouched.
                let _ = entry.session.clear_queue().await;
                let _ = entry.session.abort().await;
                let _ = entry.session.clear_queue().await;
                if !sid.is_empty() {
                    hub.delete_live_by_session(&sid).await;
                } else if !file.is_empty() {
                    hub.remove_live_by_file(&file).await;
                }
                return response_success(
                    id,
                    &command,
                    Some(json!({"path": file, "sessionId": sid})),
                );
            }
            let path = match dipi_session::resolve_session_path_unique(
                &target,
                &agent_dir,
                custom_session_dir.as_deref(),
                &cwd,
            ) {
                Ok(Some(path)) => path,
                Ok(None) => {
                    return err("session_not_found", format!("Session not found: {target}"));
                }
                Err(e) => return err("invalid_argument", e),
            };
            let real = match dipi_session::validate_session_file_path(&path, &roots) {
                Ok(real) => real,
                Err(e) => return err("invalid_argument", e),
            };
            let file = real.to_string_lossy().to_string();
            let session_id = dipi_session::parse_session_info(&real).map(|info| info.id);
            if let Err(e) = std::fs::remove_file(&real)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return err(
                    "storage_error",
                    format!("Cannot delete session file {file}: {e}"),
                );
            }
            hub.remove_live_by_file(&file).await;
            crate::engine::cleanup_session_control(
                hub.inner.as_ref(),
                session_id.as_deref().unwrap_or(""),
                Some(&file),
            )
            .await;
            response_success(id, &command, Some(json!({"path": file})))
        }
        "session_rename" | "session_set_workspace_name" | "session_set_cwd" => {
            let Some(sid) = as_str(&value, "sessionId") else {
                if command == "session_rename"
                    && let Some(path) = as_str(&value, "sessionPath")
                {
                    let name = as_str(&value, "name").unwrap_or("").trim();
                    if name.is_empty() {
                        return err("invalid_argument", "name is required".into());
                    }
                    let (agent_dir, custom_session_dir, cwd) =
                        hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
                    let roots = session_file_roots(&agent_dir, custom_session_dir.as_deref());
                    let base_cwd = launch.cwd.clone().unwrap_or_else(|| cwd.clone());
                    let candidate = std::path::Path::new(path);
                    let resolved_query = if candidate.is_absolute() {
                        candidate.to_path_buf()
                    } else {
                        base_cwd.join(candidate)
                    };
                    let resolved_query = resolved_query.to_string_lossy().into_owned();
                    let live = match hub.find_live_unique(&resolved_query).await {
                        Ok(live) => live,
                        Err(e) => return err("invalid_argument", e),
                    };
                    if let Some((entry, _)) = live {
                        let raw_file = entry.session.session_file().await.unwrap_or_default();
                        if let Err(e) = validated_live_session_file(&raw_file, &roots) {
                            return err("invalid_argument", e);
                        }
                        let res = entry.session.set_session_name(name).await;
                        return match res {
                            Ok(()) => response_success(
                                id,
                                &command,
                                Some(
                                    json!({"sessionId": entry.session.session_id().await, "path": path, "name": name}),
                                ),
                            ),
                            Err(e) => err("invalid_argument", e),
                        };
                    }
                    let real = match dipi_session::resolve_session_path_unique(
                        &resolved_query,
                        &agent_dir,
                        custom_session_dir.as_deref(),
                        &base_cwd,
                    ) {
                        Ok(Some(real)) => real,
                        Ok(None) => return err("invalid_argument", "sessionId is required".into()),
                        Err(e) => return err("invalid_argument", e),
                    };
                    let real = match dipi_session::validate_session_file_path(&real, &roots) {
                        Ok(real) => real,
                        Err(e) => return err("invalid_argument", e),
                    };
                    match dipi_session::SessionManager::open(
                        &real,
                        &agent_dir,
                        custom_session_dir.as_deref(),
                        true,
                    ) {
                        Ok(mut manager) => match manager.append_session_info(Some(name)) {
                            Ok(_) => {
                                return response_success(
                                    id,
                                    &command,
                                    Some(json!({
                                        "path": real.to_string_lossy(),
                                        "name": name,
                                    })),
                                );
                            }
                            Err(e) => return err("invalid_argument", e),
                        },
                        Err(e) => return err("invalid_argument", e),
                    }
                }
                return err("invalid_argument", "sessionId is required".into());
            };
            let entry = match live_entry(hub, sid, launch).await {
                Ok(entry) => entry,
                Err(e) => return err_control(e),
            };
            let (agent_dir, custom_session_dir, _) =
                hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
            let roots = session_file_roots(&agent_dir, custom_session_dir.as_deref());
            let raw_file = entry.session.session_file().await.unwrap_or_default();
            if !raw_file.is_empty()
                && let Err(e) = validated_live_session_file(&raw_file, &roots)
            {
                return err("invalid_argument", e);
            }
            match command.as_str() {
                "session_rename" => {
                    let name = as_str(&value, "name").unwrap_or("").trim().to_string();
                    if name.is_empty() {
                        return err("invalid_argument", "name is required".into());
                    }
                    match entry.session.set_session_name(&name).await {
                        Ok(()) => response_success(
                            id,
                            &command,
                            Some(json!({"sessionId": sid, "name": name})),
                        ),
                        Err(e) => err("invalid_argument", e),
                    }
                }
                "session_set_workspace_name" => {
                    let Some(raw) = value.get("name") else {
                        return err(
                            "invalid_argument",
                            "session_set_workspace_name requires name (string, null, or \"-\")"
                                .into(),
                        );
                    };
                    let name = match raw {
                        Value::Null => None,
                        Value::String(s) => {
                            let trimmed = s.trim();
                            (trimmed != "-" && !trimmed.is_empty()).then_some(trimmed)
                        }
                        _ => {
                            return err(
                                "invalid_argument",
                                "session_set_workspace_name name must be a string or null".into(),
                            );
                        }
                    };
                    match entry.session.set_workspace_name(name).await {
                        Ok(name) => response_success(
                            id,
                            &command,
                            Some(json!({"sessionId": sid, "workspaceName": name})),
                        ),
                        Err(e) => err("invalid_argument", e),
                    }
                }
                "session_set_cwd" => {
                    let Some(path) = as_str(&value, "cwd").or_else(|| as_str(&value, "path"))
                    else {
                        return err("invalid_argument", "session_set_cwd requires cwd".into());
                    };
                    match entry.session.set_cwd(std::path::Path::new(path)).await {
                        Ok(cwd) => response_success(
                            id,
                            &command,
                            Some(json!({"sessionId": sid, "cwd": cwd.to_string_lossy()})),
                        ),
                        Err(e) => err("invalid_argument", e),
                    }
                }
                _ => unreachable!(),
            }
        }
        "session_inspect" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(mut e) => {
                    if let Some(obj) = e.as_object_mut() {
                        obj.insert("id".into(), id.unwrap_or(Value::Null));
                        obj.insert("command".into(), json!(command));
                    }
                    return e;
                }
            };
            match hub
                .inspect(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                )
                .await
            {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_messages" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_messages requires sessionId".into(),
                    );
                }
            };
            let page = MessagePage {
                offset: as_u64(&value, "offset").map(|v| v as usize),
                limit: as_u64(&value, "limit").map(|v| v as usize),
                tail: as_bool(&value, "tail"),
            };
            match hub
                .messages(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    page,
                )
                .await
            {
                Ok(data) => response_success(id, &command, Some(data)),
                Err(e) => err_control(e),
            }
        }
        "session_send" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => return err("invalid_argument", "session_send requires sessionId".into()),
            };
            let Some(message) = as_str(&value, "message").map(str::to_string) else {
                return err("invalid_argument", "session_send requires message".into());
            };
            let mode = match as_str(&value, "mode").unwrap_or("auto") {
                "auto" => SendMode::Auto,
                "prompt" => SendMode::Prompt,
                "steer" => SendMode::Steer,
                "follow_up" | "followUp" | "queue" => SendMode::FollowUp,
                other => {
                    return err(
                        "invalid_argument",
                        format!("Invalid session_send mode: {other}"),
                    );
                }
            };
            if let Err(e) = dipi_client::presentation::attachments::validate_prompt_payload(
                &message,
                value.get("images"),
            ) {
                return err("payload_too_large", e);
            }
            let images = match json_image_attachments(&value) {
                Ok(images) => images,
                Err(e) => return err_control(e),
            };
            match hub
                .send(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    OutgoingMessage {
                        message,
                        images,
                        client_op_id: as_str(&value, "clientOpId").map(str::to_string),
                    },
                    mode,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_abort" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_abort requires sessionId".into(),
                    );
                }
            };
            let scope = match as_str(&value, "scope").unwrap_or("all") {
                "all" | "turn" | "compaction" | "bash" | "retry" => {
                    as_str(&value, "scope").unwrap_or("all")
                }
                other => return err("invalid_argument", format!("Invalid abort scope: {other}")),
            };
            let scope = match scope {
                "all" => AbortScope::All,
                "turn" => AbortScope::Turn,
                "compaction" => AbortScope::Compaction,
                "bash" => AbortScope::Bash,
                "retry" => AbortScope::Retry,
                _ => AbortScope::All,
            };
            match hub
                .abort(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    scope,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_queue" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_queue requires sessionId".into(),
                    );
                }
            };
            let action = match as_str(&value, "action") {
                Some("clear") => QueueAction::Clear {
                    kind: as_str(&value, "kind").unwrap_or("all").to_string(),
                },
                Some("cancel") => {
                    // `id` is reserved by the RPC envelope for request
                    // correlation, so queue items use `queueId` on the wire.
                    let Some(id) = as_str(&value, "queueId")
                        .or_else(|| as_str(&value, "itemId"))
                        .or_else(|| as_str(&value, "id").filter(|s| !s.is_empty()))
                    else {
                        return err(
                            "invalid_argument",
                            "session_queue cancel requires queueId".into(),
                        );
                    };
                    QueueAction::Cancel {
                        kind: as_str(&value, "kind").unwrap_or("follow_up").to_string(),
                        id: id.to_string(),
                    }
                }
                other => {
                    return err(
                        "invalid_argument",
                        format!(
                            "Invalid session_queue action: {}",
                            other.unwrap_or("missing")
                        ),
                    );
                }
            };
            match hub
                .queue(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    action,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_compact" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_compact requires sessionId".into(),
                    );
                }
            };
            let instructions = as_str(&value, "customInstructions")
                .or_else(|| as_str(&value, "instructions"))
                .map(str::to_string);
            match hub
                .compact(
                    requester,
                    &TargetSpec {
                        session_id: sid,
                        since_revision: None,
                        since_message_count: None,
                    },
                    instructions,
                )
                .await
            {
                Ok(receipt) => response_success(
                    id,
                    &command,
                    Some(serde_json::to_value(receipt).unwrap_or(Value::Null)),
                ),
                Err(e) => err_control(e),
            }
        }
        "session_answer_question" => {
            let sid = match require_session_id(&value) {
                Ok(sid) => sid,
                Err(_) => {
                    return err(
                        "invalid_argument",
                        "session_answer_question requires sessionId".into(),
                    );
                }
            };
            let entry = match live_entry(hub, &sid, launch).await {
                Ok(entry) => entry,
                Err(e) => return err_control(e),
            };
            local_command(&entry, "answer_question", value.clone(), &command, id).await
        }
        "session_models" => {
            per_session_local(hub, launch, &value, "get_available_models", &command, id).await
        }
        "session_set_model" => {
            per_session_local(hub, launch, &value, "set_model", &command, id).await
        }
        "session_cycle_model" => {
            per_session_local(hub, launch, &value, "cycle_model", &command, id).await
        }
        "session_thinking_levels" => {
            per_session_local(
                hub,
                launch,
                &value,
                "get_available_thinking_levels",
                &command,
                id,
            )
            .await
        }
        "session_set_thinking" => {
            let mut args = value.clone();
            if let Some(obj) = args.as_object_mut()
                && let Some(level) = obj.remove("level")
            {
                obj.insert("level".into(), level);
            }
            per_session_local(hub, launch, &args, "set_thinking_level", &command, id).await
        }
        "session_cycle_thinking" => {
            per_session_local(hub, launch, &value, "cycle_thinking_level", &command, id).await
        }
        "session_set_auto_compaction" => {
            per_session_local(hub, launch, &value, "set_auto_compaction", &command, id).await
        }
        "session_set_auto_retry" => {
            per_session_local(hub, launch, &value, "set_auto_retry", &command, id).await
        }
        "session_set_steering_mode" => {
            per_session_local(hub, launch, &value, "set_steering_mode", &command, id).await
        }
        "session_set_follow_up_mode" => {
            per_session_local(hub, launch, &value, "set_follow_up_mode", &command, id).await
        }
        "session_commands" => {
            per_session_local(hub, launch, &value, "get_commands", &command, id).await
        }
        "session_skills" => {
            per_session_local(hub, launch, &value, "get_skills", &command, id).await
        }
        "session_mcp" => per_session_local(hub, launch, &value, "get_mcp", &command, id).await,
        "session_mcp_prompt" => {
            per_session_local(hub, launch, &value, "get_mcp_prompt", &command, id).await
        }
        "session_reload_resources" => {
            per_session_local(hub, launch, &value, "reload_resources", &command, id).await
        }
        "session_bash" => session_bash_response(hub, launch, &value, id, cancel).await,
        "session_stats" => {
            per_session_local(hub, launch, &value, "get_session_stats", &command, id).await
        }
        "session_entries" => {
            per_session_local(hub, launch, &value, "get_entries", &command, id).await
        }
        "session_tree" => per_session_local(hub, launch, &value, "get_tree", &command, id).await,
        "session_fork_messages" => {
            per_session_local(hub, launch, &value, "get_fork_messages", &command, id).await
        }
        "session_last_assistant_text" => {
            per_session_local(hub, launch, &value, "get_last_assistant_text", &command, id).await
        }
        "session_export_html" => {
            per_session_local(hub, launch, &value, "export_html", &command, id).await
        }
        other => err("invalid_argument", format!("Unknown command: {other}")),
    }
}
