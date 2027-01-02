use crate::cli::CliArgs;
use crate::framing::{BoundedLineError, MAX_WIRE_FRAME_BYTES, read_bounded_line};
pub use crate::local_ipc::LocalStream;
use crate::local_ipc::{self, LocalListener};
use crate::modes;
use crate::view_model::{SessionPatch, SessionSnapshot, VIEW_PROTOCOL_VERSION, ViewItem, ViewMeta};
use crate::ws;
use dipi_ai::types::AgentMessage;
use dipi_core::agent::{AgentSession, EventBus};
use dipi_core::events::SessionEvent;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// Session event callback. The first argument is the session id carried by
/// remote event frames (server-owned session attribution); embedded events
/// pass `None`.
pub type EventCallback = Arc<dyn Fn(Option<String>, SessionEvent) + Send + Sync>;

#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum ViewFrame {
    Snapshot(SessionSnapshot),
    Patch(SessionPatch),
    ResyncRequired { session_id: String },
}
pub type ViewCallback = Arc<dyn Fn(ViewFrame) + Send + Sync>;
#[derive(Default)]
struct PendingView {
    callback: Option<ViewCallback>,
    snapshot: Option<SessionSnapshot>,
    frames: VecDeque<ViewFrame>,
    needs_resync: bool,
    partial_snapshot: Option<PartialSnapshot>,
    delivering: bool,
}

struct PartialSnapshot {
    session_id: String,
    revision: u64,
    meta: ViewMeta,
    items: Vec<ViewItem>,
}
type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;
const REMOTE_OUTGOING_QUEUE_CAPACITY: usize = 256;
pub const DEFAULT_REMOTE_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

fn remote_request_timeout(command: &str) -> Option<Duration> {
    match command {
        // These requests intentionally block for arbitrary caller-controlled
        // durations; the caller owns their cancellation/timeout policy.
        "session_bash" | "session_wait" | "session_ask" | "session_send" => None,
        _ => Some(DEFAULT_REMOTE_REQUEST_TIMEOUT),
    }
}

struct PendingRequestGuard {
    pending: PendingMap,
    id: u64,
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.id);
    }
}
/// Serialize an outgoing client request frame; frames over the shared wire
/// limit fail locally instead of being written or mutated into another frame.
fn serialize_bounded_frame(frame: &Value) -> Result<String, String> {
    let line = serde_json::to_string(frame).map_err(|e| format!("serialize request: {e}"))?;
    if line.len() <= MAX_WIRE_FRAME_BYTES {
        return Ok(line);
    }
    let command = frame
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("request");
    crate::debug_log::log_event(
        "client",
        "frame_too_large",
        json!({
            "bytes": line.len(),
            "limit": MAX_WIRE_FRAME_BYTES,
            "command": command,
        }),
    );
    Err(format!(
        "Frame too large after serialization ({} > {} bytes); reduce payload or paginate",
        line.len(),
        MAX_WIRE_FRAME_BYTES
    ))
}

type CloseCallback = Arc<dyn Fn(String) + Send + Sync>;
type SharedCloseCallback = Arc<RwLock<Option<CloseCallback>>>;

pub struct RemoteSession {
    pub tx: mpsc::Sender<Value>,
    pending: PendingMap,
    next_id: AtomicU64,
    pending_view: Arc<Mutex<PendingView>>,
    closed: Arc<AtomicBool>,
    close_callback: SharedCloseCallback,
    cancel: dipi_ai::CancelToken,
}

impl RemoteSession {
    fn new(tx: mpsc::Sender<Value>) -> Arc<Self> {
        Arc::new(Self {
            tx,
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            pending_view: Arc::new(Mutex::new(PendingView::default())),
            closed: Arc::new(AtomicBool::new(false)),
            close_callback: Arc::new(RwLock::new(None)),
            cancel: dipi_ai::CancelToken::new(),
        })
    }

    fn notify_closed(closed: &Arc<AtomicBool>, close_callback: &SharedCloseCallback) {
        Self::notify_closed_message(
            closed,
            close_callback,
            "dipi serve connection closed".into(),
        );
    }

