use crate::cli::CliArgs;
pub use crate::local_ipc::LocalStream;
use crate::local_ipc::{self, LocalListener};
use crate::modes;
use crate::ws;
use dipi_ai::types::AgentMessage;
use dipi_core::agent::{AgentSession, EventBus};
use dipi_core::events::SessionEvent;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// Session event callback. The first argument is the session id carried by
/// remote event frames (server-owned session attribution); embedded events
/// pass `None`.
pub type EventCallback = Arc<dyn Fn(Option<String>, SessionEvent) + Send + Sync>;
type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

pub struct RemoteSession {
    pub tx: mpsc::UnboundedSender<Value>,
    pending: PendingMap,
    next_id: AtomicU64,
    callback: Arc<RwLock<Option<EventCallback>>>,
    last_event_seq: Arc<Mutex<HashMap<String, u64>>>,
    closed: Arc<AtomicBool>,
    close_callback: Arc<RwLock<Option<Arc<dyn Fn(String) + Send + Sync>>>>,
}

impl RemoteSession {
    fn new(tx: mpsc::UnboundedSender<Value>) -> Arc<Self> {
        Arc::new(Self {
            tx,
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            callback: Arc::new(RwLock::new(None)),
            last_event_seq: Arc::new(Mutex::new(HashMap::new())),
            closed: Arc::new(AtomicBool::new(false)),
            close_callback: Arc::new(RwLock::new(None)),
        })
    }

    fn notify_closed(
        closed: &Arc<AtomicBool>,
        close_callback: &Arc<RwLock<Option<Arc<dyn Fn(String) + Send + Sync>>>>,
    ) {
        if closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(callback) = close_callback.read().unwrap().clone() {
            callback("dipi serve connection closed".into());
        }
    }

    fn dispatch_frame(
        frame: Value,
        pending: &PendingMap,
        callback: &Arc<RwLock<Option<EventCallback>>>,
        last_event_seq: &Arc<Mutex<HashMap<String, u64>>>,
    ) {
        match frame.get("type").and_then(|v| v.as_str()) {
            Some("response") => {
                let Some(id) = frame.get("id").and_then(|v| v.as_u64()) else {
                    return;
                };
                let success = frame
                    .get("success")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let result = if success {
                    Ok(frame.get("data").cloned().unwrap_or(Value::Null))
                } else {
                    Err(dipi_ai::redact::redact_sensitive(
                        frame
                            .get("error")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown server error"),
                    ))
                };
                if let Some(sender) = pending.lock().unwrap().remove(&id) {
                    let _ = sender.send(result);
                }
            }
            Some("event") => {
                let Some(event_value) = frame.get("event") else {
                    return;
                };
                let Ok(event) = serde_json::from_value::<SessionEvent>(event_value.clone()) else {
                    return;
                };
                let session_id = frame
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                if let Some(seq) = frame.get("seq").and_then(|v| v.as_u64()) {
                    let key = session_id.clone().unwrap_or_default();
                    let mut last = last_event_seq.lock().unwrap();
                    let seen = last.entry(key).or_insert(0);
                    if seq <= *seen {
                        return;
                    }
                    *seen = seq;
                }
                let callback = callback.read().unwrap().clone();
                if let Some(callback) = callback {
                    callback(session_id, event);
                }
            }
            _ => {}
        }
    }

    fn fail_pending(pending: &PendingMap, message: &str) {
        let mut map = pending.lock().unwrap();
        for (_, sender) in map.drain() {
            let _ = sender.send(Err(message.to_string()));
        }
    }

    /// Wrap any full-duplex byte stream (Unix socket, Windows named pipe, or
    /// WebSocket stream adapter) speaking newline-delimited JSON frames.
    pub fn from_stream<S>(stream: S) -> Arc<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (read_half, mut write_half) = tokio::io::split(stream);
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let session = Self::new(tx);

