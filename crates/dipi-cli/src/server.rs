use crate::backend;
use crate::cli::CliArgs;
use crate::local_ipc;
use crate::web_auth::{self, AuthState};
use crate::ws;
use dipi_ai::CancelToken;
use dipi_client::framing::{BoundedLineError, MAX_WIRE_FRAME_BYTES, read_bounded_line};
use dipi_hub::broadcaster::ViewSink;
use dipi_hub::hub::SessionEntry as HubSessionEntry;
use dipi_hub::rpc::{RpcLaunchContext, dispatch_rpc};
use dipi_hub::{Hub, HubBuilder};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

#[derive(Debug, Clone)]
struct ServeOptions {
    socket: PathBuf,
    http: Option<String>,
    token: Option<String>,
    agent_dir: Option<PathBuf>,
    verbose: bool,
    help: bool,
}

fn serve_help() -> &'static str {
    "dipi serve - shared session daemon for dipi TUI and remote clients

Usage:
  dipi serve [options]
  dipi serve status [--socket <path>]   Show local daemon status and live sessions
  dipi serve stop [--socket <path>]     Ask the local daemon to shut down

Options:
  --socket <path>    Local endpoint path (default: $DIPI_SOCKET or
                     $XDG_RUNTIME_DIR/dipi/serve.sock, else temp dir). Unix uses
                     a Unix domain socket; Windows derives a named pipe from
                     this path.
  --http <addr>      Enable HTTP + WebSocket listener for remote clients (e.g.
                     127.0.0.1:8765); the browser Web UI is not served
  --token <token>    Auth token for HTTP/WebSocket clients (default: env
                     DIPI_SERVE_TOKEN or persisted <socket>.token file)
  --agent-dir <dir>  Default config directory for remote sessions
  --verbose          Enable structured debug log at <agent-dir>/logs/debug.jsonl
  -h, --help         Show this help

  Structured debug logging is off by default; enable it with --verbose or
  DIPI_DEBUG_LOG=1 (default file <agent-dir>/logs/debug.jsonl), `stderr`, or an
  explicit file path. Events are JSONL, timestamped, and redacted before writing.

Notes:
  Local TUI clients connect to the Unix socket (or Windows named pipe) and the
  TUI auto-starts this daemon when tui.json autoStartServe is enabled and no
  daemon is listening. Remote TUI clients use `dipi --host <host:port> --token
  <token>` against the HTTP/WebSocket listener. HTTP/WebSocket is disabled unless
  --http is given. /health reports readiness and /ws speaks the JSON protocol
  with token auth; no browser Web UI page is included. Browser clients can
  exchange the token for an HttpOnly session cookie via POST /auth/login
  (12h sliding), probe/renew it via GET /auth/session, and clear it via
  POST /auth/logout; /ws accepts Bearer, ?token=, or that cookie. Bind to 127.0.0.1 and
  use an SSH tunnel or TLS reverse proxy for remote access."
}

fn parse_serve_options(args: &[String]) -> Result<ServeOptions, String> {
    let mut opts = ServeOptions {
        socket: backend::default_socket_path(),
        http: None,
        token: None,
        agent_dir: None,
        verbose: false,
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
            "--verbose" => opts.verbose = true,
            "--help" | "-h" => opts.help = true,
            other => return Err(format!("Unknown serve option: {other}")),
        }
        i += 1;
    }
    Ok(opts)
}

use crate::modes::{response_error, response_success};

fn response_error_with_code(
    id: Option<Value>,
    command: &str,
    code: &str,
    message: impl Into<String>,
) -> Value {
    let mut value = response_error(id, command, message);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("errorCode".into(), json!(code));
    }
    value
}

async fn hub_rpc(hub: &Arc<Hub>, launch: &RpcLaunchContext, value: Value) -> Value {
    dispatch_rpc(hub, &dipi_hub::Requester::User, launch, value).await
}
#[cfg(unix)]
fn set_private_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_private_permissions(_path: &Path, _mode: u32) {}

const OUT_QUEUE_CAPACITY: usize = 256;

