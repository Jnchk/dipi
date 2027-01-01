use crate::presentation::attachments::LoadedAttachment;
use dipi_ai::types::{AssistantMessage, ContentBlock, StopReason};
use dipi_core::agent::{AgentSession, EventBus, StreamingBehavior};
use dipi_core::events::SessionEvent;
use serde_json::{Map, Value, json};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct PromptPlan {
    pub initial_message: Option<String>,
    pub initial_images: Vec<ContentBlock>,
    pub additional_messages: Vec<String>,
}

pub fn write_json_line(value: &Value) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".into());
    lock.write_all(text.as_bytes())?;
    lock.write_all(b"\n")?;
    lock.flush()
}

pub fn stdout_is_tty() -> bool {
    std::io::stdout().is_terminal()
}

pub fn stdin_is_tty() -> bool {
    std::io::stdin().is_terminal()
}

pub fn read_piped_stdin() -> Option<String> {
    if stdin_is_tty() {
        return None;
    }
    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf).ok()?;
    if buf.is_empty() { None } else { Some(buf) }
}

pub fn process_file_args(
    file_args: &[String],
    cwd: &Path,
) -> Result<(String, Vec<ContentBlock>), String> {
    let mut text = String::new();
    let mut images = Vec::new();
    for arg in file_args {
        let path = dipi_core::config::normalize_path(Path::new(arg), cwd);
        if !path.exists() {
            return Err(format!("File not found: {}", path.display()));
        }
        let meta = std::fs::metadata(&path)
            .map_err(|e| format!("Could not read file {}: {e}", path.display()))?;
        if meta.len() == 0 {
            continue;
        }
        match crate::presentation::attachments::load_attachment(&path)
            .map_err(|e| format!("Could not read file {}: {e}", path.display()))?
        {
            LoadedAttachment::Image(image) => {
                images.push(ContentBlock::Image {
                    data: image.data,
                    mime_type: image.mime_type,
                });
                text.push_str(&format!("<file name=\"{}\"></file>\n", path.display()));
            }
            LoadedAttachment::Text(file) => {
                let content = file.content;
                let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
                text.push_str(&format!(
                    "<file name=\"{}\">\n{}\n</file>\n",
                    path.display(),
                    content
                ));
            }
        }
    }
    Ok((text, images))
}

pub fn build_prompt_plan(
    messages: Vec<String>,
    file_args: &[String],
    stdin_content: Option<String>,
    cwd: &Path,
) -> Result<PromptPlan, String> {
    let (file_text, file_images) = process_file_args(file_args, cwd)?;
    let mut messages = messages;
    let mut parts = Vec::new();
    if let Some(stdin) = stdin_content {
        parts.push(stdin);
    }
    if !file_text.is_empty() {
        parts.push(file_text);
    }
    if !messages.is_empty() {
        parts.push(messages.remove(0));
    }
    let joined = parts.join("");
    let initial_message = if joined.is_empty() {
        None
    } else {
        Some(joined)
    };
    Ok(PromptPlan {
        initial_message,
        initial_images: file_images,
        additional_messages: messages,
    })
}

pub async fn run_json_mode(session: Arc<AgentSession>, plan: PromptPlan) -> i32 {
    let header = {
        let session_guard = session.session.lock().await;
        session_guard.header.to_value()
    };
    if let Err(e) = write_json_line(&header) {
        eprintln!("Failed to write session header: {e}");
        return 1;
    }
    session.set_events(EventBus::callback(Arc::new(|event: SessionEvent| {
        let _ = write_json_line(&event.to_json());
    })));
    let mut last_result: Option<dipi_core::agent::PromptRunResult> = None;
    if let Some(initial) = plan.initial_message {
        last_result = Some(session.prompt(initial, plan.initial_images).await);
    }
    for message in plan.additional_messages {
        last_result = Some(session.prompt(message, Vec::new()).await);
    }
    json_mode_exit_code(last_result.as_ref())
}

fn json_mode_exit_code(result: Option<&dipi_core::agent::PromptRunResult>) -> i32 {
    let Some(result) = result else {
        return 0;
    };
    if result.aborted
        || result.error.is_some()
        || result.last_assistant.as_ref().is_some_and(|assistant| {
            matches!(
                assistant.stop_reason,
                StopReason::Error | StopReason::Aborted
            )
        })
    {
        1
    } else {
        0
    }
}

pub async fn run_print_mode(session: Arc<AgentSession>, plan: PromptPlan) -> i32 {
    let mut last_assistant: Option<AssistantMessage> = None;
    if let Some(initial) = plan.initial_message {
        let result = session.prompt(initial, plan.initial_images).await;
        last_assistant = result.last_assistant;
    }
    for message in plan.additional_messages {
        let result = session.prompt(message, Vec::new()).await;
        last_assistant = result.last_assistant;
    }
    let Some(assistant) = last_assistant else {
        return 0;
    };
    match assistant.stop_reason {
        StopReason::Error | StopReason::Aborted => {
            eprintln!(
                "{}",
                assistant.error_message.unwrap_or_else(|| format!(
                    "Request {}",
                    if assistant.stop_reason == StopReason::Aborted {
                        "aborted"
                    } else {
                        "failed"
                    }
                ))
            );
            1
        }
        _ => {
            let mut stdout = std::io::stdout();
            for block in &assistant.content {
                if let ContentBlock::Text { text, .. } = block {
                    let _ = writeln!(stdout, "{text}");
                }
            }
            let _ = stdout.flush();
            if assistant.stop_reason == StopReason::Length {
                eprintln!("Response was truncated: the model reached its output token limit.");
                return 1;
            }
            0
        }
    }
}

