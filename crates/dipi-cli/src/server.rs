use crate::backend;
use crate::cli::CliArgs;
use crate::modes;
use crate::runtime;
use base64::Engine;
use dipi_ai::ThinkingLevel;
use dipi_core::agent::{AgentSession, EventBus};
use dipi_core::events::SessionEvent;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
struct ServeOptions {
    socket: PathBuf,
    http: Option<String>,
    token: Option<String>,
    agent_dir: Option<PathBuf>,
    help: bool,
}

fn serve_help() -> &'static str {
    "dipi serve - shared Unix-socket session daemon for dipi TUI and remote clients

Usage:
  dipi serve [options]

Options:
  --socket <path>    Unix domain socket path (default: $DIPI_SOCKET or
                     $XDG_RUNTIME_DIR/dipi/serve.sock)
  --http <addr>      Enable HTTP + WebSocket listener for remote clients (e.g.
                     127.0.0.1:8765); the browser Web UI is not served
  --token <token>    Auth token for HTTP/WebSocket clients (default: env
                     DIPI_SERVE_TOKEN or persisted socket.token file)
  --agent-dir <dir>  Default config directory for remote sessions
  -h, --help         Show this help

Notes:
  Local TUI clients connect to the Unix socket and never spawn or embed the server.
  Run this daemon explicitly (for example as a systemd --user service). HTTP/WebSocket
  is disabled unless --http is given. /health reports readiness and /ws speaks the JSON
  protocol with token auth; no browser Web UI page is included. Bind to 127.0.0.1 and
  use an SSH tunnel or TLS reverse proxy for remote access."
}

fn parse_serve_options(args: &[String]) -> Result<ServeOptions, String> {
    let mut opts = ServeOptions {
        socket: backend::default_socket_path(),
        http: None,
        token: None,
        agent_dir: None,
        help: false,
    };
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        let mut next_value = |name: &str| -> Result<String, String> {
            if i + 1 >= args.len() {
                return Err(format!("{name} requires a value"));
            }
            i += 1;
            Ok(args[i].clone())
        };
        match arg.as_str() {
            "--socket" => opts.socket = PathBuf::from(next_value("--socket")?),
            "--http" | "--listen" => opts.http = Some(next_value("--http")?),
            "--token" => opts.token = Some(next_value("--token")?),
            "--agent-dir" => opts.agent_dir = Some(PathBuf::from(next_value("--agent-dir")?)),
            "--help" | "-h" => opts.help = true,
            other => return Err(format!("Unknown serve option: {other}")),
        }
        i += 1;
    }
    Ok(opts)
}

fn response_success(id: Option<Value>, command: &str, data: Option<Value>) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("type".into(), json!("response"));
    map.insert("command".into(), json!(command));
    map.insert("success".into(), json!(true));
    if let Some(data) = data {
        map.insert("data".into(), data);
    }
    Value::Object(map)
}

fn response_error(id: Option<Value>, command: &str, error: impl Into<String>) -> Value {
    let mut map = Map::new();
    if let Some(id) = id {
        map.insert("id".into(), id);
    }
    map.insert("type".into(), json!("response"));
    map.insert("command".into(), json!(command));
    map.insert("success".into(), json!(false));
    map.insert("error".into(), json!(error.into()));
    Value::Object(map)
}

struct EventBroadcaster {
    subscribers: Mutex<Vec<mpsc::UnboundedSender<Value>>>,
    last_active: Mutex<Instant>,
}

impl Default for EventBroadcaster {
    fn default() -> Self {
        Self {
            subscribers: Mutex::new(Vec::new()),
            last_active: Mutex::new(Instant::now()),
        }
    }
}

impl EventBroadcaster {
    fn touch(&self) {
        if let Ok(mut last) = self.last_active.lock() {
            *last = Instant::now();
        }
    }

    fn subscribe(&self, tx: mpsc::UnboundedSender<Value>) {
        let mut subs = self.subscribers.lock().unwrap();
        if !subs.iter().any(|existing| existing.same_channel(&tx)) {
            subs.push(tx);
        }
        drop(subs);
        self.touch();
    }

    fn unsubscribe(&self, tx: &mpsc::UnboundedSender<Value>) {
        self.subscribers
            .lock()
            .unwrap()
            .retain(|existing| !existing.same_channel(tx));
        self.touch();
    }

