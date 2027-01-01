use crate::paths::normalize_path;
use crate::types::*;
use serde_json::Value;
use std::io::BufRead;
use std::path::{Path, PathBuf};

const MAX_SESSION_LINE_BYTES: usize = 32 * 1024 * 1024;
const MAX_SESSION_DIR_DEPTH: usize = 32;

fn read_line_capped<R: BufRead>(
    reader: &mut R,
    cap: usize,
) -> std::io::Result<Option<(Vec<u8>, usize, bool)>> {
    let mut bytes = Vec::new();
    let mut actual_len = 0usize;
    let mut any = false;
    let mut had_newline = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        any = true;
        if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let chunk = &buf[..pos];
            actual_len = actual_len.saturating_add(chunk.len());
            if bytes.len() < cap {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&chunk[..room.min(chunk.len())]);
            }
            reader.consume(pos + 1);
            had_newline = true;
            break;
        } else {
            actual_len = actual_len.saturating_add(buf.len());
            if bytes.len() < cap {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&buf[..room.min(buf.len())]);
            }
            let consumed = buf.len();
            reader.consume(consumed);
        }
    }
    if !any {
        Ok(None)
    } else {
        Ok(Some((bytes, actual_len, had_newline)))
    }
}

pub(crate) fn parse_session_header_limited(path: &Path, max_line: usize) -> Option<SessionHeader> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    loop {
        let (bytes, actual_len, _) = read_line_capped(&mut reader, max_line).ok()??;
        if actual_len > max_line {
            return None;
        }
        let line = String::from_utf8(bytes).ok()?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed).ok()?;
        return SessionHeader::from_value(&value);
    }
}

fn parse_session_header(path: &Path) -> Option<SessionHeader> {
    parse_session_header_limited(path, MAX_SESSION_LINE_BYTES)
}

pub(crate) fn parse_session_info_limited(path: &Path, max_line: usize) -> Option<SessionInfo> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut header: Option<SessionHeader> = None;
    let mut message_count = 0usize;
    let mut first_message = String::new();
    let mut name = None;
    let mut last_activity: Option<i64> = None;
    loop {
        let next = read_line_capped(&mut reader, max_line).ok()?;
        let Some((bytes, actual_len, _)) = next else {
            break;
        };
        if actual_len > max_line {
            header.as_ref()?;
            continue;
        }
        let Ok(line) = String::from_utf8(bytes) else {
            continue;
        };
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

pub fn parse_session_info(path: &Path) -> Option<SessionInfo> {
    parse_session_info_limited(path, MAX_SESSION_LINE_BYTES)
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
    let mut visited = std::collections::HashSet::new();
    list_jsonl_files_inner(dir, recursive, 0, &mut visited, &mut out);
    out
}

fn list_jsonl_files_inner(
    dir: &Path,
    recursive: bool,
    depth: usize,
    visited: &mut std::collections::HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if depth > MAX_SESSION_DIR_DEPTH {
        return;
    }
    let Ok(canonical) = std::fs::canonicalize(dir) else {
        return;
    };
    if !visited.insert(canonical) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            if recursive {
                list_jsonl_files_inner(&path, true, depth + 1, visited, out);
            }
        } else if file_type.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl")
        {
            out.push(path);
        }
    }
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

/// Resolve a session path for destructive operations: an exact id wins,
/// otherwise prefixes are accepted only when they match a single session.
pub fn resolve_session_path_unique(
    query: &str,
    agent_dir: &Path,
    custom_session_dir: Option<&Path>,
    cwd: &Path,
) -> Result<Option<PathBuf>, String> {
    if query.trim().is_empty() {
        return Ok(None);
    }
    let direct = normalize_path(Path::new(query), cwd);
    if direct.is_file() {
        if direct.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
            && parse_session_header(&direct).is_some()
        {
            return Ok(Some(direct));
        }
        return Ok(None);
    }
    let mut roots = Vec::new();
    if let Some(custom) = custom_session_dir {
        roots.push(normalize_path(custom, cwd));
    } else {
        roots.push(agent_dir.join("sessions"));
    }
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    for root in roots {
        for path in list_jsonl_files(&root, true) {
            let Some(header) = parse_session_header(&path) else {
                continue;
            };
            if header.id == query {
                exact.push(path);
            } else if header.id.starts_with(query) {
                prefix.push(path);
            }
        }
    }
    if exact.len() == 1 {
        return Ok(Some(exact.remove(0)));
    }
    if exact.len() > 1 {
        return Err(format!(
            "Ambiguous session id '{query}': matches {} session files",
            exact.len()
        ));
    }
    if prefix.len() == 1 {
        return Ok(Some(prefix.remove(0)));
    }
    if prefix.len() > 1 {
        return Err(format!(
            "Ambiguous session id prefix '{query}': matches {} sessions",
            prefix.len()
        ));
    }
    Ok(None)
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
