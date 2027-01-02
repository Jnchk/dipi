use super::*;

pub(crate) const NORMAL_REQUEST_QUEUE_CAPACITY: usize = 64;
pub(crate) const PER_CONNECTION_INFLIGHT: usize = 16;

pub(crate) struct ConnState {
    pub(crate) subscription_id: Option<u64>,
    pub(crate) view_entry: Option<Arc<HubSessionEntry>>,
    pub(crate) viewed_session_id: Option<String>,
    pub(crate) launch_options: Option<CliArgs>,
    pub(crate) launch_cwd: Option<PathBuf>,
}

pub(crate) struct ConnHandler {
    pub(crate) hub: Arc<Hub>,
    pub(crate) out: OutQueue,
    pub(crate) state: Arc<Mutex<ConnState>>,
    pub(crate) cancel: CancelToken,
    pub(crate) inflight: Arc<Semaphore>,
}

pub(crate) const SPAWNABLE_COMMANDS: &[&str] = &[
    "session_bash",
    "session_export_html",
    "session_inspect",
    "session_messages",
    "session_stats",
    "session_commands",
    "session_skills",
    "session_mcp",
    "session_models",
    "session_thinking_levels",
    "session_last_assistant_text",
    "session_entries",
    "session_tree",
    "session_fork_messages",
    "session_list_files",
    "session_search_files",
    "session_read_file",
    "session_read_attachment",
    "session_watch",
    "session_wait",
    "session_ask",
    "session_request",
];

pub(crate) fn is_control_command(command: &str) -> bool {
    matches!(
        command,
        "ping"
            | "session_abort"
            | "session_answer_question"
            | "session_queue"
            | "session_compact"
            | "session_view_request_snapshot"
            | "shutdown"
    )
}

impl ConnHandler {
    pub(crate) fn new(hub: Arc<Hub>, out: OutQueue, cancel: CancelToken) -> Self {
        Self {
            hub,
            out,
            state: Arc::new(Mutex::new(ConnState {
                subscription_id: None,
                view_entry: None,
                viewed_session_id: None,
                launch_options: None,
                launch_cwd: None,
            })),
            cancel,
            inflight: Arc::new(Semaphore::new(PER_CONNECTION_INFLIGHT)),
        }
    }

    pub(crate) fn detach(&self) {
        let (entry, sub_id) = {
            let mut state = self.state.lock().unwrap();
            state.viewed_session_id = None;
            (state.view_entry.take(), state.subscription_id.take())
        };
        if let (Some(entry), Some(id)) = (entry, sub_id) {
            entry.broadcaster.unsubscribe(id);
        }
    }

    pub(crate) fn launch_context(&self) -> RpcLaunchContext {
        let state = self.state.lock().unwrap();
        RpcLaunchContext {
            options: state.launch_options.clone(),
            cwd: state.launch_cwd.clone(),
        }
    }

    pub(crate) async fn send_rpc(&self, command: &str, started: Instant, response: Value) {
        let elapsed = started.elapsed();
        let success = response
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if elapsed >= Duration::from_millis(50) || !success {
            let bytes = serde_json::to_string(&response)
                .map(|v| v.len())
                .unwrap_or(0);
            dipi_client::debug_log::log_event(
                "serve",
                "rpc",
                json!({
                    "command": command,
                    "durationMs": elapsed.as_millis() as u64,
                    "success": success,
                    "bytes": bytes,
                }),
            );
        }
        let _ = self.out.send_high(response).await;
    }

