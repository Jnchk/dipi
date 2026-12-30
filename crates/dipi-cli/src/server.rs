use crate::backend;
use crate::cli::CliArgs;
use crate::local_ipc;
use crate::modes;
use crate::runtime;
use crate::web_auth::{self, AuthState};
use crate::ws;
use dipi_ai::ThinkingLevel;
use dipi_client::framing::{BoundedLineError, MAX_WIRE_FRAME_BYTES, read_bounded_line};
use dipi_client::view_model::{
    SessionPatch, SessionSnapshot, SessionViewModel, VIEW_PROTOCOL_VERSION, ViewEffect, ViewOp,
};
use dipi_core::agent::{AgentSession, EventBus};
use dipi_core::events::SessionEvent;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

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
const PUBLISHER_INPUT_CAPACITY: usize = 128;
const PUBLISH_INTERVAL: Duration = Duration::from_millis(16);
const MAX_WS_FRAGMENTED_BYTES: usize = 32 * 1024 * 1024;

struct PublisherInput {
    revision: u64,
    ops: Vec<ViewOp>,
    effects: Vec<ViewEffect>,
}

struct Subscriber {
    id: u64,
    out_tx: mpsc::Sender<Value>,
    input_tx: mpsc::Sender<PublisherInput>,
    degraded: Arc<AtomicBool>,
}

struct BroadcasterState {
    model: SessionViewModel,
    subscribers: Vec<Subscriber>,
}

struct EventBroadcaster {
    session_id: String,
    next_sub_id: AtomicU64,
    state: Arc<Mutex<BroadcasterState>>,
    last_active: Mutex<Instant>,
}

impl Default for EventBroadcaster {
    fn default() -> Self {
        Self::new(SessionViewModel::new(""))
    }
}

const SNAPSHOT_BATCH_BYTES: usize = 1024 * 1024;
const SNAPSHOT_BATCH_ITEMS: usize = 256;

/// Stream a snapshot in bounded batches so no single frame grows with session
/// history. `snapshot_begin` carries the meta, `snapshot_items` carries item
/// batches, and `snapshot_end` finalizes the atomic client swap.
fn snapshot_frames(snapshot: SessionSnapshot) -> Vec<Value> {
    let session_id = snapshot.session_id.clone();
    let revision = snapshot.revision;
    let mut frames = Vec::new();
    frames.push(json!({
        "type": "snapshot_begin",
        "sessionId": session_id,
        "revision": revision,
        "meta": snapshot.meta,
    }));
    let mut batch = Vec::new();
    let mut batch_bytes = 0usize;
    for item in snapshot.items {
        let item_bytes = serde_json::to_string(&item).map(|v| v.len()).unwrap_or(0);
        if !batch.is_empty()
            && (batch.len() >= SNAPSHOT_BATCH_ITEMS
                || batch_bytes.saturating_add(item_bytes) > SNAPSHOT_BATCH_BYTES)
        {
            frames.push(json!({
                "type": "snapshot_items",
                "sessionId": session_id,
                "revision": revision,
                "items": std::mem::take(&mut batch),
            }));
            batch_bytes = 0;
        }
        batch_bytes = batch_bytes.saturating_add(item_bytes);
        batch.push(item);
    }
    if !batch.is_empty() {
        frames.push(json!({
            "type": "snapshot_items",
            "sessionId": session_id,
            "revision": revision,
            "items": batch,
        }));
    }
    frames.push(json!({
        "type": "snapshot_end",
        "sessionId": session_id,
        "revision": revision,
    }));
    frames
}

fn patch_frame(patch: SessionPatch) -> Value {
    let session_id = patch.session_id.clone();
    let revision = patch.revision;
    json!({
        "type": "patch",
        "sessionId": session_id,
        "revision": revision,
        "patch": patch
    })
}

