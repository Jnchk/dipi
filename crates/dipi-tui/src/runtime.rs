use crate::app::TuiApp;
use crate::events::TuiMsg;
use crate::input::spawn_input_thread;
use crate::model::SidebarAction;
use crate::notifications::{NotificationKey, NotificationLevel};
use crate::sessions::{SessionChoice, next_active_session_after_delete};
use crate::state::save_tui_state_in;
use crate::terminal::{TerminalGuard, terminal_size};
use crate::theme::ACTIVITY_FRAME_MS;
use dipi_client::backend::SessionBackend;
use dipi_client::modes::PromptPlan;
use dipi_client::terminal_caps::TerminalCapabilities;
use dipi_client::terminal_caps::clipboard_command_from_env;
use serde_json::Value;
use serde_json::json;
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

fn startup_prompt_queue(plan: PromptPlan) -> VecDeque<(String, Vec<dipi_ai::types::ContentBlock>)> {
    let mut queue = VecDeque::new();
    if let Some(initial) = plan.initial_message {
        queue.push_back((initial, plan.initial_images));
    }
    for message in plan.additional_messages {
        queue.push_back((message, Vec::new()));
    }
    queue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_prompt_queue_preserves_additional_messages_in_order() {
        let plan = PromptPlan {
            initial_message: Some("first".into()),
            initial_images: Vec::new(),
            additional_messages: vec!["second".into(), "third".into()],
        };
        let queue = startup_prompt_queue(plan);
        let messages: Vec<String> = queue.into_iter().map(|(message, _)| message).collect();
        assert_eq!(messages, vec!["first", "second", "third"]);
    }
}

#[derive(Clone)]
pub struct TuiReconnect {
    pub args: dipi_client::cli::CliArgs,
    pub cwd: PathBuf,
    pub host: Option<String>,
    pub socket: PathBuf,
    pub token: Option<String>,
    pub agent_dir: PathBuf,
    pub auto_start_serve: bool,
}

pub(crate) fn session_id_from_open_response(data: &Value) -> Option<String> {
    data.get("sessionId")
        .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) async fn open_and_subscribe_after_reconnect(
    backend: &SessionBackend,
    session_id: &str,
    session_file: &str,
) -> Result<String, String> {
    let (query, fallback_path) = if !session_id.is_empty() {
        (
            json!({"sessionId": session_id}),
            (!session_file.is_empty()).then_some(session_file),
        )
    } else if !session_file.is_empty() {
        (json!({"sessionPath": session_file}), None)
    } else {
        return Ok(String::new());
    };
    let data = match backend.request("session_open", query).await {
        Ok(data) => data,
        Err(err) => match fallback_path {
            Some(path) => {
                backend
                    .request("session_open", json!({"sessionPath": path}))
                    .await?
            }
            None => {
                let _ = err;
                return Err("Previous session is no longer available".into());
            }
        },
    };
    let opened_id = session_id_from_open_response(&data)
        .or_else(|| (!session_id.is_empty()).then(|| session_id.to_string()))
        .unwrap_or_default();
    if !opened_id.is_empty() {
        backend
            .request("session_view_subscribe", json!({"sessionId": opened_id}))
            .await?;
    }
    Ok(opened_id)
}