    pub(crate) async fn switch_view(&self, entry: Arc<HubSessionEntry>) {
        let sid = entry.session.session_id().await;
        let same = {
            let state = self.state.lock().unwrap();
            state
                .view_entry
                .as_ref()
                .is_some_and(|previous| Arc::ptr_eq(previous, &entry))
        };
        if same {
            let mut state = self.state.lock().unwrap();
            state.viewed_session_id = Some(sid);
            if let Some(id) = state.subscription_id {
                entry.broadcaster.request_resync(id);
            }
            return;
        }
        let previous = {
            let mut state = self.state.lock().unwrap();
            let previous = state.view_entry.take();
            if let Some(id) = state.subscription_id.take()
                && let Some(previous_entry) = previous.as_ref()
            {
                previous_entry.broadcaster.unsubscribe(id);
            }
            previous
        };
        let _ = previous;
        let sink: Arc<dyn ViewSink> = Arc::new(self.out.clone());
        let sub_id = self.hub.subscribe_broadcaster(&entry, sink);
        let mut state = self.state.lock().unwrap();
        state.subscription_id = Some(sub_id);
        state.view_entry = Some(entry);
        state.viewed_session_id = Some(sid);
    }

    pub(crate) async fn spawn_worker(&self, command: String, value: Value, started: Instant) {
        let launch = self.launch_context();
        let session_id = value
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let entry_exists = self.hub.resolve_live(&session_id).await.is_some();
        if command == "session_bash" && !entry_exists {
            let response = match self.hub.resolve_live(&session_id).await {
                Some(_) => {
                    response_error(value.get("id").cloned(), &command, "Session is not live")
                }
                None => response_error(
                    value.get("id").cloned(),
                    &command,
                    format!("Session not found: {session_id}"),
                ),
            };
            self.send_rpc(&command, started, response).await;
            return;
        }
        let not_busy = {
            let local = self.inflight.clone().try_acquire_owned();
            let global = self.hub.inner.global_inflight.clone().try_acquire_owned();
            match (local, global) {
                (Ok(local), Ok(global)) => Some((local, global)),
                _ => None,
            }
        };
        let Some((local_permit, global_permit)) = not_busy else {
            dipi_client::debug_log::log_event(
                "serve",
                "worker_rejected",
                json!({"command": command, "reason": "connection or global worker pool busy"}),
            );
            self.send_rpc(
                &command,
                started,
                response_error(
                    value.get("id").cloned(),
                    &command,
                    "Server busy: too many concurrent requests",
                ),
            )
            .await;
            return;
        };
        let out = self.out.clone();
        let cancel = self.cancel.clone();
        let worker_cancel = cancel.clone();
        let hub = self.hub.clone();
        let command_for_task = command.clone();
        let id = value.get("id").cloned();
        tokio::spawn(async move {
            let mut cancel_fut = Box::pin(cancel.cancelled());
            let mut work = Box::pin(hub_rpc_with_cancel(
                &hub,
                &launch,
                value,
                Some(worker_cancel),
            ));
            let result = match futures_util::future::select(work.as_mut(), cancel_fut.as_mut())
                .await
            {
                futures_util::future::Either::Left((result, _)) => result,
                futures_util::future::Either::Right((_, _)) => {
                    if matches!(
                        command_for_task.as_str(),
                        "session_bash" | "session_wait" | "session_ask"
                    ) {
                        // These commands received the connection cancel token;
                        // wait briefly so they finish cancellation cleanup
                        // (bash process kill, wait terminal state, ephemeral ask
                        // request cancellation) before the worker exits.
                        match tokio::time::timeout(Duration::from_secs(5), work.as_mut()).await {
                            Ok(result) => result,
                            Err(_) => return,
                        }
                    } else {
                        return;
                    }
                }
            };
            let response = result;
            let elapsed = started.elapsed();
            let success = response
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if elapsed >= Duration::from_millis(50) || !success {
                let bytes = serde_json::to_string(&response)
                    .map(|v| v.len())
                    .unwrap_or(0);
                dipi_client::debug_log::log_event(
                    "serve",
                    "rpc",
                    json!({
                        "command": command_for_task,
                        "durationMs": elapsed.as_millis() as u64,
                        "success": success,
                        "bytes": bytes,
                    }),
                );
            }
            let _ = out.send_high(response).await;
            let _ = id;
            drop(local_permit);
            drop(global_permit);
        });
    }

