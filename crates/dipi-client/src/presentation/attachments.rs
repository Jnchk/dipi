//! Attachment loading rules shared by frontends.

use base64::Engine;
use std::io::Read;
use std::path::Path;

pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 512 * 1024;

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

pub fn load_attachment(path: &Path) -> Result<LoadedAttachment, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment")
        .to_string();
    if let Some(mime_type) = image_mime_for_path(path) {
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(format!("Image too large (max 10 MB): {name}"));
        }
        let bytes =
            std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return Ok(LoadedAttachment::Image(PendingImage {
            name,
            mime_type: mime_type.to_string(),
            data,
            size: meta.len(),
        }));
    }
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    let mut limited = (&mut file).take((MAX_TEXT_BYTES + 1) as u64);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let truncated = bytes.len() > MAX_TEXT_BYTES;
    if truncated {
        bytes.truncate(MAX_TEXT_BYTES);
    }
    if bytes.contains(&0) {
        return Err(format!("Binary file is not supported: {name}"));
    }
    let content = String::from_utf8_lossy(&bytes).to_string();
    Ok(LoadedAttachment::Text(PendingTextFile {
        name,
        content,
        size: meta.len(),
        truncated,
    }))
}