pub(crate) async fn reconnect_backend(
    config: &TuiReconnect,
    session_id: &str,
    session_file: &str,
    tx: &mpsc::UnboundedSender<TuiMsg>,
) -> Result<SessionBackend, String> {
    let init = match &config.host {
        Some(host) => {
            dipi_client::backend::connect_remote_host_unattached(
                &config.args,
                &config.cwd,
                host,
                config.token.as_deref(),
            )
            .await?
        }
        None => {
            if config.auto_start_serve
                && dipi_client::backend::try_connect_local(&config.socket)
                    .await
                    .is_none()
            {
                let _ = dipi_client::backend::start_local_serve(
                    &config.socket,
                    Some(&config.agent_dir),
                );
                if dipi_client::backend::wait_for_local_serve(
                    &config.socket,
                    std::time::Duration::from_secs(10),
                )
                .await
                {
                    dipi_client::debug_log::log_event(
                        "tui",
                        "reconnect_auto_started_serve",
                        json!({}),
                    );
                }
            }
            dipi_client::backend::connect_remote_unattached(
                &config.args,
                &config.cwd,
                &config.socket,
            )
            .await?
        }
    };
    let backend = init.backend;
    open_and_subscribe_after_reconnect(&backend, session_id, session_file).await?;
    let view_tx = tx.clone();
    backend.set_view_callback(Arc::new(move |frame| {
        let _ = view_tx.send(TuiMsg::View(frame));
    }));
    let event_tx = tx.clone();
    backend.set_event_callback(Arc::new(move |session_id, event| {
        let _ = event_tx.send(TuiMsg::Event { session_id, event });
    }));
    let close_tx = tx.clone();
    backend.set_close_callback(Arc::new(move |message| {
        let _ = close_tx.send(TuiMsg::ConnectionClosed(message));
    }));
    Ok(backend)
}

pub(crate) async fn open_and_subscribe(
    backend: &SessionBackend,
    query: Value,
) -> Result<String, String> {
    let data = backend.request("session_open", query).await?;
    let sid = data
        .get("sessionId")
        .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "session_open did not return a sessionId".to_string())?
        .to_string();
    backend
        .request("session_view_subscribe", json!({"sessionId": sid}))
        .await?;
    Ok(sid)
}