    pub(crate) async fn handle_control(&self, command: &str, value: Value) {
        let id = value.get("id").cloned();
        let started = Instant::now();
        match command {
            "ping" => {
                self.send_rpc(
                    command,
                    started,
                    response_success(id, "ping", Some(json!({"pong": true}))),
                )
                .await;
            }
            "session_view_request_snapshot" => {
                let sid = value.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let (entry, sub_id, viewed) = {
                    let state = self.state.lock().unwrap();
                    (
                        state.view_entry.clone(),
                        state.subscription_id,
                        state.viewed_session_id.clone(),
                    )
                };
                let entry_sid = match &entry {
                    Some(e) => Some(e.session.session_id().await),
                    None => None,
                };
                let matches = viewed.as_deref() == Some(sid) || entry_sid.as_deref() == Some(sid);
                if let (Some(entry), Some(sub_id), true) = (entry, sub_id, matches) {
                    entry.broadcaster.request_resync(sub_id);
                    self.send_rpc(command, started, response_success(id, command, None))
                        .await;
                } else {
                    self.send_rpc(
                        command,
                        started,
                        response_error_with_code(
                            id,
                            command,
                            "session_not_live",
                            "Session is not subscribed",
                        ),
                    )
                    .await;
                }
            }
            "session_view_unsubscribe" => {
                self.detach();
                self.send_rpc(command, started, response_success(id, command, None))
                    .await;
            }
            "shutdown" => {
                dipi_client::debug_log::log_event("serve", "shutdown_requested", json!({}));
                self.send_rpc(command, started, response_success(id, "shutdown", None))
                    .await;
                self.out.wait_drained(Duration::from_millis(1000)).await;
                self.hub.shutdown();
                self.hub.notify_control();
            }
            _ => {
                let launch = self.launch_context();
                let response = hub_rpc(&self.hub, &launch, value).await;
                self.send_rpc(command, started, response).await;
            }
        }
    }