    fn active_subscriber_count(&self) -> usize {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|tx| !tx.is_closed());
        subs.len()
    }

    fn is_idle_for(&self, ttl: Duration) -> bool {
        if self.active_subscriber_count() > 0 {
            return false;
        }
        self.last_active
            .lock()
            .map(|last| last.elapsed() >= ttl)
            .unwrap_or(false)
    }

    fn emit(&self, event: SessionEvent) {
        let trim_after = matches!(
            event,
            SessionEvent::AgentSettled { .. } | SessionEvent::CompactionEnd { .. }
        );
        let event_value = serde_json::to_value(&event).unwrap_or(Value::Null);
        let frame = json!({"type": "event", "event": event_value});
        {
            let mut subs = self.subscribers.lock().unwrap();
            subs.retain(|tx| tx.send(frame.clone()).is_ok());
        }
        self.touch();
        if trim_after {
            release_free_memory();
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn release_free_memory() {
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn release_free_memory() {}

struct SessionEntry {
    session: Arc<AgentSession>,
    broadcaster: Arc<EventBroadcaster>,
    options: CliArgs,
    cwd: PathBuf,
}

struct SessionHub {
    entries: Mutex<Vec<Arc<SessionEntry>>>,
    create_lock: tokio::sync::Mutex<()>,
    default_agent_dir: Option<PathBuf>,
    socket_path: PathBuf,
}

impl SessionHub {
    fn new(default_agent_dir: Option<PathBuf>, socket_path: PathBuf) -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            create_lock: tokio::sync::Mutex::new(()),
            default_agent_dir,
            socket_path,
        }
    }

    async fn build_entry(
        &self,
        args: CliArgs,
        cwd_path: PathBuf,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<Value>, Vec<String>), String> {
        // Serialize session creation so concurrent clients opening the same
        // session file cannot both miss the live-entry dedupe and keep two
        // AgentSession instances (double memory and split event state).
        let _create_guard = self.create_lock.lock().await;
        let setup = runtime::setup(&args, cwd_path.clone()).await?;
        let new_session = setup.session;
        if let Some(name) = &args.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                let _ = new_session.set_session_name(trimmed).await;
            }
        }
        let state = new_session.get_state().await;
        let sid = state
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let session_file = state
            .get("sessionFile")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let entries_snapshot = self.entries.lock().unwrap().clone();
        let mut existing: Option<(Arc<SessionEntry>, Value)> = None;
        for entry in entries_snapshot {
            let candidate_state = entry.session.get_state().await;
            let candidate_id = candidate_state
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let candidate_file = candidate_state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if (!sid.is_empty() && candidate_id == sid)
                || (!session_file.is_empty() && candidate_file == session_file)
            {
                existing = Some((entry, candidate_state));
                break;
            }
        }

        let (entry, state) = if let Some(found) = existing {
            found
        } else {
            let broadcaster = Arc::new(EventBroadcaster::default());
            let bc = broadcaster.clone();
            new_session.set_events(EventBus::callback(Arc::new(move |event| {
                bc.emit(event);
            })));
            let stored_cwd = state
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or(cwd_path);
            let entry = Arc::new(SessionEntry {
                session: new_session,
                broadcaster,
                options: args,
                cwd: stored_cwd,
            });
            self.entries.lock().unwrap().push(entry.clone());
            (entry, state)
        };
        let messages = entry.session.get_messages().await;
        let messages_json = serde_json::to_value(&messages)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        Ok((entry, state, messages_json, setup.diagnostics))
    }

    async fn create_session(
        &self,
        options_value: Value,
        cwd: String,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<Value>, Vec<String>), String> {
        let mut args: CliArgs = if options_value.is_null() {
            CliArgs::default()
        } else {
            serde_json::from_value(options_value).map_err(|e| format!("Invalid options: {e}"))?
        };
        if args.agent_dir.is_none() {
            args.agent_dir = self.default_agent_dir.clone();
        }
        let cwd_path = if cwd.trim().is_empty() {
            std::env::current_dir().map_err(|e| format!("cannot determine cwd: {e}"))?
        } else {
            PathBuf::from(cwd)
        };
        self.build_entry(args, cwd_path).await
    }

    fn resolve_working_dir(base_cwd: &Path, raw: &str) -> Result<PathBuf, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(base_cwd.to_path_buf());
        }
        let expanded = if trimmed == "~" {
            dipi_core::config::home_dir()
        } else if let Some(rest) = trimmed.strip_prefix("~/") {
            dipi_core::config::home_dir().join(rest)
        } else {
            PathBuf::from(trimmed)
        };
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            base_cwd.join(expanded)
        };
        let normalized = dipi_core::config::normalize_path(&candidate, base_cwd);
        if !normalized.is_dir() {
            return Err(format!(
                "Working directory does not exist: {}",
                normalized.display()
            ));
        }
        Ok(normalized)
    }

    async fn new_session_like(
        &self,
        source: &SessionEntry,
        cwd_override: Option<&str>,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<Value>, Vec<String>), String> {
        let state = source.session.get_state().await;
        let mut args = source.options.clone();
        args.session = None;
        args.session_id = None;
        args.continue_session = false;
        args.resume = false;
        args.fork = None;
        args.name = None;
        args.messages.clear();
        args.file_args.clear();
        if let Some(model) = state.get("model") {
            if let Some(provider) = model.get("provider").and_then(Value::as_str) {
                args.provider = Some(provider.to_string());
            }
            if let Some(id) = model.get("id").and_then(Value::as_str) {
                args.model = Some(id.to_string());
            }
        }
        if let Some(level) = state
            .get("thinkingLevel")
            .and_then(Value::as_str)
            .and_then(ThinkingLevel::parse)
        {
            args.thinking = Some(level);
        }
        let base_cwd = state
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| source.cwd.clone());
        let cwd = match cwd_override {
            Some(raw) if !raw.trim().is_empty() => Self::resolve_working_dir(&base_cwd, raw)?,
            _ => base_cwd,
        };
        self.build_entry(args, cwd).await
    }

    async fn switch_session_entry(
        &self,
        source: &SessionEntry,
        query: &str,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<Value>, Vec<String>), String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("switch_session requires sessionPath".into());
        }
        if let Some((entry, state)) = self.find_live(query).await {
            let messages = entry.session.get_messages().await;
            let messages_json = serde_json::to_value(&messages)
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            return Ok((entry, state, messages_json, Vec::new()));
        }
        let source_state = source.session.get_state().await;
        let source_cwd = source_state
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| source.cwd.clone());
        let mut args = source.options.clone();
        args.session = Some(query.to_string());
        args.session_id = None;
        args.continue_session = false;
        args.resume = false;
        args.fork = None;
        args.name = None;
        args.messages.clear();
        args.file_args.clear();
        args.provider = None;
        args.model = None;
        args.thinking = None;
        args.no_session = false;
        self.build_entry(args, source_cwd).await
    }

    async fn find_live(&self, query: &str) -> Option<(Arc<SessionEntry>, Value)> {
        let entries = self.entries.lock().unwrap().clone();
        for entry in entries {
            let state = entry.session.get_state().await;
            let sid = state
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let file = state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let file_matches = !file.is_empty()
                && !query.is_empty()
                && (file == query
                    || match (
                        std::fs::canonicalize(file).ok(),
                        std::fs::canonicalize(query).ok(),
                    ) {
                        (Some(a), Some(b)) => a == b,
                        _ => false,
                    });
            if sid == query || (!query.is_empty() && sid.starts_with(query)) || file_matches {
                return Some((entry, state));
            }
        }
        None
    }

    async fn remove_live_by_file(&self, file: &str) {
        if file.is_empty() {
            return;
        }
        let snapshot = self.entries.lock().unwrap().clone();
        let mut matched = Vec::new();
        for entry in snapshot {
            let state = entry.session.get_state().await;
            let candidate = state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !candidate.is_empty()
                && (candidate == file
                    || std::fs::canonicalize(candidate).ok() == std::fs::canonicalize(file).ok())
            {
                matched.push(entry);
            }
        }
        if matched.is_empty() {
            return;
        }
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|entry| !matched.iter().any(|m| Arc::ptr_eq(m, entry)));
    }

    async fn list_live(&self) -> Vec<Value> {
        let entries = self.entries.lock().unwrap().clone();
        let mut out = Vec::new();
        for entry in entries {
            let state = entry.session.get_state().await;
            out.push(json!({
                "sessionId": state.get("sessionId"),
                "sessionName": state.get("sessionName"),
                "sessionFile": state.get("sessionFile"),
                "cwd": state.get("cwd"),
                "created": state.get("sessionCreated"),
                "model": state.get("model"),
                "thinkingLevel": state.get("thinkingLevel"),
                "isStreaming": state.get("isStreaming"),
                "messageCount": state.get("messageCount"),
            }));
        }
        out
    }

    /// Drop idle live sessions that no client is attached to and that are not
    /// streaming/compacting. Sessions are persisted on disk, so a later switch
    /// simply reloads them; keeping every session ever opened in memory caused
    /// steady RSS growth in long-lived serve processes.
    fn prune_inactive(&self, ttl: Duration) -> usize {
        let snapshot = self.entries.lock().unwrap().clone();
        let mut keep = Vec::with_capacity(snapshot.len());
        let mut removed = 0usize;
        for entry in snapshot {
            let busy =
                entry.session.is_streaming() || entry.session.is_compacting.load(Ordering::SeqCst);
            if busy || !entry.broadcaster.is_idle_for(ttl) {
                keep.push(entry);
            } else {
                removed += 1;
            }
        }
        if removed > 0 {
            *self.entries.lock().unwrap() = keep;
            release_free_memory();
        }
        removed
    }
}

