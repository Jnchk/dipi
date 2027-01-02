use super::*;
use dipi_core::agent::AgentSession;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(crate) const MAX_FILE_ENTRIES: usize = 2000;
pub(crate) const MAX_FILE_READ_BYTES: usize = 512 * 1024;

struct NamedValue<T> {
    name: OsString,
    value: T,
}

impl<T> PartialEq for NamedValue<T> {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}
impl<T> Eq for NamedValue<T> {}
impl<T> Ord for NamedValue<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.name.cmp(&other.name)
    }
}
impl<T> PartialOrd for NamedValue<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(crate) fn is_skipped_dir_name(name: &str) -> bool {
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
    let mut heap: BinaryHeap<NamedValue<(bool, String)>> = BinaryHeap::new();
    let mut truncated = false;
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().to_string();
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let Ok(relative) = path.strip_prefix(&root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let classified = if file_type.is_symlink() {
            let Ok(real) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !real.starts_with(&root) {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.is_file()
            {
                Some((false, relative))
            } else {
                None
            }
        } else if file_type.is_dir() {
            if is_skipped_dir_name(&name) {
                None
            } else {
                Some((true, relative))
            }
        } else if file_type.is_file() {
            Some((false, relative))
        } else {
            None
        };
        if let Some(value) = classified {
            heap.push(NamedValue {
                name: name_os,
                value,
            });
            if heap.len() > MAX_FILE_ENTRIES {
                heap.pop();
                truncated = true;
            }
        }
    }
    let mut items: Vec<_> = heap.into_vec();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for item in items {
        if item.value.0 {
            dirs.push(item.value.1);
        } else {
            files.push(item.value.1);
        }
    }
    Ok(json!({
        "cwd": root.to_string_lossy(),
        "path": current_rel,
        "parent": parent,
        "dirs": dirs,
        "files": files,
        "truncated": truncated,
    }))
}

pub(crate) fn collect_workspace_tree(
    dir: &Path,
    root: &Path,
    dirs: &mut Vec<String>,
    files: &mut Vec<String>,
    truncated: &mut bool,
) {
    let remaining = MAX_FILE_ENTRIES.saturating_sub(dirs.len() + files.len());
    if remaining == 0 {
        *truncated = true;
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut heap: BinaryHeap<NamedValue<(bool, String, PathBuf)>> = BinaryHeap::new();
    let mut dir_truncated = false;
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().to_string();
        let path = entry.path();
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let classified = if file_type.is_symlink() {
            let Ok(real) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !real.starts_with(root) {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.is_file()
            {
                Some((false, relative, path))
            } else {
                None
            }
        } else if file_type.is_dir() {
            if is_skipped_dir_name(&name) {
                None
            } else {
                Some((true, relative, path))
            }
        } else if file_type.is_file() {
            Some((false, relative, path))
        } else {
            None
        };
        if let Some(value) = classified {
            heap.push(NamedValue {
                name: name_os,
                value,
            });
            if heap.len() > remaining {
                heap.pop();
                dir_truncated = true;
            }
        }
    }
    if dir_truncated {
        *truncated = true;
    }
    let mut items: Vec<_> = heap.into_vec();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    for item in items {
        if dirs.len() + files.len() >= MAX_FILE_ENTRIES {
            *truncated = true;
            return;
        }
        let (is_dir, relative, path) = item.value;
        if is_dir {
            dirs.push(relative);
            collect_workspace_tree(&path, root, dirs, files, truncated);
        } else {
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
    if !metadata.is_file() {
        return Err(format!("{requested} is not a regular file"));
    }
    use std::io::Read;
    let mut file =
        std::fs::File::open(&real).map_err(|e| format!("Cannot open {requested}: {e}"))?;
    let mut bytes = Vec::new();
    let mut limited = (&mut file).take((MAX_FILE_READ_BYTES + 1) as u64);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read {requested}: {e}"))?;
    if bytes.contains(&0) {
        return Err(format!("{requested} is a binary file"));
    }
    let truncated = bytes.len() > MAX_FILE_READ_BYTES;
    if truncated {
        bytes.truncate(MAX_FILE_READ_BYTES);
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

pub(crate) fn session_validation_roots(
    session_dir: Option<&Path>,
    agent_dir: &Path,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = session_dir
        && let Ok(root) = std::fs::canonicalize(dir)
    {
        roots.push(root);
    }
    if let Ok(root) = std::fs::canonicalize(agent_dir.join("sessions")) {
        roots.push(root);
    }
    roots
}

pub(crate) async fn validate_session_file(
    session: &AgentSession,
    requested: &str,
) -> Result<PathBuf, String> {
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
    let _ = session.session_file().await;
    let roots = session_validation_roots(
        session.paths.session_dir.as_deref(),
        &session.paths.agent_dir,
    );
    dipi_session::validate_session_file_path(&candidate, &roots)
}

pub(crate) async fn delete_session_file(
    session: &AgentSession,
    requested: &str,
) -> Result<String, String> {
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

pub(crate) async fn rename_session_file(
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
        let mut manager = dipi_session::SessionManager::open(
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
    dipi_session::list_sessions_in_dir(dir)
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

#[cfg(test)]
mod session_root_tests {
    use super::*;

    #[test]
    fn session_validation_roots_exclude_active_session_parent_directory() {
        let root = std::env::temp_dir().join(format!(
            "dipi-client-session-roots-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let agent = root.join("agent");
        let other = root.join("other");
        std::fs::create_dir_all(agent.join("sessions")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let outside_session = other.join("other-session.jsonl");
        std::fs::write(
            &outside_session,
            "{\"type\":\"session\",\"version\":3,\"id\":\"outside\",\"cwd\":\"/tmp\"}\n",
        )
        .unwrap();
        let roots = session_validation_roots(None, &agent);
        assert!(
            roots
                .iter()
                .all(|r| r != &std::fs::canonicalize(&other).unwrap())
        );
        assert!(dipi_session::validate_session_file_path(&outside_session, &roots).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(unix)]
#[cfg(test)]
mod fifo_tests {
    use super::*;

    #[test]
    fn read_workspace_file_rejects_fifo_without_blocking() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-client-fifo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe");
        let cpath = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) };
        assert_eq!(rc, 0);
        let err = read_workspace_file(&dir, "pipe").unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod eleventh_workspace_binary_tests {
    use super::*;

    #[test]
    fn read_workspace_file_rejects_nul_beyond_truncation_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = vec![b'a'; MAX_FILE_READ_BYTES];
        bytes.push(0);
        std::fs::write(dir.path().join("data.txt"), bytes).unwrap();
        let err = read_workspace_file(dir.path(), "data.txt").unwrap_err();
        assert!(err.contains("binary file"), "{err}");
    }
}
