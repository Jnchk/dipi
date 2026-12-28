//! Attachment loading rules shared by frontends.

use base64::Engine;
use std::io::Read;
use std::path::Path;

pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 512 * 1024;
/// Conservative maximum serialized prompt frame size (WebSocket payload limit
/// is 32 MiB; reserve a small margin for JSON framing/request metadata).
pub const MAX_PROMPT_FRAME_BYTES: usize = 32 * 1024 * 1024 - 64 * 1024;

pub fn base64_encoded_len(raw_len: u64) -> usize {
    ((raw_len.saturating_add(2) / 3).saturating_mul(4)) as usize
}

#[derive(Debug, Clone)]
pub struct PendingImage {
    pub name: String,
    pub mime_type: String,
    pub data: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct PendingTextFile {
    pub name: String,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
}

pub enum LoadedAttachment {
    Image(PendingImage),
    Text(PendingTextFile),
}

pub fn image_mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("bmp") => Some("image/bmp"),
        _ => None,
    }
}

/// Parse a single `/attach` target path.
///
/// Quoted paths (`"..."` or `'...'`) may contain spaces; unquoted input takes
/// only the first whitespace-delimited token, ignoring any trailing message
/// text. Does not split into multiple attachments.
pub fn parse_attach_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let first = trimmed.chars().next()?;
    if first == '"' || first == '\'' {
        let rest = &trimmed[first.len_utf8()..];
        let inner = match rest.find(first) {
            Some(idx) => &rest[..idx],
            None => rest,
        };
        let inner = inner.trim();
        if inner.is_empty() {
            return None;
        }
        return Some(inner.to_string());
    }
    let token = trimmed.split_whitespace().next()?;
    Some(token.to_string())
}

fn io_error_message(action: &str, path: &Path, error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => format!("file not found: {}", path.display()),
        std::io::ErrorKind::PermissionDenied => format!("permission denied: {}", path.display()),
        _ => format!("{action}: {}", path.display()),
    }
}

pub fn load_attachment(path: &Path) -> Result<LoadedAttachment, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| io_error_message("cannot access file", path, &e))?;
    if !meta.is_file() {
        if meta.is_dir() {
            return Err(format!("is a directory: {}", path.display()));
        }
        return Err(format!("not a regular file: {}", path.display()));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment")
        .to_string();
    if let Some(mime_type) = image_mime_for_path(path) {
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(format!("image too large (max 10 MB): {}", path.display()));
        }
        let bytes =
            std::fs::read(path).map_err(|e| io_error_message("cannot read image", path, &e))?;
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return Ok(LoadedAttachment::Image(PendingImage {
            name,
            mime_type: mime_type.to_string(),
            data,
            size: meta.len(),
        }));
    }
    let mut file =
        std::fs::File::open(path).map_err(|e| io_error_message("cannot open file", path, &e))?;
    let mut bytes = Vec::new();
    let mut limited = (&mut file).take((MAX_TEXT_BYTES + 1) as u64);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| io_error_message("cannot read file", path, &e))?;
    let truncated = bytes.len() > MAX_TEXT_BYTES;
    if truncated {
        bytes.truncate(MAX_TEXT_BYTES);
    }
    if bytes.contains(&0) {
        return Err(format!("binary file not supported: {}", path.display()));
    }
    let content = String::from_utf8_lossy(&bytes).to_string();
    Ok(LoadedAttachment::Text(PendingTextFile {
        name,
        content,
        size: meta.len(),
        truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_path_parses_single_quoted_and_windows_paths() {
        assert_eq!(parse_attach_path("notes.txt").as_deref(), Some("notes.txt"));
        assert_eq!(
            parse_attach_path("  notes.txt  extra message").as_deref(),
            Some("notes.txt")
        );
        assert_eq!(
            parse_attach_path(r#""/tmp/a file.txt" trailing"#).as_deref(),
            Some("/tmp/a file.txt")
        );
        assert_eq!(
            parse_attach_path("'/tmp/a file.txt'").as_deref(),
            Some("/tmp/a file.txt")
        );
        assert_eq!(
            parse_attach_path(r#""C:\Users\jinchk\probe.js""#).as_deref(),
            Some(r"C:\Users\jinchk\probe.js")
        );
        assert_eq!(
            parse_attach_path(r#""C:\Program Files\pic.png" "C:\extra.png""#).as_deref(),
            Some(r"C:\Program Files\pic.png")
        );
        assert_eq!(parse_attach_path("   "), None);
        assert_eq!(parse_attach_path(r#""""#), None);
    }

    #[test]
    fn attachment_errors_are_short_and_actionable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.txt");
        let err = match load_attachment(&missing) {
            Ok(_) => panic!("missing file should fail"),
            Err(e) => e,
        };
        assert_eq!(err, format!("file not found: {}", missing.display()));

        let err = match load_attachment(dir.path()) {
            Ok(_) => panic!("directory should fail"),
            Err(e) => e,
        };
        assert_eq!(err, format!("is a directory: {}", dir.path().display()));

        let bin = dir.path().join("data.bin");
        std::fs::write(&bin, [0u8, 1, 2, 3]).unwrap();
        let err = match load_attachment(&bin) {
            Ok(_) => panic!("binary file should fail"),
            Err(e) => e,
        };
        assert_eq!(err, format!("binary file not supported: {}", bin.display()));
    }

    #[test]
    fn oversized_image_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("huge.png");
        let file = std::fs::File::create(&img).unwrap();
        file.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        let err = match load_attachment(&img) {
            Ok(_) => panic!("oversized image should fail"),
            Err(e) => e,
        };
        assert!(err.contains("image too large (max 10 MB)"), "{err}");
        assert!(err.contains("huge.png"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_file_reports_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secret.txt");
        std::fs::write(&file, "secret").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let err = match load_attachment(&file) {
            Ok(_) => panic!("unreadable file should fail"),
            Err(e) => e,
        };
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(err, format!("permission denied: {}", file.display()));
    }
}