struct ConnHandler {
    hub: Arc<SessionHub>,
    out_tx: mpsc::UnboundedSender<Value>,
    entry: Option<Arc<SessionEntry>>,
    launch_options: Option<CliArgs>,
    launch_cwd: Option<PathBuf>,
}

impl Drop for ConnHandler {
    fn drop(&mut self) {
        if let Some(entry) = self.entry.take() {
            entry.broadcaster.unsubscribe(&self.out_tx);
        }
    }
}

impl ConnHandler {
    fn new(hub: Arc<SessionHub>, out_tx: mpsc::UnboundedSender<Value>) -> Self {
        Self {
            hub,
            out_tx,
            entry: None,
            launch_options: None,
            launch_cwd: None,
        }
    }

    fn launch_base_cwd(&self) -> PathBuf {
        self.launch_cwd
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }

    fn launch_dirs(&self) -> (PathBuf, Option<PathBuf>, PathBuf) {
        let cwd =
            dipi_core::config::normalize_path(&self.launch_base_cwd(), &self.launch_base_cwd());
        let options = self.launch_options.clone().unwrap_or_default();
        let agent_dir = if let Some(dir) = &options.agent_dir {
            dipi_core::config::normalize_path(dir, &cwd)
        } else if let Some(dir) = &self.hub.default_agent_dir {
            dipi_core::config::normalize_path(dir, &cwd)
        } else if let Some(env) = std::env::var_os("PI_CODING_AGENT_DIR") {
            dipi_core::config::normalize_path(Path::new(&env), &cwd)
        } else {
            dipi_core::config::default_agent_dir()
        };
        let custom_session_dir = if let Some(dir) = &options.session_dir {
            Some(dipi_core::config::normalize_path(dir, &cwd))
        } else if let Some(env) = std::env::var_os("PI_CODING_AGENT_SESSION_DIR") {
            Some(dipi_core::config::normalize_path(Path::new(&env), &cwd))
        } else {
            let (settings, _) =
                dipi_core::config::load_settings(&agent_dir, &cwd, !options.no_approve);
            settings
                .session_dir
                .as_ref()
                .map(|dir| dipi_core::config::normalize_path(Path::new(dir), &cwd))
        };
        (agent_dir, custom_session_dir, cwd)
    }