pub(crate) async fn create_and_subscribe(
    backend: &SessionBackend,
    args: Value,
) -> Result<String, String> {
    let data = backend.request("session_create", args).await?;
    let sid = data
        .get("sessionId")
        .or_else(|| data.get("state").and_then(|s| s.get("sessionId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "session_create did not return a sessionId".to_string())?
        .to_string();
    if let Err(err) = backend
        .request("session_view_subscribe", json!({"sessionId": sid}))
        .await
    {
        let _ = backend
            .request("session_delete", json!({"sessionId": sid}))
            .await;
        return Err(err);
    }
    Ok(sid)
}

pub(crate) async fn run_delete_current_session_flow(
    backend: SessionBackend,
    path: String,
    was_streaming: bool,
    current_id: String,
    new_session_args: Value,
) -> Result<Value, String> {
    if was_streaming && !current_id.is_empty() {
        let _ = backend
            .request(
                "session_abort",
                json!({"sessionId": current_id, "scope": "all"}),
            )
            .await;
    }
    let list = backend
        .request("session_list", json!({"limit": 200}))
        .await?;
    let sessions: Vec<SessionChoice> = list
        .get("sessions")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let current_file = path.clone();
    let fallback = next_active_session_after_delete(&sessions, &current_id, &current_file);
    if let Some(target) = fallback {
        let _ = open_and_subscribe(
            &backend,
            json!({"sessionPath": target.path.to_string_lossy()}),
        )
        .await?;
    } else {
        let _ = create_and_subscribe(&backend, new_session_args).await?;
    }
    backend
        .request(
            "session_delete",
            json!({"sessionPath": path, "sessionId": current_id}),
        )
        .await?;
    Ok(Value::Null)
}

pub(crate) fn spawn_backend_rpc(
    tx: &mpsc::UnboundedSender<TuiMsg>,
    backend: &SessionBackend,
    tag: String,
    command: &str,
    args: Value,
) {
    let tx = tx.clone();
    let backend = backend.clone();
    let tag = tag.to_string();
    let command = command.to_string();
    tokio::spawn(async move {
        let result = backend.request(&command, args).await;
        let _ = tx.send(TuiMsg::Rpc { tag, result });
    });
}

pub async fn run_tui(
    backend: SessionBackend,
    plan: PromptPlan,
    attached: bool,
    startup_cwd: PathBuf,
    agent_dir: PathBuf,
    reconnect: Option<TuiReconnect>,
) -> i32 {
    let terminal_caps = TerminalCapabilities::detect_from_env();
    let guard = match TerminalGuard::enter(terminal_caps) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("Failed to initialize terminal: {e}");
            return 1;
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<TuiMsg>();
    let input_tx = tx.clone();
    spawn_input_thread(input_tx);
    let view_tx = tx.clone();
    backend.set_view_callback(Arc::new(move |frame| {
        let _ = view_tx.send(TuiMsg::View(frame));
    }));
    let event_tx = tx.clone();
    backend.set_event_callback(Arc::new(move |session_id, event| {
        let _ = event_tx.send(TuiMsg::Event { session_id, event });
    }));
    let close_tx = tx.clone();
    backend.set_close_callback(Arc::new(move |message| {
        let _ = close_tx.send(TuiMsg::ConnectionClosed(message));
    }));
    let mut app = TuiApp::new(backend.clone(), startup_cwd, agent_dir);
    app.terminal_caps = terminal_caps;
    app.clipboard_command = clipboard_command_from_env();
    app.out_tx = Some(tx.clone());
    // Kick off sidebar listing; session-scoped loads start once the first
    // snapshot identifies the viewed session.
    spawn_backend_rpc(
        &tx,
        &backend,
        "sessions".into(),
        "session_list",
        json!({"limit": 200}),
    );
    if attached {
        app.needs_snapshot = false;
    } else {
        app.sidebar_dirty = false;
        app.dirty = true;
    }
    let mut pending_initial_prompts = startup_prompt_queue(plan);
    let mut initial_in_flight_completion: Option<u64> = None;
    let mut next_render = std::time::Instant::now();
    let mut next_sidebar_live = std::time::Instant::now() + std::time::Duration::from_millis(800);
    let animation_interval = std::time::Duration::from_millis(ACTIVITY_FRAME_MS);
    let mut next_animation = std::time::Instant::now() + animation_interval;
    let frame_interval = std::time::Duration::from_millis(8);
    loop {
        if app.should_quit {
            break;
        }
        app.prune_expired_notifications();
        let mut disconnected = false;
        for _ in 0..256 {
            match rx.try_recv() {
                Ok(msg) => app.handle_tui_message(msg),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if app.should_quit {
            break;
        }
        if let Some(baseline) = initial_in_flight_completion
            && !app.connection_lost
        {
            if app.prompt_rpc_failed {
                app.streaming = false;
                app.prompt_rpc_failed = false;
                initial_in_flight_completion = None;
            } else if app.prompt_completion_seq != baseline {
                initial_in_flight_completion = None;
            }
        }
        if initial_in_flight_completion.is_none()
            && !pending_initial_prompts.is_empty()
            && !app.current_session_id.is_empty()
            && !app.connection_lost
            && !app.streaming
        {
            let (message, images) = pending_initial_prompts.pop_front().unwrap();
            app.prompt_rpc_failed = false;
            let baseline = app.prompt_completion_seq;
            app.streaming = true;
            app.dirty = true;
            let images_json = serde_json::to_value(&images).unwrap_or_else(|_| json!([]));
            let payload = json!({"message": message, "images": images_json, "mode": "auto"});
            if app.spawn_session_bg("prompt", "session_send", payload, None) {
                initial_in_flight_completion = Some(baseline);
            } else {
                app.streaming = false;
                pending_initial_prompts.push_front((message, images));
            }
        }
        if app.needs_snapshot && !app.connection_lost {
            app.needs_snapshot = false;
            app.spawn_session_bg(
                "request_snapshot",
                "session_view_request_snapshot",
                Value::Null,
                None,
            );
        }
        if app.compaction_status_dirty && app.has_session() && !app.connection_lost {
            app.compaction_status_dirty = false;
            spawn_backend_rpc(
                &tx,
                &app.backend,
                "compaction".into(),
                "session_inspect",
                json!({"sessionId": app.current_session_id}),
            );
        }
        if app.context_dirty && app.has_session() && !app.connection_lost {
            app.context_dirty = false;
            let sid = app.current_session_id.clone();
            app.spawn_session_bg("stats", "session_stats", Value::Null, Some(sid));
        }
        if let Some(slash) = app.pending_slash.take() {
            app.handle_slash_command(&slash);
            app.transcript_dirty = true;
            app.sidebar_dirty = true;
            spawn_backend_rpc(
                &tx,
                &app.backend,
                "state".into(),
                "session_inspect",
                json!({"sessionId": app.current_session_id}),
            );
        }
        if app.pending_reconnect && app.reconnect_in_flight {
            app.pending_reconnect = false;
            app.notify_action("Already reconnecting", "info");
        }
        let now_reconnect = std::time::Instant::now();
        let auto_reconnect_due = app.connection_lost
            && !app.reconnect_in_flight
            && app.next_reconnect_at.is_some_and(|at| now_reconnect >= at);
        if (app.pending_reconnect || auto_reconnect_due) && !app.reconnect_in_flight {
            app.pending_reconnect = false;
            let tx2 = tx.clone();
            if let Some(config) = reconnect.clone() {
                app.reconnect_in_flight = true;
                app.reconnect_attempt = app.reconnect_attempt.saturating_add(1);
                app.next_reconnect_at = None;
                if app.connection_lost && !app.connection_lost_message.is_empty() {
                    let text = format!(
                        "Connection lost: {} — reconnecting (attempt {}) …",
                        app.connection_lost_message, app.reconnect_attempt
                    );
                    app.push_notification(
                        NotificationKey::Connection,
                        text,
                        NotificationLevel::Warning,
                        None,
                    );
                }
                let session_id = app.current_session_id.clone();
                let session_file = app.current_session_file.clone();
                tokio::spawn(async move {
                    let result = reconnect_backend(&config, &session_id, &session_file, &tx2).await;
                    let _ = tx2.send(TuiMsg::Reconnected(result));
                });
            } else {
                app.notify_action("Reconnect is not available", "error");
                if app.connection_lost {
                    app.next_reconnect_at = None;
                }
            }
        }
        if let Some(action) = app.pending_action.take() {
            match action {
                SidebarAction::SwitchSession(path) => {
                    app.save_current_session_draft();
                    app.start_switch_session(json!({"sessionPath": path.to_string_lossy()}));
                }
                SidebarAction::NewSession => {
                    app.save_current_session_draft();
                    app.start_new_session(None);
                }
                SidebarAction::ResumeRecent => {
                    app.spawn_bg("resume_recent", "session_list", json!({"limit": 200}), None);
                }
            }
            app.sidebar_dirty = true;
        }
        if let Some(path) = app.pending_delete_session.take() {
            let path_str = path.to_string_lossy().into_owned();
            let is_current =
                !app.current_session_file.is_empty() && app.current_session_file == path_str;
            if is_current {
                let old_key = app.current_session_key();
                let ctx = json!({"path": path_str, "old_key": old_key}).to_string();
                let tag = app.new_bg_tag("delete_flow", Some(ctx));
                let backend = app.backend.clone();
                let tx2 = tx.clone();
                let streaming = app.streaming;
                let path_for_flow = path_str.clone();
                let current_id = app.current_session_id.clone();
                let new_session_args = app.new_session_request_args(None);
                tokio::spawn(async move {
                    let result = run_delete_current_session_flow(
                        backend,
                        path_for_flow,
                        streaming,
                        current_id,
                        new_session_args,
                    )
                    .await;
                    let _ = tx2.send(TuiMsg::Rpc { tag, result });
                });
            } else if app
                .sidebar_sessions
                .iter()
                .any(|session| session.path == path && session.streaming)
            {
                app.notify_action("Cannot delete a streaming session", "error");
            } else {
                app.spawn_bg(
                    "slash_delete",
                    "session_delete",
                    json!({"sessionPath": path_str}),
                    Some(path_str),
                );
            }
            app.sidebar_dirty = true;
        }
        if let Some(action) = app.pending_question_answer.take() {
            let mut args = json!({
                "questionId": action.question_id,
                "cancelled": action.cancelled,
            });
            if let Some(answer) = action.answer {
                args["answer"] = json!(answer);
            }
            let ctx = if action.cancelled {
                "cancelled".to_string()
            } else {
                "answered".to_string()
            };
            app.spawn_session_bg(
                "answer_question",
                "session_answer_question",
                args,
                Some(ctx),
            );
            app.dirty = true;
        }
        let now = std::time::Instant::now();
        if !app.connection_lost && now >= next_sidebar_live {
            next_sidebar_live = now + std::time::Duration::from_millis(800);
            spawn_backend_rpc(
                &tx,
                &app.backend,
                "live".into(),
                "session_list",
                json!({"liveOnly": true, "limit": 500}),
            );
        }
        if app.sidebar_dirty && !app.connection_lost {
            app.sidebar_dirty = false;
            let sid = app.current_session_id.clone();
            let commands_tag = app.new_bg_tag("commands", Some(sid.clone()));
            spawn_backend_rpc(
                &tx,
                &app.backend,
                commands_tag,
                "session_commands",
                json!({"sessionId": sid}),
            );
            let files_tag = app.new_bg_tag("files", Some(sid.clone()));
            spawn_backend_rpc(
                &tx,
                &app.backend,
                files_tag,
                "session_search_files",
                json!({"sessionId": sid}),
            );
            let sessions_tag = app.new_bg_tag("sessions", None);
            spawn_backend_rpc(
                &tx,
                &app.backend,
                sessions_tag,
                "session_list",
                json!({"limit": 200}),
            );
        }
        let animate_spinner = app.streaming || app.any_sidebar_streaming() || app.is_compacting();
        let now = std::time::Instant::now();
        if animate_spinner {
            if now >= next_animation {
                let ticks = 1
                    + (now.duration_since(next_animation).as_millis()
                        / u128::from(ACTIVITY_FRAME_MS)) as usize;
                app.animation_frame = app.animation_frame.wrapping_add(ticks);
                next_animation = now + animation_interval;
                app.dirty = true;
            }
        } else {
            next_animation = now + animation_interval;
        }
        if app.dirty && now >= next_render {
            let mut out = String::new();
            app.render(&mut out);
            if !out.is_empty() {
                let mut stdout = std::io::stdout();
                let _ = stdout.write_all(out.as_bytes());
                let _ = stdout.flush();
            }
            app.dirty = false;
            next_render = std::time::Instant::now() + frame_interval;
            if terminal_size() != app.last_size {
                app.dirty = true;
            }
        }
        if terminal_size() != app.last_size {
            app.dirty = true;
        }
        if disconnected {
            break;
        }
        let animate_spinner = app.streaming || app.any_sidebar_streaming() || app.is_compacting();
        let mut wait = if app.dirty {
            next_render.saturating_duration_since(std::time::Instant::now())
        } else if animate_spinner {
            next_animation.saturating_duration_since(std::time::Instant::now())
        } else {
            std::time::Duration::from_millis(250)
        };
        if let Some(until) = app.next_notification_expiry() {
            let now = std::time::Instant::now();
            if now >= until {
                app.prune_expired_notifications();
                wait = std::time::Duration::from_millis(1);
            } else {
                wait = wait.min(until.saturating_duration_since(now));
            }
        }
        let wait = wait.max(std::time::Duration::from_millis(1));
        match tokio::time::timeout(wait, rx.recv()).await {
            Ok(Some(msg)) => app.handle_tui_message(msg),
            Ok(None) => break,
            Err(_) => {
                if terminal_size() != app.last_size {
                    app.dirty = true;
                }
            }
        }
    }
    // Embedded sessions cancel active work on exit; shared serve sessions keep
    // running in the background so other clients/reconnecting TUIs are unaffected.
    if app.streaming && !backend.is_remote() && !app.current_session_id.is_empty() {
        let backend = backend.clone();
        let session_id = app.current_session_id.clone();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), async move {
            let _ = backend
                .request(
                    "session_abort",
                    json!({"sessionId": session_id, "scope": "all"}),
                )
                .await;
        })
        .await;
    }
    app.tui_state.layout = app.layout_prefs.clone();
    let _ = save_tui_state_in(&app.agent_dir, &app.tui_state);
    drop(guard);
    0
}