fn is_streaming_op(op: &ViewOp) -> bool {
    matches!(
        op,
        ViewOp::AppendText { .. }
            | ViewOp::AppendThinking { .. }
            | ViewOp::AppendToolArgs { .. }
            | ViewOp::AppendToolOutput { .. }
            | ViewOp::SetToolOutput { .. }
            | ViewOp::AssistantTokens { .. }
    )
}

fn merge_publisher_ops(pending: &mut Vec<ViewOp>, ops: Vec<ViewOp>) {
    for op in ops {
        let merged = match &op {
            ViewOp::AppendText {
                item_id,
                content_index,
                text,
            } => pending.iter_mut().rev().find_map(|last| match last {
                ViewOp::AppendText {
                    item_id: last_id,
                    content_index: last_idx,
                    text: last_text,
                } if last_id == item_id && last_idx == content_index => {
                    last_text.push_str(text);
                    Some(())
                }
                _ => None,
            }),
            ViewOp::AppendThinking {
                item_id,
                content_index,
                text,
            } => pending.iter_mut().rev().find_map(|last| match last {
                ViewOp::AppendThinking {
                    item_id: last_id,
                    content_index: last_idx,
                    text: last_text,
                } if last_id == item_id && last_idx == content_index => {
                    last_text.push_str(text);
                    Some(())
                }
                _ => None,
            }),
            ViewOp::AppendToolArgs {
                item_id,
                content_index,
                delta,
            } => pending.iter_mut().rev().find_map(|last| match last {
                ViewOp::AppendToolArgs {
                    item_id: last_id,
                    content_index: last_idx,
                    delta: last_delta,
                } if last_id == item_id && last_idx == content_index => {
                    last_delta.push_str(delta);
                    Some(())
                }
                _ => None,
            }),
            ViewOp::AssistantTokens { item_id, .. } => {
                pending.iter_mut().rev().find_map(|last| match last {
                    ViewOp::AssistantTokens {
                        item_id: last_id, ..
                    } if last_id == item_id => {
                        *last = op.clone();
                        Some(())
                    }
                    _ => None,
                })
            }
            ViewOp::SetToolOutput { item_id, .. } => {
                pending.iter_mut().rev().find_map(|last| match last {
                    ViewOp::SetToolOutput {
                        item_id: last_id, ..
                    } if last_id == item_id => {
                        *last = op.clone();
                        Some(())
                    }
                    _ => None,
                })
            }
            ViewOp::AppendToolOutput { item_id, delta } => {
                pending.iter_mut().rev().find_map(|last| match last {
                    ViewOp::AppendToolOutput {
                        item_id: last_id,
                        delta: last_delta,
                    } if last_id == item_id => {
                        last_delta.push_str(delta);
                        Some(())
                    }
                    ViewOp::SetToolOutput {
                        item_id: last_id,
                        output,
                    } if last_id == item_id => {
                        output.push_str(delta);
                        Some(())
                    }
                    _ => None,
                })
            }
            _ => None,
        };
        if merged.is_none() {
            pending.push(op);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_patch(
    out_tx: &mpsc::Sender<Value>,
    last_sent: &mut u64,
    degraded: &Arc<AtomicBool>,
    revision: u64,
    ops: Vec<ViewOp>,
    effects: Vec<ViewEffect>,
    session_id: &str,
) {
    if revision <= *last_sent || (ops.is_empty() && effects.is_empty()) {
        return;
    }
    let patch = SessionPatch {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: session_id.to_string(),
        base_revision: *last_sent,
        revision,
        ops,
        effects,
    };
    if out_tx.try_send(patch_frame(patch)).is_ok() {
        *last_sent = revision;
    } else {
        degraded.store(true, Ordering::SeqCst);
    }
}

#[allow(clippy::too_many_arguments)]
fn publisher_tick(
    session_id: &str,
    out_tx: &mpsc::Sender<Value>,
    state: &Arc<Mutex<BroadcasterState>>,
    degraded: &Arc<AtomicBool>,
    last_sent: &mut u64,
    pending_ops: &mut Vec<ViewOp>,
    pending_rev: u64,
    deadline: &mut Option<Instant>,
) {
    if degraded.load(Ordering::SeqCst) {
        pending_ops.clear();
        *deadline = None;
        let snapshot = {
            let state = state.lock().unwrap();
            state.model.snapshot()
        };
        let revision = snapshot.revision;
        let mut all_sent = true;
        for frame in snapshot_frames(snapshot) {
            if out_tx.try_send(frame).is_err() {
                all_sent = false;
                break;
            }
        }
        if all_sent {
            *last_sent = revision;
            degraded.store(false, Ordering::SeqCst);
        }
        return;
    }
    if deadline.is_some_and(|d| Instant::now() >= d) && !pending_ops.is_empty() {
        flush_patch(
            out_tx,
            last_sent,
            degraded,
            pending_rev,
            std::mem::take(pending_ops),
            Vec::new(),
            session_id,
        );
        *deadline = None;
    }
}

async fn publisher_task(
    session_id: String,
    mut input_rx: mpsc::Receiver<PublisherInput>,
    out_tx: mpsc::Sender<Value>,
    state: Arc<Mutex<BroadcasterState>>,
    degraded: Arc<AtomicBool>,
    mut last_sent: u64,
) {
    let mut pending_ops: Vec<ViewOp> = Vec::new();
    let mut pending_rev: u64 = 0;
    let mut deadline: Option<Instant> = None;
    loop {
        if out_tx.is_closed() {
            break;
        }
        let wait = if degraded.load(Ordering::SeqCst) {
            PUBLISH_INTERVAL
        } else if let Some(d) = deadline {
            d.saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1))
        } else {
            PUBLISH_INTERVAL
        };
        match tokio::time::timeout(wait, input_rx.recv()).await {
            Ok(Some(input)) => {
                if degraded.load(Ordering::SeqCst) || input.revision <= last_sent {
                    continue;
                }
                let streaming_only =
                    input.effects.is_empty() && input.ops.iter().all(is_streaming_op);
                if streaming_only {
                    merge_publisher_ops(&mut pending_ops, input.ops);
                    pending_rev = input.revision;
                    if deadline.is_none() {
                        deadline = Some(Instant::now() + PUBLISH_INTERVAL);
                    }
                } else {
                    if !pending_ops.is_empty() {
                        flush_patch(
                            &out_tx,
                            &mut last_sent,
                            &degraded,
                            pending_rev,
                            std::mem::take(&mut pending_ops),
                            Vec::new(),
                            &session_id,
                        );
                        deadline = None;
                    }
                    flush_patch(
                        &out_tx,
                        &mut last_sent,
                        &degraded,
                        input.revision,
                        input.ops,
                        input.effects,
                        &session_id,
                    );
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
        if deadline.is_some_and(|d| Instant::now() >= d) || degraded.load(Ordering::SeqCst) {
            publisher_tick(
                &session_id,
                &out_tx,
                &state,
                &degraded,
                &mut last_sent,
                &mut pending_ops,
                pending_rev,
                &mut deadline,
            );
        }
    }
}

impl EventBroadcaster {
    fn new(model: SessionViewModel) -> Self {
        Self {
            session_id: model.session_id.clone(),
            next_sub_id: AtomicU64::new(1),
            state: Arc::new(Mutex::new(BroadcasterState {
                model,
                subscribers: Vec::new(),
            })),
            last_active: Mutex::new(Instant::now()),
        }
    }

    fn touch(&self) {
        if let Ok(mut last) = self.last_active.lock() {
            *last = Instant::now();
        }
    }

    fn subscribe(&self, out_tx: mpsc::Sender<Value>) -> u64 {
        let mut state = self.state.lock().unwrap();
        let snapshot = state.model.snapshot();
        let initial_revision = snapshot.revision;
        for frame in snapshot_frames(snapshot) {
            let _ = out_tx.try_send(frame);
        }
        let id = self.next_sub_id.fetch_add(1, Ordering::SeqCst);
        let (input_tx, input_rx) = mpsc::channel(PUBLISHER_INPUT_CAPACITY);
        let degraded = Arc::new(AtomicBool::new(false));
        state.subscribers.push(Subscriber {
            id,
            out_tx: out_tx.clone(),
            input_tx,
            degraded: degraded.clone(),
        });
        drop(state);
        let state_arc = self.state.clone();
        let session_id = self.session_id.clone();
        tokio::spawn(publisher_task(
            session_id,
            input_rx,
            out_tx,
            state_arc,
            degraded,
            initial_revision,
        ));
        self.touch();
        id
    }

    fn unsubscribe(&self, id: u64) {
        let mut state = self.state.lock().unwrap();
        state.subscribers.retain(|sub| sub.id != id);
        drop(state);
        self.touch();
    }

    fn request_resync(&self, id: u64) {
        let state = self.state.lock().unwrap();
        if let Some(sub) = state.subscribers.iter().find(|sub| sub.id == id) {
            sub.degraded.store(true, Ordering::SeqCst);
        }
    }

    fn active_subscriber_count(&self) -> usize {
        let mut state = self.state.lock().unwrap();
        state.subscribers.retain(|sub| !sub.out_tx.is_closed());
        state.subscribers.len()
    }

    #[cfg(test)]
    fn subscriber_count(&self) -> usize {
        self.state.lock().unwrap().subscribers.len()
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
        {
            let mut state = self.state.lock().unwrap();
            let (ops, effects) = state.model.record_event(&event);
            if ops.is_empty() && effects.is_empty() {
                return;
            }
            state.model.revision += 1;
            let revision = state.model.revision;
            let ops = Arc::new(ops);
            let effects = Arc::new(effects);
            state.subscribers.retain(|sub| {
                if sub.out_tx.is_closed() {
                    return false;
                }
                let input = PublisherInput {
                    revision,
                    ops: (*ops).clone(),
                    effects: (*effects).clone(),
                };
                if sub.input_tx.try_send(input).is_err() {
                    sub.degraded.store(true, Ordering::SeqCst);
                }
                true
            });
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
            let (seed_messages, seed_live) = new_session.get_messages_and_live_state().await;
            let seed =
                SessionViewModel::seed_from_history(&sid, &seed_messages, &seed_live, &state);
            let broadcaster = Arc::new(EventBroadcaster::new(seed));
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
        let expanded = dipi_core::config::expand_tilde(Path::new(trimmed));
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
                "workspaceName": state.get("workspaceName"),
                "sessionFile": state.get("sessionFile"),
                "cwd": state.get("cwd"),
                "created": state.get("sessionCreated"),
                "model": state.get("model"),
                "thinkingLevel": state.get("thinkingLevel"),
                "isStreaming": state.get("isStreaming"),
                "isCompacting": state.get("isCompacting"),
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
    out_tx: mpsc::Sender<Value>,
    subscription_id: Option<u64>,
    entry: Option<Arc<SessionEntry>>,
    launch_options: Option<CliArgs>,
    launch_cwd: Option<PathBuf>,
    inflight: Arc<tokio::sync::Semaphore>,
}

impl Drop for ConnHandler {
    fn drop(&mut self) {
        if let Some(entry) = self.entry.take()
            && let Some(id) = self.subscription_id.take()
        {
            entry.broadcaster.unsubscribe(id);
        }
    }
}

impl ConnHandler {
    fn new(hub: Arc<SessionHub>, out_tx: mpsc::Sender<Value>) -> Self {
        Self {
            hub,
            out_tx,
            subscription_id: None,
            entry: None,
            launch_options: None,
            launch_cwd: None,
            inflight: Arc::new(tokio::sync::Semaphore::new(16)),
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
        } else if let Some(env) = std::env::var_os("DIPI_AGENT_DIR") {
            dipi_core::config::normalize_path(Path::new(&env), &cwd)
        } else {
            dipi_core::config::default_agent_dir()
        };
        let custom_session_dir = if let Some(dir) = &options.session_dir {
            Some(dipi_core::config::normalize_path(dir, &cwd))
        } else if let Some(env) = std::env::var_os("DIPI_SESSION_DIR") {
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

    async fn send(&self, value: Value) {
        if tokio::time::timeout(std::time::Duration::from_secs(5), self.out_tx.send(value))
            .await
            .is_err()
        {
            crate::debug_log::log_event("serve", "slow_client_drop", json!({}));
        }
    }

    async fn spawn_session_command(&self, id: Option<Value>, command: String, value: Value) {
        let Some(entry) = self.entry.clone() else {
            self.send(response_error(
                id,
                &command,
                "No session attached; send create_session or attach_session first",
            ))
            .await;
            return;
        };
        let Ok(permit) = self.inflight.clone().try_acquire_owned() else {
            self.send(response_error(
                id,
                &command,
                "Server busy: too many concurrent requests",
            ))
            .await;
            return;
        };
        let out_tx = self.out_tx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let response = match modes::dispatch_command(&entry.session, value).await {
                Ok(response) | Err(response) => response,
            };
            let _ = out_tx.send(response).await;
        });
    }

    fn switch_entry(&mut self, entry: Arc<SessionEntry>) {
        let same_entry = self
            .entry
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(previous, &entry));
        if same_entry {
            if let Some(id) = self.subscription_id {
                entry.broadcaster.request_resync(id);
            }
            return;
        }
        if let Some(previous) = self.entry.take()
            && let Some(id) = self.subscription_id.take()
        {
            previous.broadcaster.unsubscribe(id);
        }
        self.subscription_id = Some(entry.broadcaster.subscribe(self.out_tx.clone()));
        self.entry = Some(entry);
    }

    async fn handle_value(&mut self, value: Value) {
        let id = value.get("id").cloned();
        let Some(command) = value
            .get("type")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            self.send(response_error(id, "parse", "Missing command type"))
                .await;
            return;
        };
        // Long/read-only session commands run concurrently so they never block
        // control commands (abort/answer/ping) or unrelated RPCs on this connection.
        if matches!(
            command.as_str(),
            "bash"
                | "export_html"
                | "get_state"
                | "get_messages"
                | "get_session_stats"
                | "get_commands"
                | "get_skills"
                | "get_mcp"
                | "get_available_models"
                | "get_available_thinking_levels"
                | "get_last_assistant_text"
                | "get_session"
                | "list_files"
                | "search_files"
                | "read_file"
                | "read_attachment"
        ) {
            self.spawn_session_command(id, command, value).await;
            return;
        }
        match command.as_str() {
            "ping" => {
                self.send(response_success(id, "ping", Some(json!({"pong": true}))))
                    .await;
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
                            ))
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
                self.launch_options = Some(args);
                self.launch_cwd = Some(cwd_path.clone());
                self.send(response_success(
                    id,
                    "init_client",
                    Some(json!({"cwd": cwd_path.to_string_lossy()})),
                ))
                .await;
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
                        ))
                        .await;
                    }
                    Err(e) => self.send(response_error(id, "create_session", e)).await,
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
                        ))
                        .await;
                    }
                    None => {
                        self.send(response_error(
                            id,
                            "attach_session",
                            format!("No live session matching: {query}"),
                        ))
                        .await
                    }
                }
            }
            "request_snapshot" => {
                if let (Some(entry), Some(sub_id)) = (self.entry.clone(), self.subscription_id) {
                    entry.broadcaster.request_resync(sub_id);
                    self.send(response_success(id, "request_snapshot", None))
                        .await;
                } else {
                    self.send(response_error(
                        id,
                        "request_snapshot",
                        "No session attached",
                    ))
                    .await;
                }
            }
            "list_live_sessions" => {
                let sessions = self.hub.list_live().await;
                self.send(response_success(
                    id,
                    "list_live_sessions",
                    Some(json!({"sessions": sessions})),
                ))
                .await;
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
                                    self.send(response_error(id, "new_session", e)).await;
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
                            ))
                            .await;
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
                        ))
                        .await;
                    }
                    Err(e) => self.send(response_error(id, "new_session", e)).await,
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
                    ))
                    .await;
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
                            ))
                            .await;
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
                        ))
                        .await;
                    }
                    Err(e) => self.send(response_error(id, "switch_session", e)).await,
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
                            let live_match = live.iter().find(|live| {
                                let live_id =
                                    live.get("sessionId").and_then(Value::as_str).unwrap_or("");
                                let live_file = live
                                    .get("sessionFile")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                (!id.is_empty() && live_id == id)
                                    || (!path.is_empty() && live_file == path)
                            });
                            let streaming = live_match
                                .and_then(|live| live.get("isStreaming"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            let live_workspace =
                                live_match.and_then(|live| live.get("workspaceName"));
                            if let Some(obj) = item.as_object_mut() {
                                obj.insert("streaming".into(), json!(streaming));
                                if let Some(workspace) = live_workspace {
                                    obj.insert("workspaceName".into(), workspace.clone());
                                }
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
                                    "workspaceName": live.get("workspaceName").cloned().unwrap_or(Value::Null),
                                    "created": live.get("created").cloned().unwrap_or(Value::Null),
                                    "messageCount": live.get("messageCount").and_then(Value::as_u64).unwrap_or(0),
                                    "firstMessage": "",
                                    "streaming": live.get("isStreaming").and_then(Value::as_bool).unwrap_or(false),
                                }));
                            }
                        }
                    }
                }
                self.send(response).await;
            }
            "rename_session" => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ))
                    .await;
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
                    self.send(response).await;
                } else {
                    let response = match modes::dispatch_command(&entry.session, value).await {
                        Ok(response) | Err(response) => response,
                    };
                    self.send(response).await;
                }
            }
            "delete_session" => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ))
                    .await;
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
                self.send(response).await;
            }
            "abort" => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ))
                    .await;
                    return;
                };
                entry.session.signal_abort();
                self.send(response_success(
                    id,
                    "abort",
                    Some(json!({"accepted": true})),
                ))
                .await;
            }
            "compact" => {
                let Some(entry) = self.entry.clone() else {
                    self.send(response_error(
                        id,
                        &command,
                        "No session attached; send create_session or attach_session first",
                    ))
                    .await;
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
                    let _ = out_tx.send(response).await;
                });
            }
            "shutdown" => {
                crate::debug_log::log_event("serve", "shutdown_requested", json!({}));
                self.send(response_success(id, "shutdown", None)).await;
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
                    ))
                    .await;
                    return;
                };
                let response = match modes::dispatch_command(&entry.session, value).await {
                    Ok(response) | Err(response) => response,
                };
                self.send(response).await;
            }
        }
    }
}