    fn launch_args_without_selection(&self) -> CliArgs {
        let mut args = self.launch_options.clone().unwrap_or_default();
        args.session = None;
        args.session_id = None;
        args.fork = None;
        args.continue_session = false;
        args.resume = false;
        args.name = None;
        args.messages.clear();
        args.file_args.clear();
        args.no_session = false;
        args
    }

    fn send(&self, value: Value) {
        let _ = self.out_tx.send(value);
    }

    fn switch_entry(&mut self, entry: Arc<SessionEntry>) {
        if let Some(previous) = &self.entry
            && Arc::ptr_eq(previous, &entry)
        {
            return;
        }
        if let Some(previous) = self.entry.take() {
            previous.broadcaster.unsubscribe(&self.out_tx);
        }
        entry.broadcaster.subscribe(self.out_tx.clone());
        self.entry = Some(entry);
    }

    async fn handle_value(&mut self, value: Value) {
        let id = value.get("id").cloned();
        let Some(command) = value
            .get("type")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            self.send(response_error(id, "parse", "Missing command type"));
            return;
        };
        match command.as_str() {
            "ping" => {
                self.send(response_success(id, "ping", Some(json!({"pong": true}))));
            }
            "init_client" => {
                let options = value.get("options").cloned().unwrap_or(Value::Null);
                let args: CliArgs = if options.is_null() {
                    CliArgs::default()
                } else {
                    match serde_json::from_value(options) {
                        Ok(args) => args,
                        Err(e) => {
                            self.send(response_error(
                                id,
                                "init_client",
                                format!("Invalid options: {e}"),
                            ));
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
                let cwd_path = if cwd.is_empty() {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                } else {
                    PathBuf::from(cwd)
                };
                self.launch_options = Some(args);
                self.launch_cwd = Some(cwd_path.clone());
                self.send(response_success(
                    id,
                    "init_client",
                    Some(json!({"cwd": cwd_path.to_string_lossy()})),
                ));
            }
            "create_session" => {
                let options = value.get("options").cloned().unwrap_or(Value::Null);
                let cwd = value
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                match self.hub.create_session(options, cwd).await {
                    Ok((entry, state, messages, diagnostics)) => {
                        self.switch_entry(entry);
                        self.send(response_success(
                            id,
                            "create_session",
                            Some(json!({
                                "state": state,
                                "messages": messages,
                                "diagnostics": diagnostics,
                            })),
                        ));
                    }
                    Err(e) => self.send(response_error(id, "create_session", e)),
                }
            }
            "attach_session" => {
                let query = value
                    .get("sessionId")
                    .or_else(|| value.get("query"))
                    .or_else(|| value.get("path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match self.hub.find_live(query).await {
                    Some((entry, state)) => {
                        let messages = entry.session.get_messages().await;
                        let messages_json = serde_json::to_value(&messages)
                            .ok()
                            .and_then(|v| v.as_array().cloned())
                            .unwrap_or_default();
                        self.switch_entry(entry);
                        self.send(response_success(
                            id,
                            "attach_session",
                            Some(json!({
                                "state": state,
                                "messages": messages_json,
                                "diagnostics": Vec::<String>::new(),
                            })),
                        ));
                    }
                    None => self.send(response_error(
                        id,
                        "attach_session",
                        format!("No live session matching: {query}"),
                    )),
                }
            }
            "list_live_sessions" => {
                let sessions = self.hub.list_live().await;
                self.send(response_success(
                    id,
                    "list_live_sessions",
                    Some(json!({"sessions": sessions})),
                ));
            }
            "new_session" => {
                let cwd_override = value
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let result = if let Some(entry) = self.entry.clone() {
                    self.hub
                        .new_session_like(&entry, cwd_override.as_deref())
                        .await
                } else {
                    let args = self.launch_args_without_selection();
                    let base_cwd = self.launch_base_cwd();
                    let cwd = match cwd_override.as_deref() {
                        Some(raw) if !raw.trim().is_empty() => {
                            match SessionHub::resolve_working_dir(&base_cwd, raw) {
                                Ok(cwd) => cwd,
                                Err(e) => {
                                    self.send(response_error(id, "new_session", e));
                                    return;
                                }
                            }
                        }
                        _ => base_cwd,
                    };
                    let options_value = match serde_json::to_value(&args) {
                        Ok(v) => v,
                        Err(e) => {
                            self.send(response_error(
                                id,
                                "new_session",
                                format!("serialize options: {e}"),
                            ));
                            return;
                        }
                    };
                    self.hub
                        .create_session(options_value, cwd.to_string_lossy().into_owned())
                        .await
                };
                match result {
                    Ok((entry, state, messages, diagnostics)) => {
                        self.switch_entry(entry);
                        self.send(response_success(
                            id,
                            "new_session",
                            Some(json!({
                                "cancelled": false,
                                "state": state,
                                "messages": messages,
                                "diagnostics": diagnostics,
                            })),
                        ));
                    }
                    Err(e) => self.send(response_error(id, "new_session", e)),
                }
            }
            "switch_session" => {
                let Some(path) = value
                    .get("sessionPath")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                else {
                    self.send(response_error(
                        id,
                        "switch_session",
                        "switch_session requires sessionPath",
                    ));
                    return;
                };
                let result = if let Some(entry) = self.entry.clone() {
                    self.hub.switch_session_entry(&entry, &path).await
                } else {
                    let mut args = self.launch_args_without_selection();
                    args.session = Some(path);
                    let cwd = self.launch_base_cwd();
                    let options_value = match serde_json::to_value(&args) {
                        Ok(v) => v,
                        Err(e) => {
                            self.send(response_error(
                                id,
                                "switch_session",
                                format!("serialize options: {e}"),
                            ));
                            return;
                        }
                    };
                    self.hub
                        .create_session(options_value, cwd.to_string_lossy().into_owned())
                        .await
                };
                match result {
                    Ok((entry, state, messages, diagnostics)) => {
                        self.switch_entry(entry);
                        self.send(response_success(
                            id,
                            "switch_session",
                            Some(json!({
                                "cancelled": false,
                                "state": state,
                                "messages": messages,
                                "diagnostics": diagnostics,
                            })),
                        ));
                    }
                    Err(e) => self.send(response_error(id, "switch_session", e)),
                }
            }
            "list_sessions" => {
                let mut response = if let Some(entry) = self.entry.clone() {
                    match modes::dispatch_command(&entry.session, value).await {
                        Ok(response) | Err(response) => response,
                    }
                } else {
                    let (agent_dir, custom_session_dir, _cwd) = self.launch_dirs();
                    let dir = custom_session_dir.unwrap_or_else(|| agent_dir.join("sessions"));
                    let sessions = modes::session_list_values(&dir, "", None, false);
                    response_success(
                        id.clone(),
                        "list_sessions",
                        Some(json!({"sessions": sessions})),
                    )
                };
                if response.get("success").and_then(Value::as_bool) == Some(true) {
                    let live = self.hub.list_live().await;
                    if let Some(sessions) = response
                        .get_mut("data")
                        .and_then(Value::as_object_mut)
                        .and_then(|data| data.get_mut("sessions"))
                        .and_then(Value::as_array_mut)
                    {
                        for item in sessions.iter_mut() {
                            let id = item
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let path = item
                                .get("path")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let streaming = live
                                .iter()
                                .find(|live| {
                                    let live_id =
                                        live.get("sessionId").and_then(Value::as_str).unwrap_or("");
                                    let live_file = live
                                        .get("sessionFile")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    (!id.is_empty() && live_id == id)
                                        || (!path.is_empty() && live_file == path)
                                })
                                .and_then(|live| live.get("isStreaming"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            if let Some(obj) = item.as_object_mut() {
                                obj.insert("streaming".into(), json!(streaming));
                            }
                        }
                        for live in &live {
                            let live_id =
                                live.get("sessionId").and_then(Value::as_str).unwrap_or("");
                            let live_file = live
                                .get("sessionFile")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if live_file.is_empty() {
                                continue;
                            }
                            let exists = sessions.iter().any(|session| {
                                (!live_id.is_empty()
                                    && session.get("id").and_then(Value::as_str) == Some(live_id))
                                    || session.get("path").and_then(Value::as_str)
                                        == Some(live_file)
                            });
                            if !exists {
                                sessions.push(json!({
                                    "path": live_file,
                                    "id": live_id,
                                    "cwd": live.get("cwd").and_then(Value::as_str).unwrap_or(""),
                                    "name": live.get("sessionName").cloned().unwrap_or(Value::Null),
                                    "created": live.get("created").cloned().unwrap_or(Value::Null),
                                    "messageCount": live.get("messageCount").and_then(Value::as_u64).unwrap_or(0),
                                    "firstMessage": "",
                                    "streaming": live.get("isStreaming").and_then(Value::as_bool).unwrap_or(false),
                                }));
                            }
                        }
                    }
                }
                self.send(response);
            }
            "rename_session" => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ));
                    return;
                };
                let path = value
                    .get("sessionPath")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = value
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let mut response = None;
                if !path.is_empty()
                    && !name.is_empty()
                    && let Some((live, _)) = self.hub.find_live(&path).await
                {
                    response = Some(match live.session.set_session_name(&name).await {
                        Ok(()) => response_success(
                            id,
                            "rename_session",
                            Some(json!({"path": path, "name": name})),
                        ),
                        Err(e) => response_error(id, "rename_session", e),
                    });
                }
                if let Some(response) = response {
                    self.send(response);
                } else {
                    let response = match modes::dispatch_command(&entry.session, value).await {
                        Ok(response) | Err(response) => response,
                    };
                    self.send(response);
                }
            }
            "delete_session" => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ));
                    return;
                };
                let requested = value
                    .get("sessionPath")
                    .or_else(|| value.get("path"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let response = match modes::dispatch_command(&entry.session, value).await {
                    Ok(response) | Err(response) => response,
                };
                if response.get("success").and_then(|v| v.as_bool()) == Some(true)
                    && let Some(path) = requested
                {
                    self.hub.remove_live_by_file(&path).await;
                }
                self.send(response);
            }
            "compact" => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ));
                    return;
                };
                // Compaction performs a slow summarization LLM request. Run it in
                // a task so this connection keeps processing state/stats/messages
                // RPCs (and remains responsive to the TUI) while it is in flight.
                let out_tx = self.out_tx.clone();
                tokio::spawn(async move {
                    let response = match modes::dispatch_command(&entry.session, value).await {
                        Ok(response) | Err(response) => response,
                    };
                    let _ = out_tx.send(response);
                });
            }
            "shutdown" => {
                self.send(response_success(id, "shutdown", None));
                let socket_path = self.hub.socket_path.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    let _ = std::fs::remove_file(&socket_path);
                    std::process::exit(0);
                });
            }
            _ => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ));
                    return;
                };
                let response = match modes::dispatch_command(&entry.session, value).await {
                    Ok(response) | Err(response) => response,
                };
                self.send(response);
            }
        }
    }
}