    pub(crate) async fn dispatch_request(&self, value: Value) {
        let id = value.get("id").cloned();
        let started = Instant::now();
        let Some(command) = value
            .get("type")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            self.send_rpc(
                "parse",
                started,
                response_error(id, "parse", "Missing command type"),
            )
            .await;
            return;
        };
        match command.as_str() {
            "init_client" => {
                let options = value.get("options").cloned().unwrap_or(Value::Null);
                let args: CliArgs = if options.is_null() {
                    CliArgs::default()
                } else {
                    match serde_json::from_value(options) {
                        Ok(args) => args,
                        Err(e) => {
                            self.send_rpc(
                                &command,
                                started,
                                response_error(id, "init_client", format!("Invalid options: {e}")),
                            )
                            .await;
                            return;
                        }
                    }
                };
                let cwd = value
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let process_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                let cwd_path = if cwd.is_empty() {
                    dipi_core::config::normalize_path(&process_cwd, &process_cwd)
                } else {
                    dipi_core::config::normalize_path(Path::new(&cwd), &process_cwd)
                };
                {
                    let mut state = self.state.lock().unwrap();
                    state.launch_options = Some(args);
                    state.launch_cwd = Some(cwd_path.clone());
                }
                self.send_rpc(
                    &command,
                    started,
                    response_success(
                        id,
                        "init_client",
                        Some(json!({"cwd": cwd_path.to_string_lossy()})),
                    ),
                )
                .await;
            }
            "session_view_subscribe" => {
                let sid = value
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match self.hub.resolve_live(&sid).await {
                    Some((entry, _)) => {
                        self.switch_view(entry).await;
                        self.send_rpc(
                            &command,
                            started,
                            response_success(id, &command, Some(json!({"sessionId": sid}))),
                        )
                        .await;
                    }
                    None => {
                        let launch = self.launch_context();
                        let (agent_dir, custom, cwd) = self
                            .hub
                            .launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
                        let exists = dipi_session::resolve_session_path(
                            &sid,
                            &agent_dir,
                            custom.as_deref(),
                            &cwd,
                        )
                        .is_some();
                        let response = if exists {
                            response_error_with_code(
                                id,
                                &command,
                                "session_not_live",
                                format!("Session is not live: {sid}; call session_open first"),
                            )
                        } else {
                            response_error_with_code(
                                id,
                                &command,
                                "session_not_found",
                                format!("Session not found: {sid}"),
                            )
                        };
                        self.send_rpc(&command, started, response).await;
                    }
                }
            }
            "session_view_unsubscribe" => {
                self.detach();
                self.send_rpc(&command, started, response_success(id, &command, None))
                    .await;
            }
            "session_delete" => {
                let target = value
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        value
                            .get("sessionPath")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .or_else(|| {
                        value
                            .get("path")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("")
                    .to_string();
                let (viewed_sid, view_entry) = {
                    let state = self.state.lock().unwrap();
                    (state.viewed_session_id.clone(), state.view_entry.clone())
                };
                let viewed_file = match &view_entry {
                    Some(entry) => entry.session.session_file().await.unwrap_or_default(),
                    None => String::new(),
                };
                let launch = self.launch_context();
                let (agent_dir, custom_session_dir, launch_cwd) = self
                    .hub
                    .launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
                let resolved_target = dipi_session::resolve_session_path_unique(
                    &target,
                    &agent_dir,
                    custom_session_dir.as_deref(),
                    &launch_cwd,
                )
                .ok()
                .flatten();
                let target_canonical = resolved_target
                    .as_deref()
                    .and_then(|p| std::fs::canonicalize(p).ok())
                    .or_else(|| std::fs::canonicalize(&target).ok());
                let viewed_canonical = if viewed_file.is_empty() {
                    None
                } else {
                    std::fs::canonicalize(&viewed_file).ok()
                };
                // Match the same session-id prefix semantics as Hub::find_live_unique
                // so a unique prefix cannot bypass the viewed-session guard.
                let is_viewed = viewed_sid.as_deref().is_some_and(|sid| {
                    !target.is_empty() && (sid == target || sid.starts_with(&target))
                }) || (!viewed_file.is_empty()
                    && (viewed_file == target
                        || (viewed_canonical.is_some() && viewed_canonical == target_canonical)));
                if is_viewed {
                    self.send_rpc(
                        &command,
                        started,
                        response_error_with_code(
                            id,
                            &command,
                            "invalid_argument",
                            "Cannot delete the session currently viewed by this connection; switch view or create a new session first",
                        ),
                    )
                    .await;
                } else {
                    let launch = self.launch_context();
                    let response = hub_rpc(&self.hub, &launch, value).await;
                    self.send_rpc(&command, started, response).await;
                }
            }
            other => {
                if SPAWNABLE_COMMANDS.contains(&other) {
                    self.spawn_worker(command, value, started).await;
                } else {
                    let launch = self.launch_context();
                    let response = hub_rpc(&self.hub, &launch, value).await;
                    self.send_rpc(&command, started, response).await;
                }
            }
        }
    }
}

pub(crate) async fn route_connection_value(
    handler: &Arc<ConnHandler>,
    normal_tx: &mpsc::Sender<Value>,
    value: Value,
) {
    let command = value
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if command.is_empty() {
        let id = value.get("id").cloned();
        let started = Instant::now();
        handler
            .send_rpc(
                "parse",
                started,
                response_error(id, "parse", "Missing command type"),
            )
            .await;
        return;
    }
    if is_control_command(&command) {
        handler.handle_control(&command, value).await;
        return;
    }
    match normal_tx.try_send(value) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(value)) => {
            let id = value.get("id").cloned();
            let started = Instant::now();
            dipi_client::debug_log::log_event(
                "serve",
                "request_queue_full",
                json!({"command": command}),
            );
            handler
                .send_rpc(
                    &command,
                    started,
                    response_error(id, &command, "Server busy: request queue full"),
                )
                .await;
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {}
    }
}

