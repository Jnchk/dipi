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
        let file = std::fs::File::open(path)
            .map_err(|e| io_error_message("cannot open image", path, &e))?;
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_IMAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| io_error_message("cannot read image", path, &e))?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(format!("image too large (max 10 MB): {}", path.display()));
        }
        if bytes.is_empty() {
            return Err(format!("image is empty: {}", path.display()));
        }
        let size = bytes.len() as u64;
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return Ok(LoadedAttachment::Image(PendingImage {
            name,
            mime_type: mime_type.to_string(),
            data,
            size,
        }));
    }
    let mut file =
        std::fs::File::open(path).map_err(|e| io_error_message("cannot open file", path, &e))?;
    let mut bytes = Vec::new();
    let mut limited = (&mut file).take((MAX_TEXT_BYTES + 1) as u64);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| io_error_message("cannot read file", path, &e))?;
    if bytes.contains(&0) {
        return Err(format!("binary file not supported: {}", path.display()));
    }
    let truncated = bytes.len() > MAX_TEXT_BYTES;
    if truncated {
        bytes.truncate(MAX_TEXT_BYTES);
    }
    let content = String::from_utf8_lossy(&bytes).to_string();
    Ok(LoadedAttachment::Text(PendingTextFile {
        name,
        content,
        size: meta.len(),
        truncated,
    }))
}

use crate::presentation::session_text::format_file_size;

/// Maximum base64 length for one image (matches MAX_IMAGE_BYTES).
pub fn max_image_base64_len() -> usize {
    base64_encoded_len(MAX_IMAGE_BYTES)
}

/// Approximate decoded size of a base64 string (4 chars -> 3 bytes).
pub fn base64_decoded_len(b64_len: usize) -> u64 {
    let full = (b64_len / 4) * 3;
    let extra = match b64_len % 4 {
        2 => 1,
        3 => 2,
        _ => 0,
    };
    (full + extra) as u64
}

fn image_size_error(name: Option<&str>, b64_len: usize, max_b64: usize) -> String {
    let label = match name {
        Some(name) if !name.is_empty() => format!("Image {name} is too large"),
        _ => "Image attachment is too large".to_string(),
    };
    format!(
        "{label} (base64 {} / raw ~{}; max 10 MB raw, {} base64); compress or remove it before sending",
        format_file_size(b64_len as u64),
        format_file_size(base64_decoded_len(b64_len)),
        format_file_size(max_b64 as u64),
    )
}

/// Validates the `images` JSON value accepted by `prompt`/`steer`/`follow_up`.
/// Non-array values or entries without a non-empty `data` string are skipped
/// here (`parse_images` reports its existing error for malformed entries).
pub fn validate_prompt_images(images: Option<&serde_json::Value>) -> Result<(), String> {
    let Some(images) = images.and_then(|value| value.as_array()) else {
        return Ok(());
    };
    let max_b64 = max_image_base64_len();
    for image in images {
        let Some(data) = image.get("data").and_then(|value| value.as_str()) else {
            continue;
        };
        if data.is_empty() {
            continue;
        }
        if data.len() > max_b64 {
            let name = image.get("name").and_then(|value| value.as_str());
            return Err(image_size_error(name, data.len(), max_b64));
        }
    }
    Ok(())
}

/// Estimated serialized bytes for a prompt request (message + images).
pub fn estimate_prompt_frame_bytes(message: &str, images: Option<&serde_json::Value>) -> usize {
    let mut total = message.len().saturating_add(2048);
    if let Some(images) = images.and_then(|value| value.as_array()) {
        for image in images {
            let data_len = image
                .get("data")
                .and_then(|value| value.as_str())
                .map(str::len)
                .unwrap_or(0);
            let mime_len = image
                .get("mimeType")
                .or_else(|| image.get("mime_type"))
                .and_then(|value| value.as_str())
                .map(str::len)
                .unwrap_or(0);
            let name_len = image
                .get("name")
                .and_then(|value| value.as_str())
                .map(str::len)
                .unwrap_or(0);
            total = total
                .saturating_add(data_len)
                .saturating_add(mime_len)
                .saturating_add(name_len)
                .saturating_add(128);
        }
    }
    total
}

/// Server-side prompt payload validation shared by `prompt`/`steer`/`follow_up`.
pub fn validate_prompt_payload(
    message: &str,
    images: Option<&serde_json::Value>,
) -> Result<(), String> {
    validate_prompt_images(images)?;
    let estimated = estimate_prompt_frame_bytes(message, images);
    if estimated > MAX_PROMPT_FRAME_BYTES {
        return Err(format!(
            "Prompt too large after base64 encoding (~{} > {}); compress or remove attachments",
            format_file_size(estimated as u64),
            format_file_size(MAX_PROMPT_FRAME_BYTES as u64)
        ));
    }
    Ok(())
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

    #[test]
    fn prompt_validation_enforces_limits() {
        use serde_json::json;
        let max_b64 = max_image_base64_len();
        let ok = json!([{"data": "A".repeat(max_b64), "mimeType": "image/png"}]);
        assert!(validate_prompt_payload("hi", Some(&ok)).is_ok());
        let bad = json!([{"data": "A".repeat(max_b64 + 1), "mimeType": "image/png"}]);
        let err = validate_prompt_payload("hi", Some(&bad)).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert!(err.contains("Image attachment is too large"), "{err}");
        let named =
            json!([{"name": "a.png", "data": "A".repeat(max_b64 + 1), "mimeType": "image/png"}]);
        let err = validate_prompt_payload("hi", Some(&named)).unwrap_err();
        assert!(err.contains("Image a.png is too large"), "{err}");
        assert_eq!(base64_decoded_len(4), 3);
        assert_eq!(base64_decoded_len(8), 6);
        assert_eq!(base64_decoded_len(2), 1);
        assert_eq!(base64_decoded_len(3), 2);
        assert!(validate_prompt_payload("hi", None).is_ok());
        assert!(validate_prompt_payload("hi", Some(&json!("x"))).is_ok());
        let big = "x".repeat(MAX_PROMPT_FRAME_BYTES + 1);
        let err = validate_prompt_payload(&big, None).unwrap_err();
        assert!(err.contains("Prompt too large"), "{err}");
    }
}

#[cfg(test)]
mod eleventh_attachment_validation_tests {
    use super::*;

    #[test]
    fn empty_image_and_trailing_nul_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.png");
        std::fs::write(&empty, b"").unwrap();
        let err = match load_attachment(&empty) {
            Ok(_) => panic!("empty image should fail"),
            Err(e) => e,
        };
        assert!(err.contains("image is empty"), "{err}");

        let mut bytes = vec![b'a'; MAX_TEXT_BYTES];
        bytes.push(0);
        let bin = dir.path().join("nul.txt");
        std::fs::write(&bin, bytes).unwrap();
        let err = match load_attachment(&bin) {
            Ok(_) => panic!("trailing NUL should be binary"),
            Err(e) => e,
        };
        assert!(err.contains("binary file not supported"), "{err}");
    }
}