async fn run_uds_connection(stream: UnixStream, hub: Arc<SessionHub>) {
    let (read_half, mut write_half) = stream.into_split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let line = match serde_json::to_string(&frame) {
                Ok(line) => line,
                Err(_) => continue,
            };
            if write_half.write_all(line.as_bytes()).await.is_err()
                || write_half.write_all(b"\n").await.is_err()
                || write_half.flush().await.is_err()
            {
                break;
            }
        }
    });
    let mut reader = BufReader::new(read_half);
    let mut handler = ConnHandler::new(hub, out_tx);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(value) => handler.handle_value(value).await,
            Err(e) => handler.send(response_error(
                None,
                "parse",
                format!("Failed to parse request: {e}"),
            )),
        }
    }
    writer.abort();
}

// ---------------------------------------------------------------------------
// HTTP + WebSocket server (minimal RFC6455 text frames, no external WS crate)
// ---------------------------------------------------------------------------

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn ws_accept_key(key: &str) -> String {
    let combined = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha1(combined.as_bytes()))
}

fn random_token() -> String {
    let mut bytes = [0u8; 24];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        if file.read_exact(&mut bytes).is_ok() {
            return base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        }
    }
    let seed = format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
        std::time::Instant::now().elapsed().as_nanos()
    );
    for (i, b) in seed.bytes().enumerate() {
        bytes[i % bytes.len()] ^= b;
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn resolve_http_token(arg: Option<String>, socket: &Path) -> Result<String, String> {
    if let Some(token) = arg
        && !token.is_empty()
    {
        return Ok(token);
    }
    if let Ok(token) = std::env::var("DIPI_SERVE_TOKEN")
        && !token.is_empty()
    {
        return Ok(token);
    }
    let token_path = socket.with_extension("token");
    if let Ok(existing) = std::fs::read_to_string(&token_path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let token = random_token();
    if let Some(parent) = token_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&token_path, &token).is_ok() {
        let _ = std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(token)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> Result<(String, String, HashMap<String, String>), String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("read HTTP request: {e}"))?;
        if n == 0 {
            return Err("connection closed before HTTP headers".into());
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 64 * 1024 {
            return Err("HTTP headers too large".into());
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Ok((method, path, headers))
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await
}

fn query_token(path: &str) -> Option<String> {
    let (_, query) = path.split_once('?')?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "token" {
            return Some(percent_decode(value));
        }
    }
    None
}

fn ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(len as u8);
    } else if len <= 65535 {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

async fn read_ws_frame(stream: &mut tokio::net::tcp::OwnedReadHalf) -> Option<(bool, u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await.ok()?;
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0f;
    let masked = head[1] & 0x80 != 0;
    let mut len = (head[1] & 0x7f) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await.ok()?;
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await.ok()?;
        len = u64::from_be_bytes(ext);
    }
    if len > 32 * 1024 * 1024 {
        return None;
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).await.ok()?;
    }
    let mut payload = vec![0u8; len as usize];
    if len > 0 {
        stream.read_exact(&mut payload).await.ok()?;
    }
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Some((fin, opcode, payload))
}