    fn notify_closed_message(
        closed: &Arc<AtomicBool>,
        close_callback: &SharedCloseCallback,
        message: String,
    ) {
        if closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let callback = close_callback.write().unwrap().take();
        if let Some(callback) = callback {
            callback(message);
        }
    }

    fn dispatch_frame(frame: Value, pending: &PendingMap, pending_view: &Arc<Mutex<PendingView>>) {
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
            Some("snapshot_begin") => {
                let session_id = frame
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let revision = frame.get("revision").and_then(|v| v.as_u64()).unwrap_or(0);
                let Some(meta) = frame
                    .get("meta")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<ViewMeta>(v).ok())
                else {
                    return;
                };
                let mut pv = pending_view.lock().unwrap();
                pv.snapshot = None;
                pv.frames.clear();
                pv.needs_resync = false;
                pv.partial_snapshot = Some(PartialSnapshot {
                    session_id,
                    revision,
                    meta,
                    items: Vec::new(),
                });
            }
            Some("snapshot_items") => {
                let session_id = frame
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let revision = frame.get("revision").and_then(|v| v.as_u64()).unwrap_or(0);
                let Some(items) = frame.get("items").cloned() else {
                    return;
                };
                let Ok(items) = serde_json::from_value::<Vec<ViewItem>>(items) else {
                    return;
                };
                let mut pv = pending_view.lock().unwrap();
                let Some(partial) = pv.partial_snapshot.as_mut() else {
                    return;
                };
                if partial.session_id != session_id || partial.revision != revision {
                    return;
                }
                partial.items.extend(items);
            }
            Some("snapshot_end") => {
                let session_id = frame
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let revision = frame.get("revision").and_then(|v| v.as_u64()).unwrap_or(0);
                let partial = {
                    let mut pv = pending_view.lock().unwrap();
                    let Some(partial) = pv.partial_snapshot.take() else {
                        return;
                    };
                    if partial.session_id != session_id || partial.revision != revision {
                        return;
                    }
                    partial
                };
                let snapshot = SessionSnapshot {
                    protocol_version: VIEW_PROTOCOL_VERSION,
                    session_id: partial.session_id,
                    revision: partial.revision,
                    items: partial.items,
                    meta: partial.meta,
                };
                Self::deliver_view(pending_view, ViewFrame::Snapshot(snapshot));
            }
            Some("snapshot") => {
                let Some(snapshot_value) = frame.get("snapshot") else {
                    return;
                };
                let Ok(snapshot) =
                    serde_json::from_value::<SessionSnapshot>(snapshot_value.clone())
                else {
                    return;
                };
                Self::deliver_view(pending_view, ViewFrame::Snapshot(snapshot));
            }
            Some("patch") => {
                let Some(patch_value) = frame.get("patch") else {
                    return;
                };
                let Ok(patch) = serde_json::from_value::<SessionPatch>(patch_value.clone()) else {
                    return;
                };
                Self::deliver_view(pending_view, ViewFrame::Patch(patch));
            }
            Some("resync_required") => {
                let session_id = frame
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                Self::deliver_view(pending_view, ViewFrame::ResyncRequired { session_id });
            }
            _ => {}
        }
    }

    fn deliver_view(pending_view: &Arc<Mutex<PendingView>>, frame: ViewFrame) {
        let should_drain = {
            let mut pending = pending_view.lock().unwrap();
            if pending.callback.is_some() {
                pending.frames.push_back(frame);
                if pending.delivering {
                    false
                } else {
                    pending.delivering = true;
                    true
                }
            } else {
                match frame {
                    ViewFrame::Snapshot(snapshot) => {
                        pending.snapshot = Some(snapshot);
                        pending.frames.clear();
                        pending.needs_resync = false;
                    }
                    ViewFrame::Patch(patch) => {
                        if pending.frames.len() >= 512 {
                            pending.frames.clear();
                            pending.needs_resync = true;
                        } else {
                            pending.frames.push_back(ViewFrame::Patch(patch));
                        }
                    }
                    ViewFrame::ResyncRequired { .. } => {
                        pending.frames.clear();
                        pending.needs_resync = true;
                    }
                }
                false
            }
        };
        if should_drain {
            Self::drain_view(pending_view);
        }
    }

    fn drain_view(pending_view: &Arc<Mutex<PendingView>>) {
        loop {
            let next = {
                let mut pending = pending_view.lock().unwrap();
                let Some(callback) = pending.callback.clone() else {
                    pending.delivering = false;
                    return;
                };
                let Some(frame) = pending.frames.pop_front() else {
                    pending.delivering = false;
                    return;
                };
                (callback, frame)
            };
            next.0(next.1);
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
        let (tx, mut rx) = mpsc::channel::<Value>(REMOTE_OUTGOING_QUEUE_CAPACITY);
        let session = Self::new(tx);

        let pending_writer = session.pending.clone();
        let closed_writer = session.closed.clone();
        let close_cb_writer = session.close_callback.clone();
        let cancel_writer = session.cancel.clone();
        tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    _ = cancel_writer.cancelled() => break,
                    frame = rx.recv() => match frame {
                        Some(frame) => frame,
                        None => break,
                    },
                };
                let request_id = frame.get("id").and_then(Value::as_u64);
                if let Some(id) = request_id
                    && !pending_writer.lock().unwrap().contains_key(&id)
                {
                    continue;
                }
                let line = match serialize_bounded_frame(&frame) {
                    Ok(line) => line,
                    Err(message) => {
                        if let Some(id) = request_id
                            && let Some(sender) = pending_writer.lock().unwrap().remove(&id)
                        {
                            let _ = sender.send(Err(message));
                        }
                        continue;
                    }
                };
                if write_half.write_all(line.as_bytes()).await.is_err()
                    || write_half.write_all(b"\n").await.is_err()
                    || write_half.flush().await.is_err()
                {
                    break;
                }
            }
            cancel_writer.cancel();
            Self::fail_pending(&pending_writer, "dipi serve connection closed");
            Self::notify_closed(&closed_writer, &close_cb_writer);
        });

        let pending_reader = session.pending.clone();
        let pending_view_reader = session.pending_view.clone();
        let closed_reader = session.closed.clone();
        let close_cb_reader = session.close_callback.clone();
        let cancel_reader = session.cancel.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(read_half);
            let mut line: Vec<u8> = Vec::new();
            let mut close_message = "dipi serve connection closed".to_string();
            loop {
                let read_result = tokio::select! {
                    _ = cancel_reader.cancelled() => break,
                    res = read_bounded_line(&mut reader, &mut line, MAX_WIRE_FRAME_BYTES) => res,
                };
                match read_result {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(BoundedLineError::TooLarge { limit }) => {
                        close_message =
                            format!("incoming frame exceeds maximum size of {limit} bytes");
                        break;
                    }
                    Err(BoundedLineError::Io(_)) => break,
                }
                let trimmed = String::from_utf8_lossy(&line);
                let trimmed = trimmed.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                Self::dispatch_frame(frame, &pending_reader, &pending_view_reader);
            }
            cancel_reader.cancel();
            Self::fail_pending(&pending_reader, &close_message);
            Self::notify_closed_message(&closed_reader, &close_cb_reader, close_message);
        });
        session
    }

    pub fn set_view_callback(&self, callback: ViewCallback) {
        let should_drain = {
            let mut pending = self.pending_view.lock().unwrap();
            let mut frames = VecDeque::new();
            if let Some(snapshot) = pending.snapshot.take() {
                frames.push_back(ViewFrame::Snapshot(snapshot));
            }
            if pending.needs_resync {
                frames.push_back(ViewFrame::ResyncRequired {
                    session_id: String::new(),
                });
            }
            frames.append(&mut pending.frames);
            pending.needs_resync = false;
            pending.callback = Some(callback);
            pending.frames = frames;
            if pending.frames.is_empty() {
                pending.delivering = false;
                false
            } else {
                pending.delivering = true;
                true
            }
        };
        if should_drain {
            Self::drain_view(&self.pending_view);
        }
    }

    pub fn set_close_callback(&self, callback: CloseCallback) {
        let notify_immediately = {
            let mut slot = self.close_callback.write().unwrap();
            if self.closed.load(Ordering::SeqCst) {
                true
            } else {
                *slot = Some(callback.clone());
                false
            }
        };
        if notify_immediately {
            callback("dipi serve connection closed".into());
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub async fn request(&self, command: &str, args: Value) -> Result<Value, String> {
        self.request_with_timeout(command, args, remote_request_timeout(command))
            .await
    }

    pub async fn request_with_timeout(
        &self,
        command: &str,
        args: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        if self.is_closed() {
            return Err("dipi serve connection closed".to_string());
        }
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
        let guard = PendingRequestGuard {
            pending: self.pending.clone(),
            id,
        };
        let exchange = async {
            self.tx
                .send(Value::Object(frame))
                .await
                .map_err(|_| "dipi serve connection closed".to_string())?;
            receiver
                .await
                .map_err(|_| "dipi serve connection closed".to_string())?
        };
        let result = match timeout {
            Some(duration) => match tokio::time::timeout(duration, exchange).await {
                Ok(result) => result,
                Err(_) => {
                    drop(guard);
                    return Err(format!(
                        "Request timed out after {}ms: {command}",
                        duration.as_millis()
                    ));
                }
            },
            None => exchange.await,
        };
        drop(guard);
        result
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
        if let SessionBackend::Embedded(session) = self {
            let callback = callback.clone();
            session.set_events(EventBus::callback(Arc::new(move |event| {
                callback(None, event);
            })));
        }
    }

    pub fn set_view_callback(&self, callback: ViewCallback) {
        if let SessionBackend::Remote(remote) = self {
            remote.set_view_callback(callback);
        }
    }

    pub fn set_close_callback(&self, callback: CloseCallback) {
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
    pub session_id: Option<String>,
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
    init_remote_client(&remote, options, cwd).await?;
    let options_value =
        serde_json::to_value(options).map_err(|e| format!("serialize options: {e}"))?;
    let data = remote
        .request(
            "session_create",
            json!({
                "options": options_value,
                "cwd": cwd.to_string_lossy(),
            }),
        )
        .await?;
    let session_id = data
        .get("sessionId")
        .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "session_create did not return a sessionId".to_string())?
        .to_string();
    if let Err(err) = remote
        .request("session_view_subscribe", json!({"sessionId": session_id}))
        .await
    {
        // A created session must not remain orphaned when the follow-up view
        // subscription fails, but explicit open/continue/session-id selection
        // may have attached an existing session that must never be deleted.
        let may_exist_already = options.session.is_some()
            || options.continue_session
            || options.resume
            || options.session_id.is_some();
        if !may_exist_already {
            let _ = remote
                .request("session_delete", json!({"sessionId": session_id}))
                .await;
        }
        return Err(err);
    }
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
        session_id: Some(session_id),
    })
}

