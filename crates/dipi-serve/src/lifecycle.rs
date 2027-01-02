use super::*;

pub(crate) const MAX_LOCAL_CONNECTIONS: usize = 128;

pub(crate) fn try_acquire_local_connection(
    limiter: &Arc<Semaphore>,
) -> Option<OwnedSemaphorePermit> {
    limiter.clone().try_acquire_owned().ok()
}

pub(crate) fn idle_session_ttl() -> Duration {
    let secs = std::env::var("DIPI_IDLE_SESSION_TTL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(120);
    Duration::from_secs(secs.max(1))
}

pub(crate) fn prune_interval() -> Duration {
    let ms = std::env::var("DIPI_PRUNE_INTERVAL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(30_000);
    Duration::from_millis(ms.max(50))
}

pub(crate) fn parse_control_socket(args: &[String]) -> Result<PathBuf, String> {
    let mut socket = backend::default_socket_path();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--socket" => {
                if i + 1 >= args.len() {
                    return Err("--socket requires a value".into());
                }
                i += 1;
                socket = PathBuf::from(&args[i]);
            }
            "--help" | "-h" => return Err(String::new()),
            other => return Err(format!("unknown option: {other}")),
        }
        i += 1;
    }
    Ok(socket)
}

pub(crate) async fn serve_status(args: &[String]) -> i32 {
    let socket = match parse_control_socket(args) {
        Ok(socket) => socket,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("Error: {e}");
            }
            return if e.is_empty() { 0 } else { 1 };
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let init = match tokio::time::timeout(
        Duration::from_secs(3),
        backend::connect_remote_unattached(&CliArgs::default(), &cwd, &socket),
    )
    .await
    {
        Ok(Ok(init)) => init,
        _ => {
            eprintln!("dipi serve is not running at {}", socket.display());
            return 1;
        }
    };
    match init
        .backend
        .request("session_list", json!({"liveOnly": true, "limit": 500}))
        .await
    {
        Ok(data) => {
            let sessions = data
                .get("sessions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            println!("dipi serve: running at {}", socket.display());
            println!("live sessions: {}", sessions.len());
            for session in sessions {
                let id = session
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                let file = session
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let streaming = session
                    .get("isStreaming")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let messages = session
                    .get("messageCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                println!(
                    "  {id} {} {messages} msgs {}",
                    if streaming { "[streaming]" } else { "[idle]" },
                    file
                );
            }
            0
        }
        Err(e) => {
            eprintln!(
                "dipi serve status failed: {}",
                dipi_ai::redact::redact_sensitive(&e)
            );
            1
        }
    }
}

pub(crate) async fn serve_stop(args: &[String]) -> i32 {
    let socket = match parse_control_socket(args) {
        Ok(socket) => socket,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("Error: {e}");
            }
            return if e.is_empty() { 0 } else { 1 };
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let init = match tokio::time::timeout(
        Duration::from_secs(3),
        backend::connect_remote_unattached(&CliArgs::default(), &cwd, &socket),
    )
    .await
    {
        Ok(Ok(init)) => init,
        _ => {
            eprintln!("dipi serve is not running at {}", socket.display());
            return 1;
        }
    };
    match init.backend.request("shutdown", Value::Null).await {
        Ok(_) => {
            println!("Stopped dipi serve at {}", socket.display());
            0
        }
        Err(e) => {
            eprintln!(
                "dipi serve stop failed: {}",
                dipi_ai::redact::redact_sensitive(&e)
            );
            1
        }
    }
}

pub(crate) async fn shutdown_hub_sessions(hub: &Arc<Hub>) {
    hub.shutdown();
    let entries = hub.inner.entries.lock().unwrap().clone();
    for entry in &entries {
        let _ = entry.session.clear_queue().await;
    }
    for entry in &entries {
        entry.session.signal_abort();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let busy = entries.iter().any(|entry| {
            entry.session.is_streaming() || entry.session.is_compacting.load(Ordering::SeqCst)
        });
        if !busy || tokio::time::Instant::now() >= deadline {
            break;
        }
        for entry in &entries {
            if entry.session.is_streaming() {
                let _ = entry.session.clear_queue().await;
                entry.session.signal_abort();
            }
            if entry.session.is_compacting.load(Ordering::SeqCst) {
                entry.session.signal_compaction_abort();
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn http_accept_loop(
    listener: TcpListener,
    hub: Arc<Hub>,
    token: String,
    auth: Arc<AuthState>,
) {
    let shutdown = hub.inner.shutdown.clone();
    let limiter = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
    loop {
        let accepted = tokio::select! {
            _ = shutdown.cancelled() => break,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, _peer)) => {
                let Ok(permit) = limiter.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let hub = hub.clone();
                let token = token.clone();
                let auth = auth.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_http_connection(stream, hub, token, auth).await;
                });
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
}

fn cleanup_failed_serve_startup(hub: &Arc<Hub>, socket: &Path) {
    hub.shutdown();
    hub.release_store_lock();
    #[cfg(unix)]
    if !local_ipc::is_pipe_endpoint(socket) {
        let _ = std::fs::remove_file(socket);
    }
    #[cfg(not(unix))]
    let _ = socket;
}

pub(crate) fn resolve_serve_agent_dir(explicit: Option<&Path>) -> PathBuf {
    explicit
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| dipi_core::config::env_path("DIPI_AGENT_DIR"))
        .unwrap_or_else(dipi_core::config::default_agent_dir)
}

pub async fn run_serve(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("status") {
        return serve_status(&args[1..]).await;
    }
    if args.first().map(String::as_str) == Some("stop") {
        return serve_stop(&args[1..]).await;
    }
    let opts = match parse_serve_options(args) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("Error: {}", dipi_ai::redact::redact_sensitive(&e));
            return 1;
        }
    };
    if opts.help {
        println!("{}", serve_help());
        return 0;
    }
    let effective_agent_dir = resolve_serve_agent_dir(opts.agent_dir.as_deref());
    let debug_agent_dir = effective_agent_dir.clone();
    dipi_client::debug_log::init_global(Some(&debug_agent_dir), opts.verbose);
    dipi_client::debug_log::log_event(
        "serve",
        "starting",
        json!({
            "socket": opts.socket.to_string_lossy(),
            "http_enabled": opts.http.is_some(),
            "agent_dir": debug_agent_dir.to_string_lossy(),
        }),
    );

    let socket = opts.socket.clone();
    if !local_ipc::is_pipe_endpoint(&socket)
        && let Some(parent) = socket.parent()
        && let Err(e) = ensure_private_parent_dir(parent)
    {
        eprintln!(
            "Error: cannot create socket directory {}: {e}",
            parent.display()
        );
        return 1;
    }
    if local_ipc::try_connect_local(&socket, Duration::from_millis(500))
        .await
        .is_some()
    {
        eprintln!("dipi serve is already running at {}", socket.display());
        return 0;
    }
    dipi_hub::set_debug_logger(Arc::new(|event, fields| {
        dipi_client::debug_log::log_event("session_control", event, fields);
    }));
    let cwd_for_policy = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let policy_agent_dir = effective_agent_dir.clone();
    let (serve_settings, _) =
        dipi_core::config::load_settings(&policy_agent_dir, &cwd_for_policy, true);
    let policy = serve_settings
        .extra
        .get("sessionControl")
        .cloned()
        .and_then(|v| serde_json::from_value::<dipi_hub::SessionControlPolicy>(v).ok())
        .unwrap_or_default();
    let hub = match HubBuilder::new()
        .agent_dir(Some(effective_agent_dir.clone()))
        .policy(policy)
        .build()
        .await
    {
        Ok(hub) => hub,
        Err(e) => {
            eprintln!(
                "Error: cannot initialize session hub: {}",
                dipi_ai::redact::redact_sensitive(&e.message)
            );
            return 1;
        }
    };

    #[cfg(unix)]
    if socket.exists() {
        let _ = std::fs::remove_file(&socket);
    }
    let mut local_listener = match backend::bind_local_listener(&socket) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("Error: cannot bind {}: {e}", socket.display());
            hub.shutdown();
            hub.release_store_lock();
            return 1;
        }
    };
    set_private_permissions(&socket, 0o600);
    let http_token = if let Some(addr) = &opts.http {
        let token = match resolve_http_token(opts.token.clone(), &socket) {
            Ok(token) => token,
            Err(e) => {
                eprintln!(
                    "Error: cannot resolve HTTP token: {}",
                    dipi_ai::redact::redact_sensitive(&e)
                );
                drop(local_listener);
                cleanup_failed_serve_startup(&hub, &socket);
                return 1;
            }
        };
        let listener = match TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("Error: cannot bind HTTP listener {addr}: {e}");
                drop(local_listener);
                cleanup_failed_serve_startup(&hub, &socket);
                return 1;
            }
        };
        let local_addr = listener.local_addr().unwrap_or_else(|_| {
            addr.parse()
                .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        });
        println!("HTTP/WebSocket: http://{local_addr}/health");
        if std::io::stdout().is_terminal() {
            println!(
                "Token: <redacted> (see {} or pass --token)",
                local_ipc::token_path_for_socket(&socket).display()
            );
        }
        let hub_http = hub.clone();
        let token_http = token.clone();
        let auth_http: Arc<AuthState> = Arc::new(AuthState::new());
        tokio::spawn(http_accept_loop(listener, hub_http, token_http, auth_http));
        Some(token)
    } else {
        None
    };
    let _ = http_token;
    println!("dipi serve listening on {}", socket.display());
    let _ = std::io::Write::flush(&mut std::io::stdout());
    dipi_client::debug_log::log_event(
        "serve",
        "listening",
        json!({"socket": socket.to_string_lossy(), "http_enabled": opts.http.is_some()}),
    );

    // Periodically evict idle, unattached sessions and return freed heap memory.
    let hub_prune = hub.clone();
    tokio::spawn(async move {
        let interval = prune_interval();
        let ttl = idle_session_ttl();
        loop {
            tokio::time::sleep(interval).await;
            let removed = hub_prune.prune_inactive(ttl);
            if removed > 0 {
                dipi_hub::broadcaster::release_free_memory();
            }
        }
    });

    let shutdown_token = hub.inner.shutdown.clone();
    let local_limiter = Arc::new(Semaphore::new(MAX_LOCAL_CONNECTIONS));
    let signal_shutdown = async {
        #[cfg(unix)]
        {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            let mut sigint =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();
            match (sigterm.as_mut(), sigint.as_mut()) {
                (Some(term), Some(int)) => {
                    tokio::select! {
                        _ = term.recv() => {}
                        _ = int.recv() => {}
                    }
                }
                (Some(term), None) => {
                    let _ = term.recv().await;
                }
                (None, Some(int)) => {
                    let _ = int.recv().await;
                }
                (None, None) => std::future::pending::<()>().await,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    };
    tokio::pin!(signal_shutdown);
    loop {
        let accept = tokio::select! {
            accepted = local_listener.accept() => Some(accepted),
            _ = &mut signal_shutdown => None,
            _ = shutdown_token.cancelled() => None,
        };
        let Some(accepted) = accept else {
            shutdown_hub_sessions(&hub).await;
            hub.release_store_lock();
            let _ = std::fs::remove_file(&socket);
            tokio::time::sleep(Duration::from_millis(100)).await;
            return 0;
        };
        match accepted {
            Ok(stream) => {
                let Some(permit) = try_acquire_local_connection(&local_limiter) else {
                    dipi_client::debug_log::log_event(
                        "serve",
                        "connection_rejected",
                        json!({"transport": "local", "limit": MAX_LOCAL_CONNECTIONS}),
                    );
                    drop(stream);
                    continue;
                };
                let hub = hub.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    run_local_connection(stream, hub).await;
                });
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
}

#[cfg(test)]
mod eleventh_shutdown_tests {
    use super::*;

    #[tokio::test]
    async fn http_accept_loop_stops_on_hub_shutdown() {
        let root = tempfile::tempdir().unwrap();
        let hub = Hub::new(dipi_hub::HubConfig {
            default_agent_dir: Some(root.path().join("agent")),
            ..Default::default()
        })
        .await
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let task = tokio::spawn(http_accept_loop(
            listener,
            hub.clone(),
            "token".into(),
            Arc::new(AuthState::new()),
        ));
        hub.shutdown();
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .expect("http accept loop must stop on shutdown")
            .unwrap();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod eleventh_agent_dir_tests {
    use super::*;

    #[test]
    fn explicit_serve_agent_dir_is_used() {
        let dir = Path::new("/tmp/dipi-explicit-agent");
        assert_eq!(resolve_serve_agent_dir(Some(dir)), dir);
    }
}