async fn run_ws_connection(
    read_half: tokio::net::tcp::OwnedReadHalf,
    write_half: tokio::net::tcp::OwnedWriteHalf,
    hub: Arc<SessionHub>,
) {
    let mut read_half = read_half;
    let write_half = Arc::new(tokio::sync::Mutex::new(write_half));
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let writer_write = write_half.clone();
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let text = match serde_json::to_string(&frame) {
                Ok(text) => text,
                Err(_) => continue,
            };
            let bytes = ws_frame(0x1, text.as_bytes());
            let mut write = writer_write.lock().await;
            if write.write_all(&bytes).await.is_err() || write.flush().await.is_err() {
                break;
            }
        }
    });
    let mut handler = ConnHandler::new(hub, out_tx.clone());
    let mut fragmented = Vec::new();
    loop {
        let Some((fin, opcode, payload)) = read_ws_frame(&mut read_half).await else {
            break;
        };
        match opcode {
            0x8 => {
                let mut write = write_half.lock().await;
                let _ = write.write_all(&ws_frame(0x8, &payload)).await;
                let _ = write.flush().await;
                break;
            }
            0x9 => {
                let mut write = write_half.lock().await;
                let _ = write.write_all(&ws_frame(0xA, &payload)).await;
                let _ = write.flush().await;
            }
            0xA => {}
            0x1 | 0x2 => {
                if fin && opcode == 0x1 {
                    let text = String::from_utf8_lossy(&payload).into_owned();
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        handler.handle_value(value).await;
                    }
                } else if fin {
                    fragmented.clear();
                    fragmented.extend_from_slice(&payload);
                    let text = String::from_utf8_lossy(&fragmented).into_owned();
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        handler.handle_value(value).await;
                    }
                } else {
                    fragmented.clear();
                    fragmented.extend_from_slice(&payload);
                }
            }
            0x0 => {
                fragmented.extend_from_slice(&payload);
                if fin {
                    let text = String::from_utf8_lossy(&fragmented).into_owned();
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        handler.handle_value(value).await;
                    }
                    fragmented.clear();
                }
            }
            _ => {}
        }
    }
    writer.abort();
}