// ============================================================================
// RPC mode
// ============================================================================

pub fn response_success(id: Option<Value>, command: &str, data: Option<Value>) -> Value {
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

pub fn response_error(id: Option<Value>, command: &str, error: impl Into<String>) -> Value {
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

/// Shared prompt payload size validation used by prompt/steer/follow_up.
fn validate_prompt_request(message: &str, value: &Value) -> Result<(), String> {
    crate::presentation::attachments::validate_prompt_payload(message, value.get("images"))
}

fn parse_images(value: Option<&Value>) -> Result<Vec<ContentBlock>, String> {
    let Some(images) = value.and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for image in images {
        let data = image.get("data").and_then(|v| v.as_str()).unwrap_or("");
        let mime = image
            .get("mimeType")
            .or_else(|| image.get("mime_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("image/png");
        if data.is_empty() {
            return Err("Image content requires base64 data".into());
        }
        out.push(ContentBlock::Image {
            data: data.to_string(),
            mime_type: mime.to_string(),
        });
    }
    Ok(out)
}

fn as_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

const MAX_FILE_ENTRIES: usize = 2000;
const MAX_FILE_READ_BYTES: usize = 512 * 1024;

fn is_skipped_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "target" | ".dipi" | "dist" | "build" | ".next" | "__pycache__"
    )
}

/// List direct entries of a directory under the session working directory.
pub fn list_workspace_dir(cwd: &Path, requested: &str) -> Result<Value, String> {
    let root = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let requested = requested.trim().trim_start_matches("./");
    let dir = if requested.is_empty() || requested == "." {
        root.clone()
    } else {
        root.join(requested)
    };
    let real = std::fs::canonicalize(&dir)
        .map_err(|e| format!("Cannot open directory {requested}: {e}"))?;
    if !real.starts_with(&root) {
        return Err("Path is outside the working directory".into());
    }
    let metadata =
        std::fs::metadata(&real).map_err(|e| format!("Cannot read directory {requested}: {e}"))?;
    if !metadata.is_dir() {
        return Err(format!("{requested} is not a directory"));
    }
    let current_rel = real
        .strip_prefix(&root)
        .unwrap_or(Path::new(""))
        .to_string_lossy()
        .replace('\\', "/");
    let parent = if current_rel.is_empty() {
        None
    } else {
        Some(
            Path::new(&current_rel)
                .parent()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default(),
        )
    };
    let entries =
        std::fs::read_dir(&real).map_err(|e| format!("Cannot read directory {requested}: {e}"))?;
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by_key(|entry| entry.file_name());
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut truncated = false;
    for entry in items {
        if dirs.len() + files.len() >= MAX_FILE_ENTRIES {
            truncated = true;
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let Ok(relative) = path.strip_prefix(&root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        if file_type.is_symlink() {
            let Ok(real) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !real.starts_with(&root) {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.is_file()
            {
                files.push(relative);
            }
            continue;
        }
        if file_type.is_dir() {
            if is_skipped_dir_name(&name) {
                continue;
            }
            dirs.push(relative);
        } else if file_type.is_file() {
            files.push(relative);
        }
    }
    dirs.sort();
    files.sort();
    Ok(json!({
        "cwd": root.to_string_lossy(),
        "path": current_rel,
        "parent": parent,
        "dirs": dirs,
        "files": files,
        "truncated": truncated,
    }))
}

fn collect_workspace_tree(
    dir: &Path,
    root: &Path,
    dirs: &mut Vec<String>,
    files: &mut Vec<String>,
    truncated: &mut bool,
) {
    if dirs.len() + files.len() >= MAX_FILE_ENTRIES {
        *truncated = true;
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by_key(|entry| entry.file_name());
    for entry in items {
        if dirs.len() + files.len() >= MAX_FILE_ENTRIES {
            *truncated = true;
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            let Ok(real) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !real.starts_with(root) {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.is_file()
            {
                files.push(relative);
            }
            continue;
        }
        if file_type.is_dir() {
            if is_skipped_dir_name(&name) {
                continue;
            }
            dirs.push(relative);
            collect_workspace_tree(&path, root, dirs, files, truncated);
        } else if file_type.is_file() {
            files.push(relative);
        }
    }
}

/// Return all workspace directories and files (capped) for @/path autocomplete.
pub fn search_workspace_files(cwd: &Path) -> Value {
    let root = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut truncated = false;
    collect_workspace_tree(&root, &root, &mut dirs, &mut files, &mut truncated);
    dirs.sort();
    files.sort();
    json!({
        "cwd": root.to_string_lossy(),
        "dirs": dirs,
        "files": files,
        "truncated": truncated,
    })
}

/// Read a text file from the session working directory, rejecting paths outside it.
pub fn read_workspace_file(cwd: &Path, requested: &str) -> Result<Value, String> {
    let requested = requested.trim();
    if requested.is_empty() {
        return Err("read_file requires path".into());
    }
    let root = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let candidate = if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        root.join(requested)
    };
    let real =
        std::fs::canonicalize(&candidate).map_err(|e| format!("Cannot open {requested}: {e}"))?;
    if !real.starts_with(&root) {
        return Err("Path is outside the working directory".into());
    }
    let metadata = std::fs::metadata(&real).map_err(|e| format!("Cannot read {requested}: {e}"))?;
    if metadata.is_dir() {
        return Err(format!("{requested} is a directory"));
    }
    use std::io::Read;
    let mut file =
        std::fs::File::open(&real).map_err(|e| format!("Cannot open {requested}: {e}"))?;
    let mut bytes = Vec::new();
    let mut limited = (&mut file).take((MAX_FILE_READ_BYTES + 1) as u64);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read {requested}: {e}"))?;
    let truncated = bytes.len() > MAX_FILE_READ_BYTES;
    if truncated {
        bytes.truncate(MAX_FILE_READ_BYTES);
    }
    if bytes.contains(&0) {
        return Err(format!("{requested} is a binary file"));
    }
    let content = String::from_utf8_lossy(&bytes).to_string();
    let path = real
        .strip_prefix(&root)
        .unwrap_or(&real)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(json!({
        "path": path,
        "content": content,
        "size": metadata.len(),
        "truncated": truncated,
    }))
}

/// Load an attachment for the Web UI `/attach <path>` command using the shared
/// `presentation::attachments` rules (images <= 10 MiB as base64, text files
/// truncated to 512 KiB, binary/oversized/directory errors verbatim).
pub fn read_attachment_payload(cwd: &Path, requested: &str) -> Result<Value, String> {
    let requested = requested.trim();
    if requested.is_empty() {
        return Err("read_attachment requires path".into());
    }
    let base = if cwd.as_os_str().is_empty() {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        cwd.to_path_buf()
    };
    let resolved = dipi_core::config::normalize_path(Path::new(requested), &base);
    let root = std::fs::canonicalize(&base).unwrap_or_else(|_| base.clone());
    let target = match std::fs::canonicalize(&resolved) {
        Ok(real) => {
            if !real.starts_with(&root) {
                return Err("Path is outside the working directory".into());
            }
            real
        }
        Err(_) => resolved,
    };
    match crate::presentation::attachments::load_attachment(&target)? {
        crate::presentation::attachments::LoadedAttachment::Image(image) => Ok(json!({
            "kind": "image",
            "name": image.name,
            "mimeType": image.mime_type,
            "data": image.data,
            "size": image.size,
        })),
        crate::presentation::attachments::LoadedAttachment::Text(file) => Ok(json!({
            "kind": "text",
            "name": file.name,
            "content": file.content,
            "size": file.size,
            "truncated": file.truncated,
        })),
    }
}

async fn validate_session_file(session: &AgentSession, requested: &str) -> Result<PathBuf, String> {
    let requested = requested.trim();
    if requested.is_empty() {
        return Err("sessionPath is required".into());
    }
    let cwd = session.cwd().await;
    let candidate = if Path::new(requested).is_absolute() {
        PathBuf::from(requested)
    } else {
        cwd.join(requested)
    };
    let mut roots = Vec::new();
    if let Some(dir) = &session.paths.session_dir
        && let Ok(root) = std::fs::canonicalize(dir)
    {
        roots.push(root);
    }
    let agent_sessions = session.paths.agent_dir.join("sessions");
    if let Ok(root) = std::fs::canonicalize(&agent_sessions) {
        roots.push(root);
    }
    if let Some(current) = session.session_file().await
        && let Some(parent) = Path::new(&current).parent()
        && let Ok(root) = std::fs::canonicalize(parent)
    {
        roots.push(root);
    }
    dipi_core::session::validate_session_file_path(&candidate, &roots)
}

async fn delete_session_file(session: &AgentSession, requested: &str) -> Result<String, String> {
    let real = validate_session_file(session, requested).await?;
    if let Some(current) = session.session_file().await
        && std::fs::canonicalize(&current)
            .map(|p| p == real)
            .unwrap_or(false)
    {
        return Err("Cannot delete the active session; switch or start a new session first".into());
    }
    std::fs::remove_file(&real)
        .map_err(|e| format!("Cannot delete session file {}: {e}", real.display()))?;
    Ok(real.to_string_lossy().to_string())
}

async fn rename_session_file(
    session: &AgentSession,
    requested_path: &str,
    name: &str,
) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Session name cannot be empty".into());
    }
    let real = validate_session_file(session, requested_path).await?;
    let is_current = if let Some(current) = session.session_file().await {
        std::fs::canonicalize(&current)
            .map(|p| p == real)
            .unwrap_or(false)
    } else {
        false
    };
    if is_current {
        session.set_session_name(trimmed).await?;
    } else {
        let mut manager = dipi_core::session::SessionManager::open(
            &real,
            &session.paths.agent_dir,
            session.paths.session_dir.as_deref(),
            true,
        )?;
        manager.append_session_info(Some(trimmed))?;
    }
    Ok(real.to_string_lossy().to_string())
}

pub fn session_list_values(
    dir: &Path,
    current_id: &str,
    current_file: Option<&Path>,
    current_streaming: bool,
) -> Vec<Value> {
    dipi_core::session::list_sessions_in_dir(dir)
        .into_iter()
        .map(|info| {
            let is_current =
                info.id == current_id || current_file.is_some_and(|f| f == info.path.as_path());
            json!({
                "path": info.path.to_string_lossy(),
                "id": info.id,
                "cwd": info.cwd,
                "name": info.name,
                "workspaceName": info.workspace_name,
                "created": info.created,
                "messageCount": info.message_count,
                "firstMessage": info.first_message,
                "streaming": is_current && current_streaming,
            })
        })
        .collect()
}

pub async fn dispatch_command(session: &Arc<AgentSession>, value: Value) -> Result<Value, Value> {
    let id = value.get("id").cloned();
    let command = match value.get("type").and_then(|v| v.as_str()) {
        Some(c) => c.to_string(),
        None => {
            return Err(response_error(id, "parse", "Missing command type"));
        }
    };
    let err = |msg: String| response_error(id.clone(), &command, msg);
    match command.as_str() {
        "prompt" => {
            let Some(message) = as_string(&value, "message") else {
                return Err(err("prompt requires message".into()));
            };
            if let Err(e) = validate_prompt_request(&message, &value) {
                return Err(err(e));
            }
            let images = match parse_images(value.get("images")) {
                Ok(i) => i,
                Err(e) => return Err(err(e)),
            };
            let behavior = match value.get("streamingBehavior").and_then(|v| v.as_str()) {
                Some("steer") => Some(StreamingBehavior::Steer),
                Some("followUp") => Some(StreamingBehavior::FollowUp),
                Some(other) => return Err(err(format!("Invalid streamingBehavior: {other}"))),
                None => None,
            };
            match session.submit(message, images, behavior).await {
                Ok(disposition) => Ok(response_success(
                    id,
                    "prompt",
                    Some(json!({"disposition": disposition})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "steer" => {
            let Some(message) = as_string(&value, "message") else {
                return Err(err("steer requires message".into()));
            };
            if let Err(e) = validate_prompt_request(&message, &value) {
                return Err(err(e));
            }
            let images = match parse_images(value.get("images")) {
                Ok(i) => i,
                Err(e) => return Err(err(e)),
            };
            let (expanded, extra_images) = match session.resolve_input(&message).await {
                Ok(v) => v,
                Err(e) => return Err(err(e)),
            };
            let mut images = images;
            images.extend(extra_images);
            session
                .push_steering(dipi_core::agent::QueuedPrompt::new(expanded, images))
                .await;
            Ok(response_success(
                id,
                "steer",
                Some(json!({"disposition": "queued"})),
            ))
        }
        "follow_up" => {
            let Some(message) = as_string(&value, "message") else {
                return Err(err("follow_up requires message".into()));
            };
            if let Err(e) = validate_prompt_request(&message, &value) {
                return Err(err(e));
            }
            let images = match parse_images(value.get("images")) {
                Ok(i) => i,
                Err(e) => return Err(err(e)),
            };
            let (expanded, extra_images) = match session.resolve_input(&message).await {
                Ok(v) => v,
                Err(e) => return Err(err(e)),
            };
            let mut images = images;
            images.extend(extra_images);
            session
                .push_follow_up(dipi_core::agent::QueuedPrompt::new(expanded, images))
                .await;
            Ok(response_success(
                id,
                "follow_up",
                Some(json!({"disposition": "queued"})),
            ))
        }
        "abort" => {
            session.signal_abort();
            Ok(response_success(
                id,
                "abort",
                Some(json!({"accepted": true})),
            ))
        }
        "clear_queue" => {
            let (steering, follow_up) = session.clear_queue().await;
            Ok(response_success(
                id,
                "clear_queue",
                Some(json!({"steering": steering, "followUp": follow_up})),
            ))
        }
        "cancel_queue_item" => {
            let Some(kind) = as_string(&value, "kind") else {
                return Err(err("cancel_queue_item requires kind".into()));
            };
            let Some(text) = as_string(&value, "text") else {
                return Err(err("cancel_queue_item requires text".into()));
            };
            let steering = match kind.as_str() {
                "steer" => true,
                "queue" | "follow_up" | "followUp" => false,
                other => return Err(err(format!("Invalid queue kind: {other}"))),
            };
            let removed = session.cancel_queued(steering, &text).await;
            Ok(response_success(
                id,
                "cancel_queue_item",
                Some(json!({"removed": removed.is_some(), "text": removed.unwrap_or_default()})),
            ))
        }
        "new_session" => match session.new_session().await {
            Ok(()) => Ok(response_success(
                id,
                "new_session",
                Some(json!({"cancelled": false})),
            )),
            Err(e) => Err(err(e)),
        },
        "get_state" => Ok(response_success(
            id,
            "get_state",
            Some(session.get_state().await),
        )),
        "get_messages" => {
            let (messages, live) = session.get_messages_and_live_state().await;
            let total = messages.len();
            let offset = value.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = value
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let paged: Vec<_> = if value.get("offset").is_some() || limit.is_some() {
                messages
                    .into_iter()
                    .skip(offset)
                    .take(limit.unwrap_or(usize::MAX))
                    .collect()
            } else {
                messages
            };
            let has_more = offset.saturating_add(paged.len()) < total;
            Ok(response_success(
                id,
                "get_messages",
                Some(json!({
                    "messages": serde_json::to_value(paged).unwrap_or(json!([])),
                    "liveState": serde_json::to_value(live).unwrap_or(Value::Null),
                    "isStreaming": session.is_streaming(),
                    "total": total,
                    "offset": offset,
                    "hasMore": has_more,
                })),
            ))
        }
        "set_model" => {
            let Some(provider) = as_string(&value, "provider") else {
                return Err(err("set_model requires provider".into()));
            };
            let Some(model_id) = as_string(&value, "modelId") else {
                return Err(err("set_model requires modelId".into()));
            };
            match session.set_model(&provider, &model_id).await {
                Ok(model) => Ok(response_success(
                    id,
                    "set_model",
                    Some(serde_json::to_value(model).unwrap_or(Value::Null)),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "cycle_model" => {
            let data = session.cycle_model().await.unwrap_or(Value::Null);
            Ok(response_success(id, "cycle_model", Some(data)))
        }
        "get_available_models" => {
            let models = session.available_models();
            Ok(response_success(
                id,
                "get_available_models",
                Some(json!({"models": serde_json::to_value(models).unwrap_or(json!([]))})),
            ))
        }
        "cycle_thinking_level" => {
            let data = match session.cycle_thinking_level().await {
                Some(level) => json!({"level": level.as_str()}),
                None => Value::Null,
            };
            Ok(response_success(id, "cycle_thinking_level", Some(data)))
        }
        "get_available_thinking_levels" => {
            let model = session.model().await;
            let levels: Vec<&str> = session
                .available_thinking_levels(&model)
                .iter()
                .map(|l| l.as_str())
                .collect();
            Ok(response_success(
                id,
                "get_available_thinking_levels",
                Some(json!({"levels": levels})),
            ))
        }
        "set_steering_mode" => {
            let Some(mode) = as_string(&value, "mode") else {
                return Err(err("set_steering_mode requires mode".into()));
            };
            match session.set_steering_mode(&mode) {
                Ok(()) => Ok(response_success(id, "set_steering_mode", None)),
                Err(e) => Err(err(e)),
            }
        }
        "set_follow_up_mode" => {
            let Some(mode) = as_string(&value, "mode") else {
                return Err(err("set_follow_up_mode requires mode".into()));
            };
            match session.set_follow_up_mode(&mode) {
                Ok(()) => Ok(response_success(id, "set_follow_up_mode", None)),
                Err(e) => Err(err(e)),
            }
        }
        "compact" => {
            let instructions = as_string(&value, "customInstructions");
            match session.start_compaction(instructions, true) {
                Ok(()) => Ok(response_success(
                    id,
                    "compact",
                    Some(json!({"started": true})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "answer_question" => {
            let question_id =
                as_string(&value, "questionId").or_else(|| as_string(&value, "question_id"));
            let answer = as_string(&value, "answer");
            let cancelled = value
                .get("cancelled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match session
                .answer_question(question_id.as_deref(), answer.as_deref(), cancelled)
                .await
            {
                Ok(()) => Ok(response_success(id, "answer_question", None)),
                Err(e) => Err(err(e)),
            }
        }
        "set_auto_compaction" => {
            let enabled = value
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            session
                .auto_compaction_enabled
                .store(enabled, std::sync::atomic::Ordering::SeqCst);
            Ok(response_success(id, "set_auto_compaction", None))
        }
        "set_auto_retry" => {
            let enabled = value
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            session
                .auto_retry_enabled
                .store(enabled, std::sync::atomic::Ordering::SeqCst);
            Ok(response_success(id, "set_auto_retry", None))
        }
        "abort_retry" => {
            session.abort_retry();
            Ok(response_success(id, "abort_retry", None))
        }
        "bash" => {
            let Some(command) = as_string(&value, "command") else {
                return Err(err("bash requires command".into()));
            };
            let exclude = value
                .get("excludeFromContext")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let bash_id = id.as_ref().and_then(|v| v.as_str()).map(|s| s.to_string());
            let result = session.run_bash(&command, exclude, bash_id).await;
            Ok(response_success(id, "bash", Some(result)))
        }
        "abort_bash" => {
            session.abort_bash();
            Ok(response_success(id, "abort_bash", None))
        }
        "get_session_stats" => Ok(response_success(
            id,
            "get_session_stats",
            Some(session.get_session_stats().await),
        )),
        "export_html" => {
            let output = as_string(&value, "outputPath").map(PathBuf::from);
            match session.export_html(output.as_deref()).await {
                Ok(path) => Ok(response_success(
                    id,
                    "export_html",
                    Some(json!({"path": path.to_string_lossy()})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "switch_session" => {
            let Some(path) = as_string(&value, "sessionPath") else {
                return Err(err("switch_session requires sessionPath".into()));
            };
            match session.switch_session(Path::new(&path)).await {
                Ok(()) => Ok(response_success(
                    id,
                    "switch_session",
                    Some(json!({"cancelled": false})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "fork" => {
            let Some(entry_id) = as_string(&value, "entryId") else {
                return Err(err("fork requires entryId".into()));
            };
            match session.fork(&entry_id).await {
                Ok((text, _path)) => Ok(response_success(
                    id,
                    "fork",
                    Some(json!({"text": text, "cancelled": false})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "clone" => match session.clone_session().await {
            Ok(_) => Ok(response_success(
                id,
                "clone",
                Some(json!({"cancelled": false})),
            )),
            Err(e) => Err(err(e)),
        },
        "get_fork_messages" => {
            let messages: Vec<Value> = session
                .get_fork_messages()
                .await
                .into_iter()
                .map(|(entry_id, text)| json!({"entryId": entry_id, "text": text}))
                .collect();
            Ok(response_success(
                id,
                "get_fork_messages",
                Some(json!({"messages": messages})),
            ))
        }
        "get_entries" => {
            let since = as_string(&value, "since");
            match session.get_entries(since.as_deref()).await {
                Ok(data) => Ok(response_success(id, "get_entries", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "get_tree" => Ok(response_success(
            id,
            "get_tree",
            Some(session.get_tree().await),
        )),
        "get_last_assistant_text" => Ok(response_success(
            id,
            "get_last_assistant_text",
            Some(json!({"text": session.get_last_assistant_text().await})),
        )),
        "set_workspace_name" => {
            let name = value
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "-");
            match session.set_workspace_name(name).await {
                Ok(name) => Ok(response_success(
                    id,
                    "set_workspace_name",
                    Some(json!({"workspaceName": name})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "set_session_name" => {
            let Some(name) = as_string(&value, "name") else {
                return Err(err("set_session_name requires name".into()));
            };
            match session.set_session_name(&name).await {
                Ok(()) => Ok(response_success(id, "set_session_name", None)),
                Err(e) => Err(err(e)),
            }
        }
        "get_commands" => {
            let commands = session.get_commands().await;
            Ok(response_success(
                id,
                "get_commands",
                Some(json!({
                    "commands": commands,
                    "helpText": crate::presentation::command_list::help_text(),
                })),
            ))
        }
        "list_files" => {
            let cwd = session.cwd().await;
            let requested = as_string(&value, "path").unwrap_or_default();
            match list_workspace_dir(&cwd, &requested) {
                Ok(data) => Ok(response_success(id, "list_files", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "search_files" => {
            let cwd = session.cwd().await;
            Ok(response_success(
                id,
                "search_files",
                Some(search_workspace_files(&cwd)),
            ))
        }
        "read_file" => {
            let Some(path) = as_string(&value, "path") else {
                return Err(err("read_file requires path".into()));
            };
            let cwd = session.cwd().await;
            match read_workspace_file(&cwd, &path) {
                Ok(data) => Ok(response_success(id, "read_file", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "read_attachment" => {
            let Some(path) = as_string(&value, "path") else {
                return Err(err("read_attachment requires path".into()));
            };
            let cwd = session.cwd().await;
            match read_attachment_payload(&cwd, &path) {
                Ok(data) => Ok(response_success(id, "read_attachment", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "delete_session" => {
            let Some(path) = as_string(&value, "sessionPath").or_else(|| as_string(&value, "path"))
            else {
                return Err(err("delete_session requires sessionPath".into()));
            };
            match delete_session_file(session, &path).await {
                Ok(removed) => Ok(response_success(
                    id,
                    "delete_session",
                    Some(json!({"path": removed})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "rename_session" => {
            let Some(path) = as_string(&value, "sessionPath") else {
                return Err(err("rename_session requires sessionPath".into()));
            };
            let Some(name) = as_string(&value, "name") else {
                return Err(err("rename_session requires name".into()));
            };
            match rename_session_file(session, &path, &name).await {
                Ok(path) => Ok(response_success(
                    id,
                    "rename_session",
                    Some(json!({"path": path, "name": name.trim()})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "get_skills" => {
            let skills = {
                let resources = session.resources.lock().await;
                resources.resources.skills.clone()
            };
            let list: Vec<Value> = skills
                .iter()
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "description": skill.description,
                        "filePath": skill.file_path.to_string_lossy(),
                    })
                })
                .collect();
            Ok(response_success(
                id,
                "get_skills",
                Some(json!({"skills": list})),
            ))
        }
        "get_mcp" => {
            let mcp = session.mcp_handle();
            let list: Vec<Value> = mcp
                .statuses
                .values()
                .map(|status| {
                    json!({
                        "name": status.name,
                        "transport": status.transport,
                        "toolCount": status.tool_count,
                        "connected": status.connected,
                        "error": status.error,
                    })
                })
                .collect();
            Ok(response_success(
                id,
                "get_mcp",
                Some(json!({"servers": list, "prompts": mcp.prompts_json()})),
            ))
        }
        "get_mcp_prompt" => {
            let Some(server) = as_string(&value, "server") else {
                return Err(err("get_mcp_prompt requires server".into()));
            };
            let Some(name) = as_string(&value, "name") else {
                return Err(err("get_mcp_prompt requires name".into()));
            };
            let args_text = as_string(&value, "arguments").unwrap_or_default();
            match session
                .fetch_mcp_prompt(&server, &name, &args_text, None)
                .await
            {
                Ok(result) => {
                    let (text, images) = dipi_mcp::prompt_result_parts(&result);
                    let images: Vec<Value> = images
                        .into_iter()
                        .map(|(data, mime)| json!({"data": data, "mimeType": mime}))
                        .collect();
                    Ok(response_success(
                        id,
                        "get_mcp_prompt",
                        Some(json!({"text": text, "images": images})),
                    ))
                }
                Err(e) => Err(err(e)),
            }
        }
        "reload_resources" => {
            session.reload_resources().await;
            Ok(response_success(id, "reload_resources", None))
        }
        "list_sessions" => {
            let file = session.session_file().await;
            let dir = session
                .paths
                .session_dir
                .clone()
                .unwrap_or_else(|| session.paths.agent_dir.join("sessions"));
            let current_id = session.session_id().await;
            let current_streaming = session.is_streaming();
            let sessions = session_list_values(
                &dir,
                &current_id,
                file.as_deref().map(Path::new),
                current_streaming,
            );
            Ok(response_success(
                id,
                "list_sessions",
                Some(json!({"sessions": sessions})),
            ))
        }
        "list_live_sessions" => {
            let state = session.get_state().await;
            let mut sessions = Vec::new();
            if state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .is_some_and(|f| !f.is_empty())
            {
                sessions.push(json!({
                    "sessionId": state.get("sessionId"),
                    "sessionName": state.get("sessionName"),
                    "workspaceName": state.get("workspaceName"),
                    "sessionFile": state.get("sessionFile"),
                    "cwd": state.get("cwd"),
                    "created": state.get("sessionCreated"),
                    "isStreaming": state.get("isStreaming"),
                    "messageCount": state.get("messageCount"),
                }));
            }
            Ok(response_success(
                id,
                "list_live_sessions",
                Some(json!({"sessions": sessions})),
            ))
        }
        "resolve_session" => {
            let Some(query) = as_string(&value, "query") else {
                return Err(err("resolve_session requires query".into()));
            };
            let cwd = session.cwd().await;
            let path = dipi_core::session::resolve_session_path(
                &query,
                &session.paths.agent_dir,
                session.paths.session_dir.as_deref(),
                &cwd,
            );
            Ok(response_success(
                id,
                "resolve_session",
                Some(json!({
                    "path": path.map(|p| p.to_string_lossy().to_string())
                })),
            ))
        }
        "set_cwd" => {
            let Some(path) = as_string(&value, "cwd").or_else(|| as_string(&value, "path")) else {
                return Err(err("set_cwd requires cwd".into()));
            };
            match session.set_cwd(Path::new(&path)).await {
                Ok(cwd) => Ok(response_success(
                    id,
                    "set_cwd",
                    Some(json!({"cwd": cwd.to_string_lossy()})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "set_thinking_level" => {
            let Some(level_str) = as_string(&value, "level") else {
                return Err(err("set_thinking_level requires level".into()));
            };
            let Some(level) = dipi_ai::ThinkingLevel::parse(&level_str) else {
                return Err(err(format!("Invalid thinking level: {level_str}")));
            };
            let clamped = session.set_thinking_level(level).await;
            Ok(response_success(
                id,
                "set_thinking_level",
                Some(json!({"level": clamped.as_str()})),
            ))
        }
        other => Err(err(format!("Unknown command: {other}"))),
    }
}

pub async fn run_rpc_mode(session: Arc<AgentSession>) -> i32 {
    session.set_events(EventBus::callback(Arc::new(|event: SessionEvent| {
        let _ = write_json_line(&event.to_json());
    })));
    use tokio::io::AsyncBufReadExt;
    let stdin = tokio::io::stdin();
    let mut reader = tokio::io::BufReader::new(stdin);
    loop {
        let mut line = String::new();
        let n = match reader.read_line(&mut line).await {
            Ok(n) => n,
            Err(e) => {
                eprintln!("RPC stdin read error: {e}");
                return 1;
            }
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let response =
                    response_error(None, "parse", format!("Failed to parse command: {e}"));
                let _ = write_json_line(&response);
                continue;
            }
        };
        match dispatch_command(&session, value).await {
            Ok(response) | Err(response) => {
                let _ = write_json_line(&response);
            }
        }
    }
    // Orderly shutdown: wait for active work to settle without interrupting it.
    session.wait_until_idle().await;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dipi-modes-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn workspace_file_listing_and_safe_read() {
        let dir = temp_dir("files");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "hello\n").unwrap();
        std::fs::write(dir.join("target/hidden.txt"), "skip\n").unwrap();
        let tree = search_workspace_files(&dir);
        assert!(
            tree["dirs"].as_array().unwrap().contains(&json!("src")),
            "{tree}"
        );
        assert!(
            tree["files"]
                .as_array()
                .unwrap()
                .contains(&json!("src/main.rs")),
            "{tree}"
        );
        assert!(
            !tree["dirs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d == "target"),
            "{tree}"
        );
        let root = list_workspace_dir(&dir, "").unwrap();
        assert!(
            root["dirs"].as_array().unwrap().contains(&json!("src")),
            "{root}"
        );
        assert!(
            root["files"]
                .as_array()
                .unwrap()
                .contains(&json!("notes.txt")),
            "{root}"
        );
        assert!(
            !root["dirs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d == "target"),
            "{root}"
        );
        assert_eq!(root["path"], "");
        assert!(root["parent"].is_null());
        let sub = list_workspace_dir(&dir, "src").unwrap();
        assert_eq!(sub["path"], "src");
        assert_eq!(sub["parent"], "");
        assert!(
            sub["files"]
                .as_array()
                .unwrap()
                .contains(&json!("src/main.rs")),
            "{sub}"
        );

        let data = read_workspace_file(&dir, "notes.txt").unwrap();
        assert_eq!(data["path"], "notes.txt");
        assert_eq!(data["content"], "hello\n");
        assert_eq!(data["truncated"], false);
        assert!(read_workspace_file(&dir, "../escape.txt").is_err());
        assert!(read_workspace_file(&dir, "src").is_err());
        std::fs::write(dir.join("binary.bin"), [0u8, 1, 2, 3]).unwrap();
        assert!(read_workspace_file(&dir, "binary.bin").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_request_validation_rejects_oversized_images() {
        use crate::presentation::attachments::max_image_base64_len;
        let max_b64 = max_image_base64_len();
        let ok = json!({"type": "prompt", "message": "hi", "images": [{"data": "A".repeat(max_b64), "mimeType": "image/png"}]});
        assert!(validate_prompt_request("hi", &ok).is_ok());
        let bad = json!({"type": "prompt", "message": "hi", "images": [{"data": "A".repeat(max_b64 + 1), "mimeType": "image/png"}]});
        let err = validate_prompt_request("hi", &bad).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        let response = response_error(Some(json!(7)), "prompt", err);
        assert_eq!(response["type"], "response");
        assert_eq!(response["command"], "prompt");
        assert_eq!(response["success"], false);
        assert_eq!(response["id"], 7);
    }

    #[test]
    fn read_attachment_payload_loads_text_and_images_with_shared_limits() {
        let dir = tempfile::tempdir().unwrap();
        // Use a distinctive root to exercise relative path resolution.
        std::fs::write(dir.path().join("notes.txt"), "hello\n").unwrap();
        let png = b"\x89PNG\r\n\x1a\n_test";
        std::fs::write(dir.path().join("pic.png"), png).unwrap();
        let text = read_attachment_payload(dir.path(), "notes.txt").unwrap();
        assert_eq!(text["kind"], "text");
        assert_eq!(text["name"], "notes.txt");
        assert_eq!(text["content"], "hello\n");
        assert_eq!(text["size"], 6);
        assert_eq!(text["truncated"], false);

        let image = read_attachment_payload(dir.path(), "pic.png").unwrap();
        assert_eq!(image["kind"], "image");
        assert_eq!(image["name"], "pic.png");
        assert_eq!(image["mimeType"], "image/png");
        assert_eq!(image["size"], png.len() as u64);
        assert!(image["data"].as_str().unwrap().starts_with("iVBORw0KGg"));

        let missing = read_attachment_payload(dir.path(), "missing.txt").unwrap_err();
        assert!(missing.starts_with("file not found:"), "{missing}");
        let dir_err = read_attachment_payload(dir.path(), ".").unwrap_err();
        assert!(dir_err.starts_with("is a directory:"), "{dir_err}");
        std::fs::write(dir.path().join("bin.dat"), [0u8, 1, 2]).unwrap();
        let bin_err = read_attachment_payload(dir.path(), "bin.dat").unwrap_err();
        assert!(
            bin_err.starts_with("binary file not supported:"),
            "{bin_err}"
        );
        assert!(read_attachment_payload(dir.path(), "  ").is_err());
    }
    #[test]
    fn file_args_use_shared_attachment_limits() {
        let dir = temp_dir("file-args");
        let binary = dir.join("binary.txt");
        std::fs::write(&binary, [0u8, 1, 2, 3]).unwrap();
        let err = process_file_args(&[binary.to_string_lossy().into_owned()], &dir).unwrap_err();
        assert!(err.contains("binary file not supported"), "{err}");
        let huge_image = dir.join("huge.png");
        let file = std::fs::File::create(&huge_image).unwrap();
        file.set_len(10 * 1024 * 1024 + 1).unwrap();
        let err =
            process_file_args(&[huge_image.to_string_lossy().into_owned()], &dir).unwrap_err();
        assert!(err.contains("image too large"), "{err}");
        let big_text = dir.join("big.txt");
        std::fs::write(&big_text, vec![b'a'; 600 * 1024]).unwrap();
        let (text, _) =
            process_file_args(&[big_text.to_string_lossy().into_owned()], &dir).unwrap();
        assert!(text.len() < 600 * 1024, "text attachment must be capped");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[cfg(unix)]
    #[test]
    fn workspace_tree_does_not_follow_symlink_directories_or_escape_root() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("symlink-tree");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        symlink(&dir, dir.join("loop")).unwrap();
        let outside = temp_dir("symlink-outside");
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        symlink(outside.join("secret.txt"), dir.join("outside.txt")).unwrap();
        let tree = search_workspace_files(&dir);
        let dirs: Vec<String> = tree["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let files: Vec<String> = tree["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert!(dirs.contains(&"src".to_string()), "{dirs:?}");
        assert!(
            !dirs.iter().any(|d| d == "loop" || d.starts_with("loop/")),
            "{dirs:?}"
        );
        assert!(files.contains(&"src/main.rs".to_string()), "{files:?}");
        assert!(!files.iter().any(|f| f == "outside.txt"), "{files:?}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }
    #[test]
    fn read_attachment_payload_rejects_workspace_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = outside_dir.path().join("secret.txt");
        std::fs::write(&outside, "secret").unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        assert!(read_attachment_payload(&work, "../escape.txt").is_err());
        let abs = outside.to_string_lossy().to_string();
        let err = read_attachment_payload(&work, &abs).unwrap_err();
        assert!(err.contains("outside the working directory"), "{err}");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, work.join("link.txt")).unwrap();
            let err = read_attachment_payload(&work, "link.txt").unwrap_err();
            assert!(err.contains("outside the working directory"), "{err}");
            let inside = work.join("inside.txt");
            std::fs::write(&inside, "inside").unwrap();
            let ok = read_attachment_payload(&work, "inside.txt").unwrap();
            assert_eq!(ok["content"], "inside");
        }
    }
    #[test]
    fn json_mode_exit_code_matches_prompt_result() {
        use dipi_core::agent::PromptRunResult;
        assert_eq!(json_mode_exit_code(None), 0);
        assert_eq!(json_mode_exit_code(Some(&PromptRunResult::default())), 0);
        assert_eq!(
            json_mode_exit_code(Some(&PromptRunResult {
                aborted: true,
                ..Default::default()
            })),
            1
        );
        assert_eq!(
            json_mode_exit_code(Some(&PromptRunResult {
                error: Some("boom".into()),
                ..Default::default()
            })),
            1
        );
    }
}