pub(crate) fn link_shutdown(
    shutdown: &CancelToken,
    cancel: &CancelToken,
) -> tokio::task::JoinHandle<()> {
    let shutdown = shutdown.clone();
    let cancel = cancel.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown.cancelled() => cancel.cancel(),
            _ = cancel.cancelled() => {}
        }
    })
}

pub(crate) async fn run_local_connection<S>(stream: S, hub: Arc<Hub>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let cancel = CancelToken::new();
    let shutdown_bridge = link_shutdown(&hub.inner.shutdown, &cancel);
    let (out, mut high_rx, mut bulk_rx) = OutQueue::new(cancel.clone());
    let writer_out = out.clone();
    let writer_cancel = cancel.clone();
    let writer = tokio::spawn(async move {
        let cancel_fut = writer_cancel.cancelled();
        futures_util::pin_mut!(cancel_fut);
        loop {
            let high_fut = high_rx.recv();
            futures_util::pin_mut!(high_fut);
            let bulk_fut = bulk_rx.recv();
            futures_util::pin_mut!(bulk_fut);
            let frames = futures_util::future::select(high_fut, bulk_fut);
            futures_util::pin_mut!(frames);
            let picked = futures_util::future::select(cancel_fut.as_mut(), frames).await;
            let frame = match picked {
                futures_util::future::Either::Left(_) => break,
                futures_util::future::Either::Right((
                    futures_util::future::Either::Left((Some(frame), _)),
                    _,
                )) => frame,
                futures_util::future::Either::Right((
                    futures_util::future::Either::Right((Some(frame), _)),
                    _,
                )) => frame,
                _ => break,
            };
            let ok = write_half.write_all(frame.line.as_bytes()).await.is_ok()
                && write_half.write_all(b"\n").await.is_ok()
                && write_half.flush().await.is_ok();
            writer_out.frame_done();
            if !ok {
                writer_out.close();
                break;
            }
        }
    });
    let handler = Arc::new(ConnHandler::new(hub, out, cancel.clone()));
    let (normal_tx, mut normal_rx) = mpsc::channel::<Value>(NORMAL_REQUEST_QUEUE_CAPACITY);
    let dispatcher = {
        let handler = handler.clone();
        tokio::spawn(async move {
            while let Some(value) = normal_rx.recv().await {
                if handler.cancel.is_cancelled() {
                    break;
                }
                handler.dispatch_request(value).await;
            }
        })
    };
    let mut reader = BufReader::new(read_half);
    let mut line: Vec<u8> = Vec::new();
    let mut report_oversize = false;
    let read_cancel = cancel.clone();
    let cancel_fut = read_cancel.cancelled();
    futures_util::pin_mut!(cancel_fut);
    loop {
        let read_outcome = {
            let read_fut = read_bounded_line(&mut reader, &mut line, MAX_WIRE_FRAME_BYTES);
            futures_util::pin_mut!(read_fut);
            match futures_util::future::select(read_fut, cancel_fut.as_mut()).await {
                futures_util::future::Either::Right(_) => None,
                futures_util::future::Either::Left((result, _)) => Some(result),
            }
        };
        match read_outcome {
            None => break,
            Some(Ok(0) | Err(BoundedLineError::Io(_))) => break,
            Some(Err(BoundedLineError::TooLarge { limit })) => {
                dipi_client::debug_log::log_event(
                    "serve",
                    "frame_too_large",
                    json!({"limit": limit, "transport": "local"}),
                );
                report_oversize = true;
                break;
            }
            Some(Ok(_)) => {}
        }
        let trimmed_bytes = {
            let mut end = line.len();
            while end > 0 && line[end - 1].is_ascii_whitespace() {
                end -= 1;
            }
            let mut start = 0;
            while start < end && line[start].is_ascii_whitespace() {
                start += 1;
            }
            &line[start..end]
        };
        if trimmed_bytes.is_empty() {
            continue;
        }
        let Ok(trimmed) = std::str::from_utf8(trimmed_bytes) else {
            let response = response_error(None, "parse", "Failed to parse request: invalid UTF-8");
            let _ = handler.out.send_high(response).await;
            continue;
        };
        match serde_json::from_str::<Value>(trimmed) {
            Ok(value) => route_connection_value(&handler, &normal_tx, value).await,
            Err(e) => {
                let response =
                    response_error(None, "parse", format!("Failed to parse request: {e}"));
                let _ = handler.out.send_high(response).await;
            }
        }
    }
    if report_oversize {
        let _ = handler
            .out
            .send_high(response_error(
                None,
                "parse",
                format!("Frame too large (limit {MAX_WIRE_FRAME_BYTES} bytes)"),
            ))
            .await;
        handler.out.wait_drained(Duration::from_millis(300)).await;
    }
    handler.out.close();
    handler.detach();
    drop(normal_tx);
    dispatcher.abort();
    let mut writer = writer;
    if tokio::time::timeout(Duration::from_millis(500), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
    shutdown_bridge.abort();
}

#[cfg(test)]
mod control_command_tests {
    use super::*;

    #[test]
    fn view_unsubscribe_runs_on_orderered_normal_dispatcher() {
        assert!(!is_control_command("session_view_unsubscribe"));
        assert!(is_control_command("session_view_request_snapshot"));
        assert!(is_control_command("session_abort"));
    }
}

#[cfg(test)]
mod eleventh_local_utf8_tests {
    use super::*;

    #[tokio::test]
    async fn invalid_utf8_local_frame_returns_parse_error_without_corrupting_request() {
        let root = tempfile::tempdir().unwrap();
        let hub = Hub::new(dipi_hub::HubConfig {
            default_agent_dir: Some(root.path().join("agent")),
            ..Default::default()
        })
        .await
        .unwrap();
        let (mut client, server) = tokio::io::duplex(4096);
        let hub_server = hub.clone();
        let task = tokio::spawn(async move { run_local_connection(server, hub_server).await });
        client
            .write_all(b"{\"type\":\"ping\",\"id\":1,\"x\":\"\xff\"}\n")
            .await
            .unwrap();
        let mut reader = BufReader::new(&mut client);
        let mut line = String::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(read > 0, "expected parse error response");
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["success"], false);
        assert!(
            value["error"].as_str().unwrap().contains("UTF-8"),
            "{value}"
        );
        drop(client);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), task).await;
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod eleventh_init_cwd_tests {
    use super::*;

    #[tokio::test]
    async fn init_client_normalizes_relative_cwd_once() {
        let root = tempfile::tempdir().unwrap();
        let hub = Hub::new(dipi_hub::HubConfig {
            default_agent_dir: Some(root.path().join("agent")),
            ..Default::default()
        })
        .await
        .unwrap();
        let (mut client, server) = tokio::io::duplex(4096);
        let hub_server = hub.clone();
        let task = tokio::spawn(async move { run_local_connection(server, hub_server).await });
        client
            .write_all(b"{\"type\":\"init_client\",\"options\":{},\"cwd\":\"work/proj\"}\n")
            .await
            .unwrap();
        let mut reader = BufReader::new(&mut client);
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
        )
        .await
        .unwrap()
        .unwrap();
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        let returned = value["data"]["cwd"].as_str().unwrap();
        let expected = dipi_core::config::normalize_path(
            Path::new("work/proj"),
            &std::env::current_dir().unwrap(),
        );
        assert_eq!(PathBuf::from(returned), expected);
        assert!(!returned.ends_with("work/proj/work/proj"), "{returned}");
        drop(client);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), task).await;
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}