async fn handle_http_connection(mut stream: TcpStream, hub: Arc<SessionHub>, token: String) {
    let (method, path, headers) = match read_http_request(&mut stream).await {
        Ok(req) => req,
        Err(_) => return,
    };
    let route = path.split('?').next().unwrap_or("/");
    if method != "GET" {
        let _ = write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json",
            r#"{"error":"method not allowed"}"#,
        )
        .await;
        return;
    }
    match route {
        "/health" => {
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                r#"{"ok":true,"service":"dipi-serve"}"#,
            )
            .await;
        }
        "/ws" => {
            let query_tok = query_token(&path);
            let auth_header_tok = headers
                .get("authorization")
                .and_then(|v| v.strip_prefix("Bearer ").map(|s| s.to_string()));
            let given = query_tok.or(auth_header_tok).unwrap_or_default();
            if given != token {
                let _ = write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"invalid token"}"#,
                )
                .await;
                return;
            }
            let Some(key) = headers.get("sec-websocket-key").cloned() else {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    r#"{"error":"missing Sec-WebSocket-Key"}"#,
                )
                .await;
                return;
            };
            let accept = ws_accept_key(&key);
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            if stream.write_all(response.as_bytes()).await.is_err() {
                return;
            }
            let _ = stream.flush().await;
            let (read_half, write_half) = stream.into_split();
            run_ws_connection(read_half, write_half, hub).await;
        }
        _ => {
            let _ = write_http_response(
                &mut stream,
                "404 Not Found",
                "application/json",
                r#"{"error":"not found"}"#,
            )
            .await;
        }
    }
}