async fn run_local_connection<S>(stream: S, hub: Arc<SessionHub>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(OUT_QUEUE_CAPACITY);
    let err_tx = out_tx.clone();
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Some(line) = serialize_server_frame(frame) else {
                continue;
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
    let mut line: Vec<u8> = Vec::new();
    let mut handler = ConnHandler::new(hub, out_tx);
    let mut report_oversize = false;
    loop {
        match read_bounded_line(&mut reader, &mut line, MAX_WIRE_FRAME_BYTES).await {
            Ok(0) | Err(BoundedLineError::Io(_)) => break,
            Ok(_) => {}
            Err(BoundedLineError::TooLarge { limit }) => {
                crate::debug_log::log_event(
                    "serve",
                    "frame_too_large",
                    json!({"limit": limit, "transport": "local"}),
                );
                report_oversize = true;
                break;
            }
        }
        let trimmed = String::from_utf8_lossy(&line);
        let trimmed = trimmed.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(value) => handler.handle_value(value).await,
            Err(e) => {
                handler
                    .send(response_error(
                        None,
                        "parse",
                        format!("Failed to parse request: {e}"),
                    ))
                    .await;
            }
        }
    }
    if report_oversize {
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            err_tx.send(response_error(
                None,
                "parse",
                format!("Frame too large (limit {MAX_WIRE_FRAME_BYTES} bytes)"),
            )),
        )
        .await;
    }
    drop(handler);
    drop(err_tx);
    let mut writer = writer;
    if tokio::time::timeout(std::time::Duration::from_millis(500), &mut writer)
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
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&token_path, &token).is_ok() {
        set_private_permissions(&token_path, 0o600);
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
    read_half: tokio::net::tcp::OwnedReadHalf,
    write_half: tokio::net::tcp::OwnedWriteHalf,
    hub: Arc<SessionHub>,
) {
    let mut read_half = read_half;
    let write_half = Arc::new(tokio::sync::Mutex::new(write_half));
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(OUT_QUEUE_CAPACITY);
    let writer_write = write_half.clone();
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Some(text) = serialize_server_frame(frame) else {
                continue;
            };
            let bytes = ws::ws_frame(0x1, text.as_bytes());
            let mut write = writer_write.lock().await;
            if write.write_all(&bytes).await.is_err() || write.flush().await.is_err() {
                break;
            }
        }
    });
    let mut handler = ConnHandler::new(hub, out_tx.clone());
    let mut fragmented = Vec::new();
    let mut report_oversize = false;
    loop {
        let frame = match ws::read_ws_frame_checked(&mut read_half).await {
            Ok(Some(frame)) => frame,
            Ok(None) | Err(ws::WsReadError::Io) => break,
            Err(ws::WsReadError::TooLarge) => {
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
                    let text = String::from_utf8_lossy(&payload).into_owned();
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        handler.handle_value(value).await;
                    }
                } else if fin {
                    if payload.len() > MAX_WS_FRAGMENTED_BYTES {
                        break;
                    }
                    fragmented = payload;
                    let text = String::from_utf8_lossy(&fragmented).into_owned();
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        handler.handle_value(value).await;
                    }
                    fragmented = Vec::new();
                } else {
                    if payload.len() > MAX_WS_FRAGMENTED_BYTES {
                        break;
                    }
                    fragmented = payload;
                }
            }
            0x0 => {
                if fragmented.len().saturating_add(payload.len()) > MAX_WS_FRAGMENTED_BYTES {
                    break;
                }
                fragmented.extend_from_slice(&payload);
                if fin {
                    let text = String::from_utf8_lossy(&fragmented).into_owned();
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        handler.handle_value(value).await;
                    }
                    fragmented = Vec::new();
                }
            }
            _ => {}
        }
    }
    if report_oversize {
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            out_tx.send(response_error(
                None,
                "parse",
                format!("Frame too large (limit {MAX_WS_FRAGMENTED_BYTES} bytes)"),
            )),
        )
        .await;
    }
    drop(handler);
    drop(out_tx);
    let mut writer = writer;
    if tokio::time::timeout(std::time::Duration::from_millis(500), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
}