/// Serialize one server frame, never emitting more than the shared wire frame
/// limit. Oversized responses turn into an explicit structured error instead
/// of silently disconnecting WS clients or allocating unbounded UDS lines.
fn serialize_server_frame(frame: Value) -> Option<String> {
    let line = match serde_json::to_string(&frame) {
        Ok(line) => line,
        Err(_) => return None,
    };
    if line.len() <= MAX_WIRE_FRAME_BYTES {
        return Some(line);
    }
    let id = frame.get("id").cloned();
    let command = frame
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("response")
        .to_string();
    crate::debug_log::log_event(
        "serve",
        "frame_too_large",
        json!({"bytes": line.len(), "limit": MAX_WIRE_FRAME_BYTES, "command": command}),
    );
    let error = response_error(
        id,
        &command,
        format!(
            "Frame too large after serialization ({} > {} bytes); reduce payload or paginate",
            line.len(),
            MAX_WIRE_FRAME_BYTES
        ),
    );
    serde_json::to_string(&error).ok()
}
const MAX_HTTP_CONNECTIONS: usize = 128;
#[cfg(test)]
const HTTP_IO_TIMEOUT: Duration = Duration::from_millis(200);
#[cfg(not(test))]
const HTTP_IO_TIMEOUT: Duration = Duration::from_secs(10);
const OUT_HIGH_BUDGET_BYTES: usize = MAX_WIRE_FRAME_BYTES + 4 * 1024 * 1024;
const OUT_BULK_BUDGET_BYTES: usize = MAX_WIRE_FRAME_BYTES + 4 * 1024 * 1024;
const OUT_SEND_TIMEOUT: Duration = Duration::from_secs(5);

struct OutFrame {
    line: String,
    _permit: OwnedSemaphorePermit,
}

/// Per-connection outbound queue with separate high-priority (RPC responses /
/// control) and bulk (view snapshot/patch) byte budgets. A slow client cannot
/// make memory grow without bound; bulk frames are dropped with degradation for
/// resync, while RPC responses wait up to a timeout and then close the
/// connection instead of being silently lost.
#[derive(Clone)]
struct OutQueue {
    high_tx: mpsc::Sender<OutFrame>,
    bulk_tx: mpsc::Sender<OutFrame>,
    high_budget: Arc<Semaphore>,
    bulk_budget: Arc<Semaphore>,
    closed: Arc<AtomicBool>,
    cancel: CancelToken,
    pending: Arc<AtomicUsize>,
    drained: Arc<tokio::sync::Notify>,
}

impl OutQueue {
    fn new(cancel: CancelToken) -> (Self, mpsc::Receiver<OutFrame>, mpsc::Receiver<OutFrame>) {
        Self::with_budgets(cancel, OUT_HIGH_BUDGET_BYTES, OUT_BULK_BUDGET_BYTES)
    }

    fn with_budgets(
        cancel: CancelToken,
        high_budget_bytes: usize,
        bulk_budget_bytes: usize,
    ) -> (Self, mpsc::Receiver<OutFrame>, mpsc::Receiver<OutFrame>) {
        let (high_tx, high_rx) = mpsc::channel(OUT_QUEUE_CAPACITY);
        let (bulk_tx, bulk_rx) = mpsc::channel(OUT_QUEUE_CAPACITY);
        (
            Self {
                high_tx,
                bulk_tx,
                high_budget: Arc::new(Semaphore::new(high_budget_bytes)),
                bulk_budget: Arc::new(Semaphore::new(bulk_budget_bytes)),
                closed: Arc::new(AtomicBool::new(false)),
                cancel,
                pending: Arc::new(AtomicUsize::new(0)),
                drained: Arc::new(tokio::sync::Notify::new()),
            },
            high_rx,
            bulk_rx,
        )
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn close(&self) {
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.cancel.cancel();
        }
    }

    fn frame_done(&self) {
        let prev = self.pending.fetch_sub(1, Ordering::SeqCst);
        if prev <= 1 {
            self.drained.notify_waiters();
        }
    }

    async fn send_high(&self, frame: Value) -> bool {
        if self.is_closed() {
            return false;
        }
        let Some(line) = serialize_server_frame(frame) else {
            return false;
        };
        let bytes = line.len();
        if bytes > OUT_HIGH_BUDGET_BYTES {
            crate::debug_log::log_event(
                "serve",
                "out_frame_too_large",
                json!({"bytes": bytes, "limit": OUT_HIGH_BUDGET_BYTES}),
            );
            self.close();
            return false;
        }
        let permit = match tokio::time::timeout(
            OUT_SEND_TIMEOUT,
            self.high_budget.clone().acquire_many_owned(bytes as u32),
        )
        .await
        {
            Ok(Ok(permit)) => permit,
            _ => {
                crate::debug_log::log_event(
                    "serve",
                    "slow_client_disconnect",
                    json!({"bytes": bytes, "reason": "response queue full"}),
                );
                self.close();
                return false;
            }
        };
        self.pending.fetch_add(1, Ordering::SeqCst);
        let frame = OutFrame {
            line,
            _permit: permit,
        };
        match tokio::time::timeout(OUT_SEND_TIMEOUT, self.high_tx.send(frame)).await {
            Ok(Ok(())) => true,
            _ => {
                self.frame_done();
                crate::debug_log::log_event(
                    "serve",
                    "slow_client_disconnect",
                    json!({"reason": "writer stuck"}),
                );
                self.close();
                false
            }
        }
    }

