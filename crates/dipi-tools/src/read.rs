use crate::truncate::{DEFAULT_MAX_BYTES, format_size, truncate_head};
use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use base64::Engine;
use dipi_ai::{CancelToken, ContentBlock};
use serde_json::{Value, json};
use std::path::PathBuf;

fn resolve_path(path: &str, cwd: &std::path::Path) -> PathBuf {
    if path == "~"
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home);
    }
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    let p = PathBuf::from(path);
    if p.is_absolute() { p } else { cwd.join(p) }
}

pub fn detect_image_mime(path: &std::path::Path, bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("image/png".into());
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg".into());
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif".into());
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp".into());
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp".into());
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
    {
        Some(ext) if ext == "png" => Some("image/png".into()),
        Some(ext) if ext == "jpg" || ext == "jpeg" => Some("image/jpeg".into()),
        Some(ext) if ext == "gif" => Some("image/gif".into()),
        Some(ext) if ext == "webp" => Some("image/webp".into()),
        Some(ext) if ext == "bmp" => Some("image/bmp".into()),
        _ => None,
    }
}

pub struct ReadTool;

#[async_trait]
impl crate::Tool for ReadTool {
    fn name(&self) -> &str {
        "read"
    }
    fn label(&self) -> &str {
        "read"
    }
    fn description(&self) -> &str {
        "Read the contents of a file. Supports text files and images (jpg, png, gif, webp, bmp). Images are sent as attachments. For text files, output is truncated to 2000 lines or 50KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete."
    }
    fn prompt_snippet(&self) -> &str {
        "Read file contents"
    }
    fn guidelines(&self) -> Vec<String> {
        vec!["Use read to examine files instead of cat or sed.".into()]
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the file to read (relative or absolute)"},
                "offset": {"type": "number", "description": "Line number to start reading from (1-indexed)"},
                "limit": {"type": "number", "description": "Maximum number of lines to read"}
            },
            "required": ["path"]
        })
    }
    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancelToken,
        _on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Validation failed: path is required".to_string())?;
        let cwd = if ctx.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| ".".into())
        } else {
            ctx.cwd.clone()
        };
        let abs = resolve_path(path_str, &cwd);
        let meta = std::fs::metadata(&abs).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "ENOENT: no such file or directory, access '{}'",
                    abs.display()
                )
            } else {
                format!("Could not check {}: {e}", abs.display())
            }
        })?;
        if meta.is_dir() {
            return Err(format!(
                "EISDIR: illegal operation on a directory, read '{}'",
                abs.display()
            ));
        }
        let bytes = std::fs::read(&abs).map_err(|e| format!("{e}"))?;
        if let Some(mime) = detect_image_mime(&abs, &bytes) {
            let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let mut content = Vec::new();
            let mut details = None;
            if ctx.model_supports_images {
                content.push(ContentBlock::text(format!(
                    "Read image file {path_str} [{mime}]"
                )));
                content.push(ContentBlock::Image {
                    data,
                    mime_type: mime,
                });
            } else {
                content.push(ContentBlock::text(format!(
                    "Read image file {path_str} [{mime}]\nThe current model does not support image input."
                )));
                details =
                    Some(json!({"imageUnsupportedByModel": ctx.model.clone().unwrap_or_default()}));
            }
            return Ok(ToolResult {
                content,
                details,
                structured_content: None,
                is_error: false,
                terminate: false,
            });
        }
        let raw = String::from_utf8_lossy(&bytes).into_owned();
        let all_lines: Vec<&str> = raw.split('\n').collect();
        let total_file_lines = all_lines.len();
        let offset = args.get("offset").and_then(|v| v.as_f64());
        let limit = args.get("limit").and_then(|v| v.as_f64());
        let start_line = match offset {
            Some(o) if o > 0.0 => (o.floor() as usize).saturating_sub(1),
            _ => 0,
        };
        if start_line >= total_file_lines {
            return Err(format!(
                "Offset {} is beyond end of file ({total_file_lines} lines total)",
                offset.unwrap_or(0.0) as i64
            ));
        }
        let end_line = match limit {
            Some(l) if l >= 0.0 => (start_line + (l.floor() as usize)).min(total_file_lines),
            _ => total_file_lines,
        };
        let selected = if start_line >= end_line {
            String::new()
        } else {
            all_lines[start_line..end_line].join("\n")
        };
        let truncation = truncate_head(&selected, None, None);
        let start_display = start_line + 1;
        let mut details = None;
        let output_text = if truncation.first_line_exceeds_limit {
            let first_line_bytes = all_lines[start_line].len();
            details = Some(json!({"truncation": truncation}));
            format!(
                "[Line {} is {}, exceeds {} limit. Use bash: sed -n '{}p' {} | head -c {}]",
                start_display,
                format_size(first_line_bytes),
                format_size(DEFAULT_MAX_BYTES),
                start_display,
                path_str,
                DEFAULT_MAX_BYTES
            )
        } else if truncation.truncated {
            let end_display = start_display + truncation.output_lines.saturating_sub(1);
            let next_offset = end_display + 1;
            let mut text = truncation.content.clone();
            if truncation.truncated_by.as_deref() == Some("lines") {
                text.push_str(&format!(
                    "\n\n[Showing lines {start_display}-{end_display} of {total_file_lines}. Use offset={next_offset} to continue.]"
                ));
            } else {
                text.push_str(&format!(
                    "\n\n[Showing lines {start_display}-{end_display} of {total_file_lines} ({} limit). Use offset={next_offset} to continue.]",
                    format_size(DEFAULT_MAX_BYTES)
                ));
            }
            details = Some(json!({"truncation": truncation}));
            text
        } else {
            let user_limited = limit.map(|l| {
                (start_line + (l.max(0.0).floor() as usize))
                    .min(total_file_lines)
                    .saturating_sub(start_line)
            });
            if let Some(ul) = user_limited
                && start_line + ul < total_file_lines
            {
                let remaining = total_file_lines - (start_line + ul);
                let next_offset = start_line + ul + 1;
                format!(
                    "{}\n\n[{remaining} more lines in file. Use offset={next_offset} to continue.]",
                    truncation.content
                )
            } else {
                truncation.content
            }
        };
        Ok(ToolResult {
            content: vec![ContentBlock::text(output_text)],
            details,
            structured_content: Some(Value::String(String::new())),
            is_error: false,
            terminate: false,
        })
    }
}