async fn handle_http_connection(
    mut stream: TcpStream,
    hub: Arc<SessionHub>,
    token: String,
    auth: Arc<AuthState>,
) {
    let req = match read_http_request(&mut stream).await {
        Ok(req) => req,
        Err(_) => return,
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
            let body = match read_http_body(&mut stream, &req, web_auth::MAX_LOGIN_BODY_BYTES).await
            {
                Ok(body) => body,
                Err(_) => {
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
        .request("list_live_sessions", Value::Null)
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
    let hub = Arc::new(SessionHub::new(opts.agent_dir.clone(), socket.clone()));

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
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let hub = hub_http.clone();
                        let token = token_http.clone();
                        let auth = auth_http.clone();
                        tokio::spawn(async move {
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
                release_free_memory();
            }
        }
    });

    loop {
        match local_listener.accept().await {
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
    fn broadcaster_subscribes_snapshots_and_unsubscribes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let broadcaster = EventBroadcaster::default();
            let (tx, mut rx) = mpsc::channel(8);
            let id = broadcaster.subscribe(tx.clone());
            assert_eq!(broadcaster.subscriber_count(), 1);
            assert_eq!(broadcaster.active_subscriber_count(), 1);
            assert!(!broadcaster.is_idle_for(Duration::from_millis(1)));
            let first = rx.recv().await.unwrap();
            assert_eq!(first["type"], "snapshot_begin");
            loop {
                let frame = rx.recv().await.unwrap();
                if frame["type"] == "snapshot_end" {
                    break;
                }
                assert_eq!(frame["type"], "snapshot_items");
            }
            broadcaster.unsubscribe(id);
            assert_eq!(broadcaster.subscriber_count(), 0);
            assert_eq!(broadcaster.active_subscriber_count(), 0);
            let (dead_tx, dead_rx) = mpsc::channel(8);
            let dead_id = broadcaster.subscribe(dead_tx);
            drop(dead_rx);
            assert_eq!(broadcaster.active_subscriber_count(), 0);
            broadcaster.unsubscribe(dead_id);
            drop(rx);
            tokio::time::sleep(Duration::from_millis(2)).await;
            assert!(broadcaster.is_idle_for(Duration::from_millis(1)));
        });
    }

    async fn spawn_test_http(token: &str) -> (std::net::SocketAddr, Arc<AuthState>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hub = Arc::new(SessionHub::new(None, PathBuf::from("dipi-test.sock")));
        let auth = Arc::new(AuthState::new());
        let token = token.to_string();
        let auth_loop = auth.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let hub = hub.clone();
                let token = token.clone();
                let auth = auth_loop.clone();
                tokio::spawn(async move {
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
}

#[cfg(test)]
mod publisher_tests {
    use super::*;

    #[test]
    fn merge_publisher_ops_coalesces_streaming_deltas() {
        let mut pending = Vec::new();
        merge_publisher_ops(
            &mut pending,
            vec![
                ViewOp::AppendText {
                    item_id: "m:1".into(),
                    content_index: 0,
                    text: "hel".into(),
                },
                ViewOp::AssistantTokens {
                    item_id: "m:1".into(),
                    tokens: 1,
                    streaming: true,
                },
            ],
        );
        merge_publisher_ops(
            &mut pending,
            vec![
                ViewOp::AppendText {
                    item_id: "m:1".into(),
                    content_index: 0,
                    text: "lo".into(),
                },
                ViewOp::AssistantTokens {
                    item_id: "m:1".into(),
                    tokens: 2,
                    streaming: true,
                },
            ],
        );
        assert_eq!(pending.len(), 2);
        assert!(matches!(
            &pending[0],
            ViewOp::AppendText { text, .. } if text == "hello"
        ));
        assert!(matches!(
            &pending[1],
            ViewOp::AssistantTokens { tokens: 2, .. }
        ));
    }

    #[test]
    fn slow_client_degradation_resyncs_snapshot() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let broadcaster = EventBroadcaster::new(SessionViewModel::new("s1"));
            let (tx, rx) = mpsc::channel(1);
            let id = broadcaster.subscribe(tx);
            // Drop the receiver so further frames cannot be enqueued; publisher
            // notices the closed channel and exits without blocking the agent.
            drop(rx);
            broadcaster.emit(SessionEvent::AgentStart);
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert_eq!(broadcaster.active_subscriber_count(), 0);
            broadcaster.unsubscribe(id);
        });
    }
}