async fn init_remote_client(
    remote: &Arc<RemoteSession>,
    options: &CliArgs,
    cwd: &Path,
) -> Result<(), String> {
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
    Ok(())
}

async fn init_remote_unattached(
    remote: Arc<RemoteSession>,
    options: &CliArgs,
    cwd: &Path,
) -> Result<RemoteInit, String> {
    init_remote_client(&remote, options, cwd).await?;
    Ok(RemoteInit {
        backend: SessionBackend::Remote(remote),
        diagnostics: Vec::new(),
        session_id: None,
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
            let views: Arc<Mutex<Vec<ViewFrame>>> = Arc::new(Mutex::new(Vec::new()));
            let views_cb = views.clone();
            session.set_view_callback(Arc::new(move |frame| {
                views_cb.lock().unwrap().push(frame);
            }));
            let snapshot = crate::view_model::SessionSnapshot {
                protocol_version: crate::view_model::VIEW_PROTOCOL_VERSION,
                session_id: "session-42".into(),
                revision: 1,
                items: Vec::new(),
                meta: crate::view_model::ViewMeta {
                    session_id: "session-42".into(),
                    cwd: "/server/cwd".into(),
                    ..Default::default()
                },
            };
            let patch = crate::view_model::SessionPatch {
                protocol_version: crate::view_model::VIEW_PROTOCOL_VERSION,
                session_id: "session-42".into(),
                base_revision: 1,
                revision: 2,
                ops: Vec::new(),
                effects: vec![crate::view_model::ViewEffect::CwdChanged {
                    cwd: "/server/cwd".into(),
                }],
            };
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
                            let snapshot_frame = json!({
                                "type": "snapshot",
                                "snapshot": snapshot
                            });
                            let patch_frame = json!({
                                "type": "patch",
                                "patch": patch
                            });
                            let snapshot_line =
                                serde_json::to_string(&snapshot_frame).unwrap() + "\n";
                            let patch_line = serde_json::to_string(&patch_frame).unwrap() + "\n";
                            let response = json!({
                                "type": "response",
                                "id": id,
                                "success": true,
                                "data": {"value": 42}
                            });
                            let response_line = serde_json::to_string(&response).unwrap() + "\n";
                            let _ = write_half.write_all(snapshot_line.as_bytes()).await;
                            let _ = write_half.write_all(patch_line.as_bytes()).await;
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
                views.lock().unwrap().as_slice(),
                [ViewFrame::Snapshot(snapshot), ViewFrame::Patch(patch)]
                    if snapshot.session_id == "session-42" && patch.revision == 2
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

    #[test]
    fn create_remote_session_cleans_up_when_subscribe_fails() {
        block_on(async {
            let (client, server) = tokio::io::duplex(4096);
            let remote = RemoteSession::from_stream(client);
            let cwd = tempfile::tempdir().unwrap();
            let expected_cwd = cwd.path().to_string_lossy().into_owned();
            let server_task = tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(server);
                let mut reader = BufReader::new(read_half);
                let mut requests = Vec::new();
                for idx in 0..4 {
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line).await;
                    let frame: Value = serde_json::from_str(line.trim()).unwrap();
                    requests.push(frame.clone());
                    let response = if idx == 1 {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": true,
                            "data": {"sessionId": "created-sid", "state": {"sessionId": "created-sid"}}
                        })
                    } else if idx == 2 {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": false,
                            "error": "subscribe failed"
                        })
                    } else {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": true,
                            "data": {}
                        })
                    };
                    let line = serde_json::to_string(&response).unwrap() + "\n";
                    let _ = write_half.write_all(line.as_bytes()).await;
                    let _ = write_half.flush().await;
                }
                requests
            });
            let err = create_remote_session(remote, &CliArgs::default(), cwd.path())
                .await
                .err()
                .expect("subscribe failure should error");
            assert!(err.contains("subscribe failed"), "{err}");
            let requests = server_task.await.unwrap();
            assert_eq!(requests.len(), 4);
            assert_eq!(requests[0]["type"], "init_client");
            assert_eq!(requests[0]["cwd"], expected_cwd);
            assert!(requests[0]["options"].is_object());
            assert_eq!(requests[1]["type"], "session_create");
            assert_eq!(requests[2]["type"], "session_view_subscribe");
            assert_eq!(requests[3]["type"], "session_delete");
            assert_eq!(requests[3]["sessionId"], "created-sid");
        });
    }
    #[test]
    fn create_remote_session_does_not_delete_selected_existing_session_on_subscribe_failure() {
        block_on(async {
            let (client, server) = tokio::io::duplex(4096);
            let remote = RemoteSession::from_stream(client);
            let cwd = tempfile::tempdir().unwrap();
            let server_task = tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(server);
                let mut reader = BufReader::new(read_half);
                let mut requests = Vec::new();
                for idx in 0..3 {
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line).await;
                    let frame: Value = serde_json::from_str(line.trim()).unwrap();
                    requests.push(frame.clone());
                    let response = if idx == 0 {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": true,
                            "data": {}
                        })
                    } else if idx == 1 {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": true,
                            "data": {"sessionId": "existing-sid"}
                        })
                    } else {
                        json!({
                            "type": "response",
                            "id": frame["id"],
                            "success": false,
                            "error": "subscribe failed"
                        })
                    };
                    let line = serde_json::to_string(&response).unwrap() + "\n";
                    let _ = write_half.write_all(line.as_bytes()).await;
                    let _ = write_half.flush().await;
                }
                requests
            });
            let options = CliArgs {
                session: Some("existing-sid".into()),
                ..Default::default()
            };
            let err = create_remote_session(remote, &options, cwd.path())
                .await
                .err()
                .expect("subscribe failure should error");
            assert!(err.contains("subscribe failed"), "{err}");
            let requests = server_task.await.unwrap();
            assert_eq!(requests.len(), 3);
            assert_eq!(requests[0]["type"], "init_client");
            assert_eq!(requests[1]["type"], "session_create");
            assert_eq!(requests[2]["type"], "session_view_subscribe");
        });
    }

    #[test]
    fn oversized_request_fails_locally_without_writing_a_frame() {
        block_on(async {
            let (client, mut server) = tokio::io::duplex(1024);
            let session = RemoteSession::from_stream(client);
            let huge = "x".repeat(MAX_WIRE_FRAME_BYTES + 1024);
            let err = session
                .request_with_timeout(
                    "session_send",
                    json!({"data": huge}),
                    Some(Duration::from_secs(2)),
                )
                .await
                .unwrap_err();
            assert!(err.contains("Frame too large after serialization"), "{err}");
            assert!(
                session.pending.lock().unwrap().is_empty(),
                "oversized request pending entry was not cleaned up"
            );
            let mut buf = [0u8; 64];
            let received = tokio::time::timeout(
                Duration::from_millis(100),
                tokio::io::AsyncReadExt::read(&mut server, &mut buf),
            )
            .await;
            assert!(
                received.is_err(),
                "oversized request wrote bytes to the server: {:?}",
                received
            );
        });
    }

    #[test]
    fn remote_request_times_out_and_drops_pending_entry() {
        block_on(async {
            let (client, mut server) = tokio::io::duplex(1024);
            let session = RemoteSession::from_stream(client);
            let server_task = tokio::spawn(async move {
                let mut line = String::new();
                let mut reader = BufReader::new(&mut server);
                let _ = reader.read_line(&mut line).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            });
            let started = Instant::now();
            let err = session
                .request_with_timeout("slow", json!({}), Some(Duration::from_millis(60)))
                .await
                .unwrap_err();
            assert!(err.contains("timed out"), "{err}");
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(
                session.pending.lock().unwrap().is_empty(),
                "timed-out request must be removed from pending map"
            );
            server_task.abort();
        });
    }

    #[test]
    fn request_timeout_covers_blocked_outgoing_queue() {
        block_on(async {
            let (client, _server) = tokio::io::duplex(16);
            let session = RemoteSession::from_stream(client);
            let filler = Value::String("x".repeat(4096));
            for _ in 0..1024 {
                if session.tx.try_send(filler.clone()).is_err() {
                    break;
                }
            }
            assert!(
                session.tx.try_send(filler).is_err(),
                "outgoing queue should be full"
            );
            let started = Instant::now();
            let err = tokio::time::timeout(
                Duration::from_secs(2),
                session.request_with_timeout("slow", json!({}), Some(Duration::from_millis(60))),
            )
            .await
            .expect("request must honor timeout while queue is blocked")
            .unwrap_err();
            assert!(err.contains("timed out"), "{err}");
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(session.pending.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn view_callback_preserves_queued_frames_before_reentrant_delivery() {
        block_on(async {
            let (tx, _rx) = mpsc::channel(4);
            let remote = RemoteSession::new(tx);
            let snapshot = SessionSnapshot {
                protocol_version: VIEW_PROTOCOL_VERSION,
                session_id: "s".into(),
                revision: 1,
                items: Vec::new(),
                meta: ViewMeta {
                    session_id: "s".into(),
                    ..Default::default()
                },
            };
            let patch = |revision| SessionPatch {
                protocol_version: VIEW_PROTOCOL_VERSION,
                session_id: "s".into(),
                base_revision: revision - 1,
                revision,
                ops: Vec::new(),
                effects: Vec::new(),
            };
            RemoteSession::deliver_view(&remote.pending_view, ViewFrame::Snapshot(snapshot));
            RemoteSession::deliver_view(&remote.pending_view, ViewFrame::Patch(patch(2)));
            let seen: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
            let seen_cb = seen.clone();
            let triggered = Arc::new(AtomicBool::new(false));
            let triggered_cb = triggered.clone();
            let pending_view = remote.pending_view.clone();
            let patch3 = patch(3);
            remote.set_view_callback(Arc::new(move |frame| {
                let revision = match &frame {
                    ViewFrame::Snapshot(s) => s.revision,
                    ViewFrame::Patch(p) => p.revision,
                    ViewFrame::ResyncRequired { .. } => 0,
                };
                seen_cb.lock().unwrap().push(revision);
                if !triggered_cb.swap(true, Ordering::SeqCst) {
                    RemoteSession::deliver_view(&pending_view, ViewFrame::Patch(patch3.clone()));
                }
            }));
            assert_eq!(*seen.lock().unwrap(), vec![1, 2, 3]);
        });
    }

    #[test]
    fn request_after_reader_side_close_fails_immediately() {
        block_on(async {
            let (client, mut server) = tokio::io::duplex(1024);
            let session = RemoteSession::from_stream(client);
            // Close only the server->client direction; the client write side
            // remains usable but no reader can ever dispatch a response.
            server.shutdown().await.unwrap();
            for _ in 0..50 {
                if session.is_closed() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(session.is_closed(), "reader side should notice EOF");
            let err = tokio::time::timeout(
                Duration::from_millis(500),
                session.request("after_close", json!({})),
            )
            .await
            .expect("request after close must not hang")
            .unwrap_err();
            assert_eq!(err, "dipi serve connection closed");
        });
    }

    #[test]
    fn close_callback_is_never_missed_or_duplicated_across_close_race() {
        use std::sync::Barrier;
        for _ in 0..200 {
            let (tx, _rx) = mpsc::channel(4);
            let remote = RemoteSession::new(tx);
            let hits = Arc::new(AtomicU64::new(0));
            let barrier = Arc::new(Barrier::new(2));
            let r1 = remote.clone();
            let hits1 = hits.clone();
            let b1 = barrier.clone();
            let r2 = remote.clone();
            let b2 = barrier.clone();
            let t1 = std::thread::spawn(move || {
                b1.wait();
                r1.set_close_callback(Arc::new(move |_message| {
                    hits1.fetch_add(1, Ordering::SeqCst);
                }));
            });
            let t2 = std::thread::spawn(move || {
                b2.wait();
                RemoteSession::notify_closed(&r2.closed, &r2.close_callback);
            });
            t1.join().unwrap();
            t2.join().unwrap();
            assert_eq!(hits.load(Ordering::SeqCst), 1);
            assert!(remote.is_closed());
        }
    }
}

#[cfg(test)]
mod eleventh_timeout_queue_tests {
    use super::*;
    use tokio::io::AsyncBufReadExt;

    #[test]
    fn timed_out_queued_request_is_not_written_later() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (client, server) = tokio::io::duplex(64);
            let session = RemoteSession::from_stream(client);
            // Occupy the writer with a frame larger than the duplex buffer while
            // the peer is not reading.
            let blocker_session = session.clone();
            let blocker = tokio::spawn(async move {
                let _ = blocker_session
                    .request_with_timeout(
                        "blocker",
                        json!({"pad": "x".repeat(4096)}),
                        Some(Duration::from_secs(5)),
                    )
                    .await;
            });
            tokio::time::sleep(Duration::from_millis(30)).await;
            let err = session
                .request_with_timeout("timedout_cmd", json!({}), Some(Duration::from_millis(20)))
                .await
                .unwrap_err();
            assert!(err.contains("timed out"), "{err}");
            let (read_half, mut write_half) = tokio::io::split(server);
            let mut reader = BufReader::new(read_half);
            let mut seen = String::new();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while tokio::time::Instant::now() < deadline {
                let mut line = String::new();
                match tokio::time::timeout(Duration::from_millis(100), reader.read_line(&mut line))
                    .await
                {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {
                        seen.push_str(&line);
                        if seen.contains("blocker") && line.trim_end().ends_with('}') {
                            break;
                        }
                        let _ = write_half
                            .write_all(
                                b"{\"type\":\"response\",\"id\":1,\"success\":true,\"data\":{}}\n",
                            )
                            .await;
                    }
                    _ => {}
                }
            }
            assert!(!seen.contains("timedout_cmd"), "{seen}");
            blocker.abort();
            let _ = blocker.await;
        });
    }
}