    fn try_send_bulk(&self, frame: Value) -> bool {
        if self.is_closed() {
            return false;
        }
        let Some(line) = serialize_server_frame(frame) else {
            return false;
        };
        let bytes = line.len();
        if bytes > OUT_BULK_BUDGET_BYTES {
            return false;
        }
        let Ok(permit) = self
            .bulk_budget
            .clone()
            .try_acquire_many_owned(bytes as u32)
        else {
            return false;
        };
        self.pending.fetch_add(1, Ordering::SeqCst);
        let frame = OutFrame {
            line,
            _permit: permit,
        };
        if self.bulk_tx.try_send(frame).is_ok() {
            true
        } else {
            self.frame_done();
            false
        }
    }

    async fn wait_drained(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            if self.pending.load(Ordering::SeqCst) == 0 {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pending.load(Ordering::SeqCst) == 0 {
                return;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return;
            }
        }
    }
}

const MAX_WS_FRAGMENTED_BYTES: usize = 32 * 1024 * 1024;

impl ViewSink for OutQueue {
    fn try_send_bulk(&self, frame: Value) -> bool {
        OutQueue::try_send_bulk(self, frame)
    }
    fn is_closed(&self) -> bool {
        OutQueue::is_closed(self)
    }
}

const NORMAL_REQUEST_QUEUE_CAPACITY: usize = 64;
const PER_CONNECTION_INFLIGHT: usize = 16;

struct ConnState {
    subscription_id: Option<u64>,
    view_entry: Option<Arc<HubSessionEntry>>,
    viewed_session_id: Option<String>,
    launch_options: Option<CliArgs>,
    launch_cwd: Option<PathBuf>,
}

struct ConnHandler {
    hub: Arc<Hub>,
    out: OutQueue,
    state: Arc<Mutex<ConnState>>,
    cancel: CancelToken,
    inflight: Arc<Semaphore>,
}