        let pending_writer = session.pending.clone();
        let closed_writer = session.closed.clone();
        let close_cb_writer = session.close_callback.clone();
        tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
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
            Self::fail_pending(&pending_writer, "dipi serve connection closed");
            Self::notify_closed(&closed_writer, &close_cb_writer);
        });

        let pending_reader = session.pending.clone();
        let callback_reader = session.callback.clone();
        let last_seq_reader = session.last_event_seq.clone();
        let closed_reader = session.closed.clone();
        let close_cb_reader = session.close_callback.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(read_half);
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
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                Self::dispatch_frame(frame, &pending_reader, &callback_reader, &last_seq_reader);
            }
            Self::fail_pending(&pending_reader, "dipi serve connection closed");
            Self::notify_closed(&closed_reader, &close_cb_reader);
        });
        session
    }

    pub fn set_event_callback(&self, callback: EventCallback) {
        *self.callback.write().unwrap() = Some(callback);
    }

    pub fn set_close_callback(&self, callback: Arc<dyn Fn(String) + Send + Sync>) {
        if self.closed.load(Ordering::SeqCst) {
            callback("dipi serve connection closed".into());
            return;
        }
        *self.close_callback.write().unwrap() = Some(callback);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub async fn request(&self, command: &str, args: Value) -> Result<Value, String> {
        let mut frame = match args {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            _ => return Err("command arguments must be a JSON object".into()),
        };
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        frame.insert("id".into(), json!(id));
        frame.insert("type".into(), json!(command));
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, sender);
        self.tx
            .send(Value::Object(frame))
            .map_err(|_| "dipi serve connection closed".to_string())?;
        receiver
            .await
            .map_err(|_| "dipi serve connection closed".to_string())?
    }
}

#[derive(Clone)]
pub enum SessionBackend {
    Embedded(Arc<AgentSession>),
    Remote(Arc<RemoteSession>),
}

impl SessionBackend {
    pub fn is_remote(&self) -> bool {
        matches!(self, SessionBackend::Remote(_))
    }

    pub fn set_event_callback(&self, callback: EventCallback) {
        match self {
            SessionBackend::Embedded(session) => {
                let callback = callback.clone();
                session.set_events(EventBus::callback(Arc::new(move |event| {
                    callback(None, event);
                })));
            }
            SessionBackend::Remote(remote) => remote.set_event_callback(callback),
        }
    }

    pub fn set_close_callback(&self, callback: Arc<dyn Fn(String) + Send + Sync>) {
        if let SessionBackend::Remote(remote) = self {
            remote.set_close_callback(callback);
        }
    }

    pub fn is_closed(&self) -> bool {
        match self {
            SessionBackend::Embedded(_) => false,
            SessionBackend::Remote(remote) => remote.is_closed(),
        }
    }

    pub async fn request(&self, command: &str, args: Value) -> Result<Value, String> {
        match self {
            SessionBackend::Embedded(session) => {
                let mut frame = match args {
                    Value::Object(map) => map,
                    Value::Null => Map::new(),
                    _ => return Err("command arguments must be a JSON object".into()),
                };
                frame.insert("type".into(), json!(command));
                let response = match modes::dispatch_command(session, Value::Object(frame)).await {
                    Ok(response) | Err(response) => response,
                };
                if response.get("success").and_then(|v| v.as_bool()) == Some(true) {
                    Ok(response.get("data").cloned().unwrap_or(Value::Null))
                } else {
                    Err(response
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown command error")
                        .to_string())
                }
            }
            SessionBackend::Remote(remote) => remote.request(command, args).await,
        }
    }
}

pub fn default_socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("DIPI_SOCKET")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("dipi").join("serve.sock");
    }
    #[cfg(unix)]
    {
        let uid = unsafe { libc::getuid() };
        std::env::temp_dir()
            .join(format!("dipi-{uid}"))
            .join("serve.sock")
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("dipi").join("serve.sock")
    }
}

/// Try to connect to an already-running local serve daemon.
pub async fn try_connect_local(socket: &Path) -> Option<LocalStream> {
    local_ipc::try_connect_local(socket, Duration::from_millis(500)).await
}

pub async fn connect_existing(socket: &Path) -> Result<LocalStream, String> {
    try_connect_local(socket).await.ok_or_else(|| {
        format!(
            "no dipi serve listening at {} (start it with `dipi serve`, enable autoStartServe in tui.json, or configure --host)",
            socket.display()
        )
    })
}

/// One-shot local connect for tests and short probes.
pub async fn connect_local(socket: &Path) -> std::io::Result<LocalStream> {
    local_ipc::connect_local(socket).await
}

