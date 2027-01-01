use crate::paths::normalize_path;
use crate::types::*;
use serde_json::Value;
use std::io::BufRead;
use std::path::{Path, PathBuf};

fn parse_session_header(path: &Path) -> Option<SessionHeader> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed).ok()?;
        return SessionHeader::from_value(&value);
    }
}

pub fn parse_session_info(path: &Path) -> Option<SessionInfo> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    let mut header: Option<SessionHeader> = None;
    let mut message_count = 0usize;
    let mut first_message = String::new();
    let mut name = None;
    let mut last_activity: Option<i64> = None;
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if header.is_none() {
            header = SessionHeader::from_value(&value);
            header.as_ref()?;
            continue;
        }
        let kind = value.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "session_info" {
            name = value
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if kind != "message" {
            continue;
        }
        message_count += 1;
        let Some(msg) = value.get("message") else {
            continue;
        };
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        if let Some(ts) = msg.get("timestamp").and_then(|v| v.as_i64()) {
            last_activity = Some(last_activity.unwrap_or(0).max(ts));
        }
        if first_message.is_empty() && role == "user" {
            let text = match msg.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(blocks)) => blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => String::new(),
            };
            if !text.is_empty() {
                first_message = text;
            }
        }
    }
    let header = header?;
    let workspace_name = header
        .extra
        .get("workspaceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let modified_ms = last_activity.unwrap_or_else(|| {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    });
    Some(SessionInfo {
        path: path.to_path_buf(),
        id: header.id,
        cwd: header.cwd,
        name,
        workspace_name,
        created: header.timestamp,
        modified_ms,
        message_count,
        first_message: if first_message.is_empty() {
            "(no messages)".into()
        } else {
            first_message
        },
    })
}

pub fn list_sessions_in_dir(dir: &Path) -> Vec<SessionInfo> {
    let mut out = Vec::new();
    for path in list_jsonl_files(dir, true) {
        if let Some(info) = parse_session_info(&path) {
            out.push(info);
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.modified_ms));
    out
}

/// Human-readable fallback title for an unnamed/empty session.
pub fn default_session_title(created: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(created)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("Session %m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| "Session".into())
}

fn list_jsonl_files(dir: &Path, recursive: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if recursive {
                out.extend(list_jsonl_files(&path, true));
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
    out
}

/// Validate that `path` is an existing session JSONL file located under one
/// of the supplied session storage roots. Rejects arbitrary files, symlink
/// escapes, and files whose header is not a dipi session header.
pub fn validate_session_file_path(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let real = std::fs::canonicalize(path)
        .map_err(|e| format!("Cannot open session file {}: {e}", path.display()))?;
    if real.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
        return Err("Refusing to access a non-session file".into());
    }
    let mut under_root = false;
    for root in roots {
        if let Ok(root) = std::fs::canonicalize(root)
            && real.starts_with(&root)
        {
            under_root = true;
            break;
        }
    }
    if !under_root {
        return Err("Refusing to access a file outside session storage".into());
    }
    if parse_session_header(&real).is_none() {
        return Err("Refusing to access a non-session file".into());
    }
    Ok(real)
}

/// Find session by path or full/partial ID across agent session storage.
pub fn resolve_session_path(
    query: &str,
    agent_dir: &Path,
    custom_session_dir: Option<&Path>,
    cwd: &Path,
) -> Option<PathBuf> {
    if query.trim().is_empty() {
        return None;
    }
    let direct = normalize_path(Path::new(query), cwd);
    if direct.is_file() {
        if direct.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
            && parse_session_header(&direct).is_some()
        {
            return Some(direct);
        }
        return None;
    }
    let mut roots = Vec::new();
    if let Some(custom) = custom_session_dir {
        roots.push(normalize_path(custom, cwd));
    } else {
        roots.push(agent_dir.join("sessions"));
    }
    let mut candidates = Vec::new();
    for root in roots {
        for path in list_jsonl_files(&root, true) {
            let Some(header) = parse_session_header(&path) else {
                continue;
            };
            if header.id == query || header.id.starts_with(query) {
                let modified_ms = parse_session_info(&path)
                    .map(|info| info.modified_ms)
                    .or_else(|| {
                        std::fs::metadata(&path)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_millis() as i64)
                    })
                    .unwrap_or(0);
                candidates.push((modified_ms, path));
            }
        }
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

pub fn find_most_recent_session(
    agent_dir: &Path,
    custom_session_dir: Option<&Path>,
    _cwd: &Path,
) -> Option<PathBuf> {
    let sessions = if let Some(custom) = custom_session_dir {
        list_sessions_in_dir(custom)
    } else {
        list_sessions_in_dir(&agent_dir.join("sessions"))
    };
    sessions.into_iter().next().map(|s| s.path)
}