const SPAWNABLE_COMMANDS: &[&str] = &[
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

fn is_control_command(command: &str) -> bool {
    matches!(
        command,
        "ping"
            | "session_abort"
            | "session_answer_question"
            | "session_queue"
            | "session_compact"
            | "session_view_request_snapshot"
            | "session_view_unsubscribe"
            | "shutdown"
    )
}

impl ConnHandler {
    fn new(hub: Arc<Hub>, out: OutQueue, cancel: CancelToken) -> Self {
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

    fn detach(&self) {
        let (entry, sub_id) = {
            let mut state = self.state.lock().unwrap();
            state.viewed_session_id = None;
            (state.view_entry.take(), state.subscription_id.take())
        };
        if let (Some(entry), Some(id)) = (entry, sub_id) {
            entry.broadcaster.unsubscribe(id);
        }
    }

    fn launch_context(&self) -> RpcLaunchContext {
        let state = self.state.lock().unwrap();
        RpcLaunchContext {
            options: state.launch_options.clone(),
            cwd: state.launch_cwd.clone(),
        }
    }

    async fn send_rpc(&self, command: &str, started: Instant, response: Value) {
        let elapsed = started.elapsed();
        let success = response
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if elapsed >= Duration::from_millis(50) || !success {
            let bytes = serde_json::to_string(&response)
                .map(|v| v.len())
                .unwrap_or(0);
            crate::debug_log::log_event(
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

    async fn switch_view(&self, entry: Arc<HubSessionEntry>) {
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

    async fn spawn_worker(&self, command: String, value: Value, started: Instant) {
        let launch = self.launch_context();
        let session_id = value
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let entry = self
            .hub
            .resolve_live(&session_id)
            .await
            .map(|(entry, _)| entry);
        if command == "session_bash" && entry.is_none() {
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
            crate::debug_log::log_event(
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
        let hub = self.hub.clone();
        let command_for_task = command.clone();
        let id = value.get("id").cloned();
        tokio::spawn(async move {
            let mut cancel_fut = Box::pin(cancel.cancelled());
            let mut work = Box::pin(hub_rpc(&hub, &launch, value));
            let result = match futures_util::future::select(work.as_mut(), cancel_fut.as_mut())
                .await
            {
                futures_util::future::Either::Left((result, _)) => result,
                futures_util::future::Either::Right((_, _)) => {
                    if command_for_task == "session_bash" {
                        if let Some(entry) = entry {
                            entry.session.abort_bash();
                            match tokio::time::timeout(Duration::from_secs(5), work.as_mut()).await
                            {
                                Ok(result) => result,
                                Err(_) => return,
                            }
                        } else {
                            return;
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
                crate::debug_log::log_event(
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

    async fn handle_control(&self, command: &str, value: Value) {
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
                crate::debug_log::log_event("serve", "shutdown_requested", json!({}));
                self.send_rpc(command, started, response_success(id, "shutdown", None))
                    .await;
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

    async fn dispatch_request(&self, value: Value) {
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
                let cwd_path = if cwd.is_empty() {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                } else {
                    PathBuf::from(cwd)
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
                        let exists = dipi_core::session::resolve_session_path(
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
                    .or_else(|| value.get("sessionPath"))
                    .or_else(|| value.get("path"))
                    .and_then(|v| v.as_str())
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
                // Match the same session-id prefix semantics as Hub::find_live so
                // a unique prefix cannot bypass the viewed-session guard.
                let is_viewed = viewed_sid.as_deref().is_some_and(|sid| {
                    !target.is_empty() && (sid == target || sid.starts_with(&target))
                }) || (!viewed_file.is_empty()
                    && (viewed_file == target
                        || std::fs::canonicalize(&viewed_file).ok()
                            == std::fs::canonicalize(&target).ok()));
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

async fn route_connection_value(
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
            crate::debug_log::log_event("serve", "request_queue_full", json!({"command": command}));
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

async fn run_local_connection<S>(stream: S, hub: Arc<Hub>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let cancel = CancelToken::new();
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
                crate::debug_log::log_event(
                    "serve",
                    "frame_too_large",
                    json!({"limit": limit, "transport": "local"}),
                );
                report_oversize = true;
                break;
            }
            Some(Ok(_)) => {}
        }
        let trimmed = String::from_utf8_lossy(&line);
        let trimmed = trimmed.trim();
        if trimmed.is_empty() {
            continue;
        }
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
}

// ---------------------------------------------------------------------------
// HTTP + WebSocket server (minimal RFC6455 text frames, no external WS crate)
// ---------------------------------------------------------------------------

fn random_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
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
    let token_path = local_ipc::token_path_for_socket(socket);
    if let Ok(existing) = std::fs::read_to_string(&token_path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let token = random_token();
    if let Some(parent) = token_path.parent() {
        let _ = dipi_ai::util::ensure_private_dir(parent);
    }
    let _ = dipi_ai::util::write_private_file(&token_path, token.as_bytes());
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

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    /// Bytes already read past the header terminator (start of the body).
    body_prefix: Vec<u8>,
}

async fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("read HTTP request: {e}"))?;
        if n == 0 {
            return Err("connection closed before HTTP headers".into());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return Err("HTTP headers too large".into());
        }
    };
    let text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let body_prefix = buf[header_end + 4..].to_vec();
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
    Ok(HttpRequest {
        method,
        path,
        headers,
        body_prefix,
    })
}

async fn read_http_body(
    stream: &mut TcpStream,
    req: &HttpRequest,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let len = req
        .headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if len > limit {
        return Err("request body too large".into());
    }
    let mut body = req.body_prefix.clone();
    if body.len() > len {
        body.truncate(len);
    }
    while body.len() < len {
        let mut tmp = vec![0u8; (len - body.len()).min(4096)];
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("read HTTP body: {e}"))?;
        if n == 0 {
            return Err("connection closed before HTTP body".into());
        }
        body.extend_from_slice(&tmp[..n]);
    }
    Ok(body)
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    write_http_response_with_headers(stream, status, content_type, &[], body).await
}

async fn write_http_response_with_headers(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> std::io::Result<()> {
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        response.push_str(name);
        response.push_str(": ");
        response.push_str(value);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    response.push_str(body);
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

async fn run_ws_connection(
    mut read_half: tokio::net::tcp::OwnedReadHalf,
    write_half: tokio::net::tcp::OwnedWriteHalf,
    hub: Arc<Hub>,
) {
    let write_half = Arc::new(tokio::sync::Mutex::new(write_half));
    let cancel = CancelToken::new();
    let (out, mut high_rx, mut bulk_rx) = OutQueue::new(cancel.clone());
    let writer_out = out.clone();
    let writer_write = write_half.clone();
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
            let bytes = ws::ws_frame(0x1, frame.line.as_bytes());
            let mut write = writer_write.lock().await;
            let ok = write.write_all(&bytes).await.is_ok() && write.flush().await.is_ok();
            drop(write);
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
    let mut fragmented: Vec<u8> = Vec::new();
    let mut report_oversize = false;
    let read_cancel = cancel.clone();
    let cancel_fut = read_cancel.cancelled();
    futures_util::pin_mut!(cancel_fut);
    loop {
        let read_fut = ws::read_ws_frame_checked(&mut read_half);
        futures_util::pin_mut!(read_fut);
        let frame = match futures_util::future::select(read_fut, cancel_fut.as_mut()).await {
            futures_util::future::Either::Right(_) => break,
            futures_util::future::Either::Left((Ok(Some(frame)), _)) => frame,
            futures_util::future::Either::Left((Ok(None) | Err(ws::WsReadError::Io), _)) => break,
            futures_util::future::Either::Left((Err(ws::WsReadError::TooLarge), _)) => {
                crate::debug_log::log_event(
                    "serve",
                    "frame_too_large",
                    json!({"limit": MAX_WS_FRAGMENTED_BYTES, "transport": "websocket"}),
                );
                report_oversize = true;
                break;
            }
        };
        let (fin, opcode, payload) = frame;
        match opcode {
            0x8 => {
                let mut write = write_half.lock().await;
                let _ = write.write_all(&ws::ws_frame(0x8, &payload)).await;
                let _ = write.flush().await;
                break;
            }
            0x9 => {
                let mut write = write_half.lock().await;
                let _ = write.write_all(&ws::ws_frame(0xA, &payload)).await;
                let _ = write.flush().await;
            }
            0xA => {}
            0x1 | 0x2 => {
                if fin && opcode == 0x1 {
                    let text = String::from_utf8_lossy(&payload);
                    if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
                        route_connection_value(&handler, &normal_tx, value).await;
                    } else {
                        let _ = handler
                            .out
                            .send_high(response_error(None, "parse", "Failed to parse request"))
                            .await;
                    }
                } else if fin {
                    if payload.len() > MAX_WS_FRAGMENTED_BYTES {
                        report_oversize = true;
                        break;
                    }
                    fragmented = payload;
                    let text = String::from_utf8_lossy(&fragmented);
                    if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
                        route_connection_value(&handler, &normal_tx, value).await;
                    }
                    fragmented = Vec::new();
                } else {
                    if payload.len() > MAX_WS_FRAGMENTED_BYTES {
                        report_oversize = true;
                        break;
                    }
                    fragmented = payload;
                }
            }
            0x0 => {
                if fragmented.len().saturating_add(payload.len()) > MAX_WS_FRAGMENTED_BYTES {
                    report_oversize = true;
                    break;
                }
                fragmented.extend_from_slice(&payload);
                if fin {
                    let text = String::from_utf8_lossy(&fragmented);
                    if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
                        route_connection_value(&handler, &normal_tx, value).await;
                    }
                    fragmented = Vec::new();
                }
            }
            _ => {}
        }
    }
    if report_oversize {
        let _ = handler
            .out
            .send_high(response_error(
                None,
                "parse",
                format!("Frame too large (limit {MAX_WS_FRAGMENTED_BYTES} bytes)"),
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
}

async fn handle_http_connection(
    mut stream: TcpStream,
    hub: Arc<Hub>,
    token: String,
    auth: Arc<AuthState>,
) {
    let req = match tokio::time::timeout(HTTP_IO_TIMEOUT, read_http_request(&mut stream)).await {
        Ok(Ok(req)) => req,
        _ => return,
    };
    let route = req.path.split('?').next().unwrap_or("/");
    match (req.method.as_str(), route) {
        ("GET", "/health") => {
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                r#"{"ok":true,"service":"dipi-serve"}"#,
            )
            .await;
        }
        ("POST", "/auth/login") => {
            let content_type = req.headers.get("content-type").cloned();
            let body = match tokio::time::timeout(
                HTTP_IO_TIMEOUT,
                read_http_body(&mut stream, &req, web_auth::MAX_LOGIN_BODY_BYTES),
            )
            .await
            {
                Ok(Ok(body)) => body,
                _ => {
                    let _ = write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json",
                        r#"{"error":"bad request"}"#,
                    )
                    .await;
                    return;
                }
            };
            let given =
                web_auth::parse_login_token(&body, content_type.as_deref()).unwrap_or_default();
            if given.is_empty() || !web_auth::constant_time_eq(given.as_bytes(), token.as_bytes()) {
                let _ = write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"invalid token"}"#,
                )
                .await;
                return;
            }
            let ticket = auth.issue();
            let cookie = web_auth::set_cookie_header(&ticket, web_auth::SESSION_TTL.as_secs());
            let _ = write_http_response_with_headers(
                &mut stream,
                "200 OK",
                "application/json",
                &[("Set-Cookie", cookie.as_str())],
                r#"{"ok":true}"#,
            )
            .await;
        }
        ("GET", "/auth/session") => {
            let Some(ticket) = web_auth::session_ticket(&req.headers) else {
                let _ = write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"unauthorized"}"#,
                )
                .await;
                return;
            };
            if !auth.validate(&ticket) {
                let _ = write_http_response_with_headers(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    &[("Set-Cookie", web_auth::clear_cookie_header().as_str())],
                    r#"{"error":"unauthorized"}"#,
                )
                .await;
                return;
            }
            let cookie = web_auth::set_cookie_header(&ticket, web_auth::SESSION_TTL.as_secs());
            let _ = write_http_response_with_headers(
                &mut stream,
                "200 OK",
                "application/json",
                &[("Set-Cookie", cookie.as_str())],
                r#"{"ok":true}"#,
            )
            .await;
        }
        ("POST", "/auth/logout") => {
            if let Some(ticket) = web_auth::session_ticket(&req.headers) {
                auth.revoke(&ticket);
            }
            let _ = write_http_response_with_headers(
                &mut stream,
                "200 OK",
                "application/json",
                &[("Set-Cookie", web_auth::clear_cookie_header().as_str())],
                r#"{"ok":true}"#,
            )
            .await;
        }
        ("GET", "/ws") => {
            let bearer_tok = req
                .headers
                .get("authorization")
                .and_then(|v| v.strip_prefix("Bearer ").map(str::to_string));
            let query_tok = query_token(&req.path);
            let token_ok = [bearer_tok, query_tok]
                .into_iter()
                .flatten()
                .any(|given| web_auth::constant_time_eq(given.as_bytes(), token.as_bytes()));
            let cookie_ok = web_auth::session_ticket(&req.headers)
                .map(|ticket| auth.validate(&ticket))
                .unwrap_or(false);
            if !token_ok && !cookie_ok {
                let _ = write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"invalid token"}"#,
                )
                .await;
                return;
            }
            let Some(key) = req.headers.get("sec-websocket-key").cloned() else {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    r#"{"error":"missing Sec-WebSocket-Key"}"#,
                )
                .await;
                return;
            };
            let accept = ws::ws_accept_key(&key);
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
        ("GET" | "POST", "/health" | "/auth/login" | "/auth/session" | "/auth/logout" | "/ws") => {
            let _ = write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                "application/json",
                r#"{"error":"method not allowed"}"#,
            )
            .await;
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

fn parse_control_socket(args: &[String]) -> Result<PathBuf, String> {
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

async fn serve_status(args: &[String]) -> i32 {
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

async fn serve_stop(args: &[String]) -> i32 {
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

async fn shutdown_hub_sessions(hub: &Arc<Hub>) {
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
    let debug_agent_dir = opts
        .agent_dir
        .clone()
        .unwrap_or_else(dipi_core::config::default_agent_dir);
    crate::debug_log::init_global(Some(&debug_agent_dir), opts.verbose);
    crate::debug_log::log_event(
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
    {
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!(
                "Error: cannot create socket directory {}: {e}",
                parent.display()
            );
            return 1;
        }
        set_private_permissions(parent, 0o700);
    }
    if local_ipc::try_connect_local(&socket, Duration::from_millis(500))
        .await
        .is_some()
    {
        eprintln!("dipi serve is already running at {}", socket.display());
        return 0;
    }
    #[cfg(unix)]
    if socket.exists() {
        let _ = std::fs::remove_file(&socket);
    }
    let mut local_listener = match backend::bind_local_listener(&socket) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("Error: cannot bind {}: {e}", socket.display());
            return 1;
        }
    };
    set_private_permissions(&socket, 0o600);
    dipi_hub::set_debug_logger(Arc::new(|event, fields| {
        crate::debug_log::log_event("session_control", event, fields);
    }));
    let cwd_for_policy = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let policy_agent_dir = opts
        .agent_dir
        .clone()
        .unwrap_or_else(dipi_core::config::default_agent_dir);
    let (serve_settings, _) =
        dipi_core::config::load_settings(&policy_agent_dir, &cwd_for_policy, true);
    let policy = serve_settings
        .extra
        .get("sessionControl")
        .cloned()
        .and_then(|v| serde_json::from_value::<dipi_hub::SessionControlPolicy>(v).ok())
        .unwrap_or_default();
    let hub = match HubBuilder::new()
        .agent_dir(opts.agent_dir.clone())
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

    let http_token = if let Some(addr) = &opts.http {
        let token = match resolve_http_token(opts.token.clone(), &socket) {
            Ok(token) => token,
            Err(e) => {
                eprintln!(
                    "Error: cannot resolve HTTP token: {}",
                    dipi_ai::redact::redact_sensitive(&e)
                );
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
            println!(
                "Token: <redacted> (see {} or pass --token)",
                local_ipc::token_path_for_socket(&socket).display()
            );
        }
        let hub_http = hub.clone();
        let token_http = token.clone();
        let auth_http: Arc<AuthState> = Arc::new(AuthState::new());
        let http_limiter = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let Ok(permit) = http_limiter.clone().try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let hub = hub_http.clone();
                        let token = token_http.clone();
                        let auth = auth_http.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            handle_http_connection(stream, hub, token, auth).await;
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
    crate::debug_log::log_event(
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

    #[cfg(unix)]
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    let shutdown_token = hub.inner.shutdown.clone();
    loop {
        #[cfg(unix)]
        let accept = {
            if let Some(sigterm) = sigterm.as_mut() {
                tokio::select! {
                    accepted = local_listener.accept() => Some(accepted),
                    _ = sigterm.recv() => None,
                    _ = shutdown_token.cancelled() => None,
                }
            } else {
                tokio::select! {
                    accepted = local_listener.accept() => Some(accepted),
                    _ = shutdown_token.cancelled() => None,
                }
            }
        };
        #[cfg(not(unix))]
        let accept = {
            tokio::select! {
                accepted = local_listener.accept() => Some(accepted),
                _ = shutdown_token.cancelled() => None,
            }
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
                let hub = hub.clone();
                tokio::spawn(async move {
                    run_local_connection(stream, hub).await;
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
    fn outbound_queue_enforces_byte_budgets_and_notifies_drain() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let cancel = CancelToken::new();
            let (out, _high_rx, mut bulk_rx) = OutQueue::with_budgets(cancel.clone(), 4096, 300);
            let small = json!({"type": "response", "success": true, "data": "x"});
            assert!(out.try_send_bulk(small.clone()));
            assert_eq!(out.pending.load(Ordering::SeqCst), 1);
            let too_big = json!({"type": "response", "success": true, "data": "x".repeat(1000)});
            assert!(!out.try_send_bulk(too_big));
            let frame = bulk_rx.recv().await.expect("queued bulk frame");
            out.frame_done();
            assert_eq!(out.pending.load(Ordering::SeqCst), 0);
            out.wait_drained(Duration::from_millis(50)).await;
            drop(frame);
            assert!(out.send_high(small).await);
            out.close();
            assert!(cancel.is_cancelled());
            assert!(out.is_closed());
        });
    }

    async fn spawn_test_http(token: &str) -> (std::net::SocketAddr, Arc<AuthState>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "dipi-server-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let hub = HubBuilder::new()
            .agent_dir(Some(dir))
            .build()
            .await
            .unwrap();
        let auth = Arc::new(AuthState::new());
        let token = token.to_string();
        let auth_loop = auth.clone();
        let limiter = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Ok(permit) = limiter.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let hub = hub.clone();
                let token = token.clone();
                let auth = auth_loop.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_http_connection(stream, hub, token, auth).await;
                });
            }
        });
        (addr, auth)
    }

    async fn send_raw(addr: std::net::SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn read_head(addr: std::net::SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    fn cookie_from(response: &str) -> String {
        response
            .lines()
            .find_map(|line| {
                line.strip_prefix("Set-Cookie: ")
                    .and_then(|v| v.split(';').next())
                    .map(str::to_string)
            })
            .unwrap_or_default()
    }

    #[test]
    fn http_auth_login_session_logout_and_cookie_hooks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (addr, auth) = spawn_test_http("s3cret").await;

            let health = send_raw(
                addr,
                "GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert!(health.starts_with("HTTP/1.1 200 OK"), "{health}");
            assert!(health.contains(r#"{"ok":true,"service":"dipi-serve"}"#));

            let wrong = send_raw(
                addr,
                "POST /auth/login HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"token\":\"nope\"}",
            )
            .await;
            assert!(wrong.starts_with("HTTP/1.1 401 Unauthorized"), "{wrong}");
            assert!(!wrong.contains("Set-Cookie"));
            assert!(auth.is_empty());

            let body = r#"{"token":"s3cret"}"#;
            let login_req = format!(
                "POST /auth/login HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let login = send_raw(addr, &login_req).await;
            assert!(login.starts_with("HTTP/1.1 200 OK"), "{login}");
            assert!(login.contains("HttpOnly"), "{login}");
            assert!(login.contains("Secure"), "{login}");
            assert!(login.contains("SameSite=Strict"), "{login}");
            assert!(login.contains("Path=/"), "{login}");
            assert!(login.contains("Max-Age=43200"), "{login}");
            let cookie = cookie_from(&login);
            assert!(cookie.starts_with("dipi_session="), "{login}");
            assert_eq!(auth.len(), 1);

            let session_req = format!(
                "GET /auth/session HTTP/1.1\r\nHost: x\r\nCookie: theme=dark; {cookie}\r\nConnection: close\r\n\r\n"
            );
            let session = send_raw(addr, &session_req).await;
            assert!(session.starts_with("HTTP/1.1 200 OK"), "{session}");
            assert!(session.contains("Max-Age=43200"), "{session}");
            assert!(
                session.contains(&format!("dipi_session={}", cookie.split('=').nth(1).unwrap())),
                "{session}"
            );

            let no_cookie = send_raw(
                addr,
                "GET /auth/session HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert!(no_cookie.starts_with("HTTP/1.1 401 Unauthorized"), "{no_cookie}");

            let bad_cookie = send_raw(
                addr,
                "GET /auth/session HTTP/1.1\r\nHost: x\r\nCookie: dipi_session=bogus\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert!(bad_cookie.starts_with("HTTP/1.1 401 Unauthorized"), "{bad_cookie}");

            let logout_req = format!(
                "POST /auth/logout HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let logout = send_raw(addr, &logout_req).await;
            assert!(logout.starts_with("HTTP/1.1 200 OK"), "{logout}");
            assert!(logout.contains("Max-Age=0"), "{logout}");
            assert!(auth.is_empty());

            let after_logout = send_raw(addr, &session_req).await;
            assert!(
                after_logout.starts_with("HTTP/1.1 401 Unauthorized"),
                "{after_logout}"
            );

            let unknown = send_raw(
                addr,
                "GET /nope HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert!(unknown.starts_with("HTTP/1.1 404 Not Found"), "{unknown}");
            let wrong_method = send_raw(
                addr,
                "GET /auth/login HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert!(
                wrong_method.starts_with("HTTP/1.1 405 Method Not Allowed"),
                "{wrong_method}"
            );
        });
    }

    #[test]
    fn ws_accepts_cookie_bearer_and_query_token() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (addr, _auth) = spawn_test_http("s3cret").await;
            let login = send_raw(
                addr,
                "POST /auth/login HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"token\":\"s3cret\"}",
            )
            .await;
            let cookie = cookie_from(&login);
            assert!(cookie.starts_with("dipi_session="), "{login}");

            let handshake = |extra: &str| {
                format!(
                    "GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
                )
            };

            let none = send_raw(addr, &handshake("")).await;
            assert!(none.starts_with("HTTP/1.1 401 Unauthorized"), "{none}");

            let forged = send_raw(addr, &handshake("Cookie: dipi_session=forged\r\n")).await;
            assert!(forged.starts_with("HTTP/1.1 401 Unauthorized"), "{forged}");

            let with_cookie = read_head(
                addr,
                &handshake(&format!("Cookie: theme=dark; {cookie}\r\n")),
            )
            .await;
            assert!(
                with_cookie.starts_with("HTTP/1.1 101 Switching Protocols"),
                "{with_cookie}"
            );
            assert!(with_cookie.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));

            let with_bearer = read_head(addr, &handshake("Authorization: Bearer s3cret\r\n")).await;
            assert!(
                with_bearer.starts_with("HTTP/1.1 101 Switching Protocols"),
                "{with_bearer}"
            );

            let with_query = read_head(addr, &handshake("")).await;
            assert!(with_query.starts_with("HTTP/1.1 401 Unauthorized"));
            let mut query_handshake = "GET /ws?token=s3cret HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n".to_string();
            let with_query = read_head(addr, &query_handshake).await;
            assert!(
                with_query.starts_with("HTTP/1.1 101 Switching Protocols"),
                "{with_query}"
            );
            query_handshake.clear();

            // A revoked ticket no longer authorizes /ws.
            let logout = send_raw(
                addr,
                &format!(
                    "POST /auth/logout HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            assert!(logout.starts_with("HTTP/1.1 200 OK"), "{logout}");
            let after = send_raw(addr, &handshake(&format!("Cookie: {cookie}\r\n"))).await;
            assert!(after.starts_with("HTTP/1.1 401 Unauthorized"), "{after}");
        });
    }

    #[test]
    fn sha1_and_websocket_accept_match_rfc_examples() {
        let digest = ws::sha1(b"abc");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            ws::ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
    #[test]
    fn stalled_http_request_is_closed_by_timeout() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (addr, _auth) = spawn_test_http("s3cret").await;
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream
                .write_all(b"GET /health HTTP/1.1\r\nHost: x\r\n")
                .await
                .unwrap();
            let mut buf = vec![0u8; 64];
            let n = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut buf))
                .await
                .expect("server should close stalled request")
                .unwrap();
            assert_eq!(n, 0, "stalled request must be closed, not answered");
        });
    }
    #[cfg(unix)]
    #[test]
    fn generated_http_token_file_and_parent_are_owner_private() {
        use std::os::unix::fs::PermissionsExt;
        if std::env::var_os("DIPI_SERVE_TOKEN").is_some() {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "dipi-token-perm-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("run");
        let socket = dir.join("serve.sock");
        let token_path = local_ipc::token_path_for_socket(&socket);
        let token = resolve_http_token(None, &socket).unwrap();
        assert!(!token.is_empty());
        assert_eq!(
            std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shutdown_helper_cancels_hub_and_releases_cleanly() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let dir = std::env::temp_dir().join(format!(
                "dipi-shutdown-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let hub = HubBuilder::new()
                .agent_dir(Some(dir.clone()))
                .build()
                .await
                .unwrap();
            shutdown_hub_sessions(&hub).await;
            assert!(hub.inner.shutdown.is_cancelled());
            hub.release_store_lock();
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}