/// Start a detached `dipi serve` process for the selected endpoint. The child
/// is reaped on a background thread and is not terminated when the TUI exits.
pub fn start_local_serve_with_exe(
    exe: &Path,
    socket: &Path,
    agent_dir: Option<&Path>,
) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.arg("serve").arg("--socket").arg(socket);
    if let Some(dir) = agent_dir {
        cmd.arg("--agent-dir").arg(dir);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                // Detach from the TUI's controlling terminal/session so closing
                // the TUI does not SIGHUP the shared daemon.
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
        cmd.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0800_0000);
    }
    let mut child: Child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start dipi serve at {}: {e}", socket.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Spawn the current `dipi` executable as a detached local serve daemon.
pub fn start_local_serve(socket: &Path, agent_dir: Option<&Path>) -> Result<(), String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("Cannot determine current executable: {e}"))?;
    start_local_serve_with_exe(&exe, socket, agent_dir)
}

/// Wait for a local serve endpoint to accept connections.
pub async fn wait_for_local_serve(socket: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if local_ipc::try_connect_local(socket, Duration::from_millis(100))
            .await
            .is_some()
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Local endpoint bind/accept helper used by `dipi serve`.
pub fn bind_local_listener(socket: &Path) -> std::io::Result<LocalListener> {
    LocalListener::bind(socket)
}

pub struct RemoteInit {
    pub backend: SessionBackend,
    pub diagnostics: Vec<String>,
}

pub fn parse_messages(value: Option<&Value>) -> Vec<AgentMessage> {
    let Some(array) = value.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|msg| serde_json::from_value::<AgentMessage>(msg.clone()).ok())
        .collect()
}

async fn create_remote_session(
    remote: Arc<RemoteSession>,
    options: &CliArgs,
    cwd: &Path,
) -> Result<RemoteInit, String> {
    let options_value =
        serde_json::to_value(options).map_err(|e| format!("serialize options: {e}"))?;
    let data = remote
        .request(
            "create_session",
            json!({
                "options": options_value,
                "cwd": cwd.to_string_lossy(),
            }),
        )
        .await?;
    let diagnostics = data
        .get("diagnostics")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    Ok(RemoteInit {
        backend: SessionBackend::Remote(remote),
        diagnostics,
    })
}

async fn init_remote_unattached(
    remote: Arc<RemoteSession>,
    options: &CliArgs,
    cwd: &Path,
) -> Result<RemoteInit, String> {
    let options_value =
        serde_json::to_value(options).map_err(|e| format!("serialize options: {e}"))?;
    remote
        .request(
            "init_client",
            json!({
                "options": options_value,
                "cwd": cwd.to_string_lossy(),
            }),
        )
        .await?;
    Ok(RemoteInit {
        backend: SessionBackend::Remote(remote),
        diagnostics: Vec::new(),
    })
}

pub async fn connect_remote_session(
    options: &CliArgs,
    cwd: &Path,
    socket: &Path,
) -> Result<RemoteInit, String> {
    let stream = connect_existing(socket).await?;
    let remote = RemoteSession::from_stream(stream);
    create_remote_session(remote, options, cwd).await
}

pub async fn connect_remote_unattached(
    options: &CliArgs,
    cwd: &Path,
    socket: &Path,
) -> Result<RemoteInit, String> {
    let stream = connect_existing(socket).await?;
    let remote = RemoteSession::from_stream(stream);
    init_remote_unattached(remote, options, cwd).await
}

async fn connect_host_remote(
    host: &str,
    token: Option<&str>,
) -> Result<Arc<RemoteSession>, String> {
    let stream = ws::connect_ws(host, token).await?;
    Ok(RemoteSession::from_stream(stream))
}

pub async fn connect_remote_host_session(
    options: &CliArgs,
    cwd: &Path,
    host: &str,
    token: Option<&str>,
) -> Result<RemoteInit, String> {
    let remote = connect_host_remote(host, token).await?;
    create_remote_session(remote, options, cwd).await
}