fn idle_session_ttl() -> Duration {
    let secs = std::env::var("DIPI_IDLE_SESSION_TTL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(120);
    Duration::from_secs(secs.max(1))
}

fn prune_interval() -> Duration {
    let ms = std::env::var("DIPI_PRUNE_INTERVAL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(30_000);
    Duration::from_millis(ms.max(50))
}

pub async fn run_serve(args: &[String]) -> i32 {
    let opts = match parse_serve_options(args) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("Error: {e}");
            return 1;
        }
    };
    if opts.help {
        println!("{}", serve_help());
        return 0;
    }

    let socket = opts.socket.clone();
    if let Some(parent) = socket.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!(
                "Error: cannot create socket directory {}: {e}",
                parent.display()
            );
            return 1;
        }
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    if socket.exists() {
        if UnixStream::connect(&socket).await.is_ok() {
            eprintln!("dipi serve is already running at {}", socket.display());
            return 0;
        }
        let _ = std::fs::remove_file(&socket);
    }
    let uds_listener = match UnixListener::bind(&socket) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("Error: cannot bind {}: {e}", socket.display());
            return 1;
        }
    };
    let _ = std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600));
    let hub = Arc::new(SessionHub::new(opts.agent_dir.clone(), socket.clone()));

    let http_token = if let Some(addr) = &opts.http {
        let token = match resolve_http_token(opts.token.clone(), &socket) {
            Ok(token) => token,
            Err(e) => {
                eprintln!("Error: cannot resolve HTTP token: {e}");
                return 1;
            }
        };
        let listener = match TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("Error: cannot bind HTTP listener {addr}: {e}");
                return 1;
            }
        };
        let local_addr = listener.local_addr().unwrap_or_else(|_| {
            addr.parse()
                .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        });
        println!("HTTP/WebSocket: http://{local_addr}/health");
        if std::io::stdout().is_terminal() {
            println!("Token: {token}");
        }
        let hub_http = hub.clone();
        let token_http = token.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let hub = hub_http.clone();
                        let token = token_http.clone();
                        tokio::spawn(async move {
                            handle_http_connection(stream, hub, token).await;
                        });
                    }
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                }
            }
        });
        Some(token)
    } else {
        None
    };
    let _ = http_token;
    println!("dipi serve listening on {}", socket.display());
    let _ = std::io::Write::flush(&mut std::io::stdout());

    // Periodically evict idle, unattached sessions and return freed heap memory.
    let hub_prune = hub.clone();
    tokio::spawn(async move {
        let interval = prune_interval();
        let ttl = idle_session_ttl();
        loop {
            tokio::time::sleep(interval).await;
            let removed = hub_prune.prune_inactive(ttl);
            if removed > 0 {
                release_free_memory();
            }
        }
    });

    loop {
        match uds_listener.accept().await {
            Ok((stream, _peer)) => {
                let hub = hub.clone();
                tokio::spawn(async move {
                    run_uds_connection(stream, hub).await;
                });
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcaster_deduplicates_and_unsubscribes() {
        let broadcaster = EventBroadcaster::default();
        let (tx, rx) = mpsc::unbounded_channel();
        broadcaster.subscribe(tx.clone());
        broadcaster.subscribe(tx.clone());
        assert_eq!(broadcaster.subscribers.lock().unwrap().len(), 1);
        assert_eq!(broadcaster.active_subscriber_count(), 1);
        assert!(!broadcaster.is_idle_for(Duration::from_millis(1)));
        broadcaster.unsubscribe(&tx);
        assert!(broadcaster.subscribers.lock().unwrap().is_empty());
        assert_eq!(broadcaster.active_subscriber_count(), 0);
        // Dropped receivers are cleaned up lazily by active_subscriber_count.
        let (dead_tx, dead_rx) = mpsc::unbounded_channel();
        broadcaster.subscribe(dead_tx);
        drop(dead_rx);
        assert_eq!(broadcaster.active_subscriber_count(), 0);
        drop(rx);
        std::thread::sleep(Duration::from_millis(2));
        assert!(broadcaster.is_idle_for(Duration::from_millis(1)));
    }

    #[test]
    fn sha1_and_websocket_accept_match_rfc_examples() {
        let digest = sha1(b"abc");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
