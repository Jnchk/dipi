use crate::cli::CliArgs;
use crate::modes;
use dipi_ai::types::AgentMessage;
use dipi_core::agent::{AgentSession, EventBus};
use dipi_core::events::SessionEvent;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
#[cfg(unix)]
use std::time::Duration;
use tokio::io::AsyncWriteExt;
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

pub type EventCallback = Arc<dyn Fn(SessionEvent) + Send + Sync>;
type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

pub struct RemoteSession {
    pub tx: mpsc::UnboundedSender<Value>,
    pending: PendingMap,
    next_id: AtomicU64,
    callback: Arc<RwLock<Option<EventCallback>>>,
}

impl RemoteSession {
    fn new(tx: mpsc::UnboundedSender<Value>) -> Arc<Self> {
        Arc::new(Self {
            tx,
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            callback: Arc::new(RwLock::new(None)),
        })
    }

    fn dispatch_frame(
        frame: Value,
        pending: &PendingMap,
        callback: &Arc<RwLock<Option<EventCallback>>>,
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
                    Err(frame
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown server error")
                        .to_string())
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
                let callback = callback.read().unwrap().clone();
                if let Some(callback) = callback {
                    callback(event);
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

    #[cfg(unix)]
    fn from_stream(stream: UnixStream) -> Arc<Self> {
        let (read_half, mut write_half) = stream.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let session = Self::new(tx);

        let pending_writer = session.pending.clone();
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
        });

        let pending_reader = session.pending.clone();
        let callback_reader = session.callback.clone();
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
                Self::dispatch_frame(frame, &pending_reader, &callback_reader);
            }
            Self::fail_pending(&pending_reader, "dipi serve connection closed");
        });
        session
    }

    pub fn set_event_callback(&self, callback: EventCallback) {
        *self.callback.write().unwrap() = Some(callback);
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
                    callback(event);
                })));
            }
            SessionBackend::Remote(remote) => remote.set_event_callback(callback),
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

#[cfg(unix)]
async fn try_connect(path: &Path) -> Option<UnixStream> {
    match tokio::time::timeout(Duration::from_millis(500), UnixStream::connect(path)).await {
        Ok(Ok(stream)) => Some(stream),
        _ => None,
    }
}

#[cfg(unix)]
pub async fn connect_existing(socket: &Path) -> Result<UnixStream, String> {
    try_connect(socket).await.ok_or_else(|| {
        format!(
            "no dipi serve listening at {} (start it with `dipi serve` or `systemctl --user start dipi-serve.service`)",
            socket.display()
        )
    })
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

#[cfg(unix)]
pub async fn connect_remote_session(
    options: &CliArgs,
    cwd: &Path,
    socket: &Path,
) -> Result<RemoteInit, String> {
    let stream = connect_existing(socket).await?;
    let remote = RemoteSession::from_stream(stream);
    create_remote_session(remote, options, cwd).await
}

#[cfg(unix)]
pub async fn connect_remote_unattached(
    options: &CliArgs,
    cwd: &Path,
    socket: &Path,
) -> Result<RemoteInit, String> {
    let stream = connect_existing(socket).await?;
    let remote = RemoteSession::from_stream(stream);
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