pub async fn connect_remote_host_unattached(
    options: &CliArgs,
    cwd: &Path,
    host: &str,
    token: Option<&str>,
) -> Result<RemoteInit, String> {
    let remote = connect_host_remote(host, token).await?;
    init_remote_unattached(remote, options, cwd).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(future)
    }

    #[test]
    fn response_matching_error_propagation_events_and_close() {
        block_on(async {
            let (client, server) = tokio::io::duplex(4096);
            let session = RemoteSession::from_stream(client);
            let events: Arc<Mutex<Vec<SessionEvent>>> = Arc::new(Mutex::new(Vec::new()));
            let events_cb = events.clone();
            session.set_event_callback(Arc::new(move |_sid, event| {
                events_cb.lock().unwrap().push(event);
            }));
            let closed_messages: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let closed_cb = closed_messages.clone();
            session.set_close_callback(Arc::new(move |message| {
                closed_cb.lock().unwrap().push(message);
            }));
            let server_task = tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(server);
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let Ok(frame) = serde_json::from_str::<Value>(line.trim()) else {
                        continue;
                    };
                    let id = frame.get("id").and_then(Value::as_u64).unwrap_or(0);
                    match frame.get("type").and_then(Value::as_str) {
                        Some("ok") => {
                            let event = json!({
                                "type": "event",
                                "seq": 1,
                                "sessionId": "session-42",
                                "event": {"CwdChanged": {"cwd": "/server/cwd"}}
                            });
                            let event_line = serde_json::to_string(&event).unwrap() + "\n";
                            let duplicate = json!({
                                "type": "event",
                                "seq": 1,
                                "sessionId": "session-42",
                                "event": {"CwdChanged": {"cwd": "/duplicate"}}
                            });
                            let duplicate_line = serde_json::to_string(&duplicate).unwrap() + "\n";
                            let response = json!({
                                "type": "response",
                                "id": id,
                                "success": true,
                                "data": {"value": 42}
                            });
                            let response_line = serde_json::to_string(&response).unwrap() + "\n";
                            let _ = write_half.write_all(event_line.as_bytes()).await;
                            let _ = write_half.write_all(duplicate_line.as_bytes()).await;
                            let _ = write_half.write_all(response_line.as_bytes()).await;
                            let _ = write_half.flush().await;
                        }
                        Some("fail") => {
                            let response = json!({
                                "type": "response",
                                "id": id,
                                "success": false,
                                "error": "boom"
                            });
                            let line = serde_json::to_string(&response).unwrap() + "\n";
                            let _ = write_half.write_all(line.as_bytes()).await;
                            let _ = write_half.flush().await;
                        }
                        Some("leak") => {
                            let response = json!({
                                "type": "response",
                                "id": id,
                                "success": false,
                                "error": "Authorization: Bearer secret-token-123"
                            });
                            let line = serde_json::to_string(&response).unwrap() + "\n";
                            let _ = write_half.write_all(line.as_bytes()).await;
                            let _ = write_half.flush().await;
                        }
                        _ => {
                            // Drop the connection without answering to test
                            // pending-request failure propagation.
                            break;
                        }
                    }
                }
            });

            let data = session.request("ok", json!({})).await.unwrap();
            assert_eq!(data, json!({"value": 42}));
            assert!(matches!(
                events.lock().unwrap().as_slice(),
                [SessionEvent::CwdChanged { cwd }] if cwd == "/server/cwd"
            ));
            let err = session.request("fail", json!({})).await.unwrap_err();
            assert_eq!(err, "boom");
            let err = session.request("leak", json!({})).await.unwrap_err();
            assert!(!err.contains("secret-token-123"), "{err}");
            assert!(err.contains("<redacted>"), "{err}");
            let err = session.request("drop", json!({})).await.unwrap_err();
            assert_eq!(err, "dipi serve connection closed");
            let _ = server_task.await;
            for _ in 0..50 {
                if session.is_closed() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(session.is_closed());
            assert_eq!(
                closed_messages.lock().unwrap().as_slice(),
                ["dipi serve connection closed"]
            );
            let err = session.request("ok", json!({})).await.unwrap_err();
            assert_eq!(err, "dipi serve connection closed");
        });
    }

    #[test]
    fn pending_request_fails_when_peer_closes() {
        block_on(async {
            let (client, server) = tokio::io::duplex(1024);
            let session = RemoteSession::from_stream(client);
            let server_task = tokio::spawn(async move {
                let (read_half, _write_half) = tokio::io::split(server);
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                let _ = reader.read_line(&mut line).await;
                // Returning drops both halves, closing the connection.
            });
            let err = session.request("slow", json!({})).await.unwrap_err();
            assert_eq!(err, "dipi serve connection closed");
            let _ = server_task.await;
        });
    }

    #[test]
    fn embedded_backend_is_not_remote_and_request_requires_object() {
        block_on(async {
            let (client, _server) = tokio::io::duplex(64);
            let remote = RemoteSession::from_stream(client);
            let backend = SessionBackend::Remote(remote);
            assert!(backend.is_remote());
            let err = backend.request("x", json!([])).await.unwrap_err();
            assert!(err.contains("JSON object"), "{err}");
        });
    }
}
