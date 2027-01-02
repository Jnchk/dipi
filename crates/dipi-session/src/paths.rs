use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn normalize_path(path: &Path, base: &Path) -> PathBuf {
    let expanded = dipi_ai::util::expand_tilde(path);
    if expanded.is_absolute() {
        normalize_components(&expanded)
    } else {
        normalize_components(&base.join(expanded))
    }
}

pub fn normalize_session_cwd(cwd: &Path) -> PathBuf {
    let base = if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    };
    normalize_path(cwd, &base)
}

fn normalize_components(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(comp.as_os_str()),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) fn generate_id(mut exists: impl FnMut(&str) -> bool) -> String {
    for _ in 0..100 {
        let id = Uuid::new_v4().to_string().replace('-', "");
        let short = id[..8].to_string();
        if !exists(&short) {
            return short;
        }
    }
    Uuid::new_v4().to_string()
}

pub(crate) fn new_session_uuid() -> String {
    Uuid::now_v7().to_string()
}

pub(crate) fn encode_cwd(cwd: &str) -> String {
    let stripped = cwd.trim_start_matches(['/', '\\']);
    let replaced = stripped.replace(['/', '\\', ':'], "-");
    format!("--{replaced}--")
}

pub fn default_session_dir(agent_dir: &Path, cwd: &Path) -> PathBuf {
    let normalized = normalize_session_cwd(cwd);
    agent_dir
        .join("sessions")
        .join(encode_cwd(&normalized.to_string_lossy()))
}

pub(crate) fn file_timestamp() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H-%M-%S-%3fZ")
        .to_string()
}

/// Validate that a session id contains only safe path/identifier characters.
pub fn assert_valid_session_id(id: &str) -> Result<(), String> {
    let bytes = id.as_bytes();
    if bytes.is_empty() {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".into());
    }
    let is_alnum = |b: u8| b.is_ascii_alphanumeric();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".into());
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_' || *b == b'.')
    {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_clamps_above_absolute_root_and_preserves_relative_parents() {
        assert_eq!(
            normalize_path(Path::new("/../../etc/passwd"), Path::new("/tmp")),
            PathBuf::from("/etc/passwd")
        );
        assert_eq!(
            normalize_path(Path::new("/a/../../b"), Path::new("/tmp")),
            PathBuf::from("/b")
        );
        assert_eq!(
            normalize_path(Path::new("../x"), Path::new("/base/project")),
            PathBuf::from("/base/x")
        );
        assert_eq!(
            normalize_components(Path::new("../../x")),
            PathBuf::from("../../x")
        );
    }
}

#[cfg(test)]
mod relative_cwd_tests {
    use super::*;

    #[test]
    fn relative_session_cwd_resolves_against_process_cwd_once() {
        let current = std::env::current_dir().unwrap();
        let resolved = normalize_session_cwd(Path::new("relative-session-dir"));
        assert_eq!(
            resolved,
            normalize_path(&current.join("relative-session-dir"), &current)
        );
        let encoded = encode_cwd(&resolved.to_string_lossy());
        assert_eq!(encoded.matches("relative-session-dir").count(), 1);
    }
}
