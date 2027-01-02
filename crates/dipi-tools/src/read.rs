use crate::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, format_size, truncate_head};
use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use base64::Engine;
use dipi_ai::{CancelToken, ContentBlock};
use serde_json::{Value, json};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;

const MAX_IMAGE_READ_BYTES: u64 = 10 * 1024 * 1024;
const MAX_TEXT_LINE_BYTES: usize = DEFAULT_MAX_BYTES + 1;
const MAX_LINE_LIMIT: usize = 100_000;

fn resolve_path(path: &str, cwd: &std::path::Path) -> PathBuf {
    crate::write::resolve_to_cwd(path, cwd)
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
        if !meta.is_file() {
            return Err(format!("Not a regular file: {}", abs.display()));
        }
        let mut file = std::fs::File::open(&abs).map_err(|e| format!("{e}"))?;
        let mut prefix = Vec::with_capacity(16);
        (&mut file)
            .take(16)
            .read_to_end(&mut prefix)
            .map_err(|e| format!("{e}"))?;
        if let Some(mime) = detect_image_mime(&abs, &prefix) {
            if meta.len() > MAX_IMAGE_READ_BYTES {
                return Err(format!(
                    "Image file too large (max 10 MB): {} ({} bytes)",
                    abs.display(),
                    meta.len()
                ));
            }
            file.seek(SeekFrom::Start(0)).map_err(|e| format!("{e}"))?;
            let mut bytes = Vec::new();
            (&mut file)
                .take(MAX_IMAGE_READ_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("{e}"))?;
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
            });
        }

        let offset = args.get("offset").and_then(|v| v.as_f64());
        let limit_arg = args.get("limit").and_then(|v| v.as_f64());
        let start_line = match offset {
            Some(o) if o > 0.0 => (o.floor() as usize).saturating_sub(1),
            _ => 0,
        };
        let limit = match limit_arg {
            Some(l) if l >= 0.0 => Some((l.floor() as usize).min(MAX_LINE_LIMIT)),
            _ => None,
        };
        let selection_end = limit.map(|l| start_line.saturating_add(l));
        file.seek(SeekFrom::Start(0)).map_err(|e| format!("{e}"))?;
        let mut reader = BufReader::new(file);
        let mut total_file_lines = 0usize;
        let mut line_no = 0usize;
        let mut file_ends_with_newline = false;
        let mut selected: Vec<String> = Vec::new();
        let mut selected_bytes = 0usize;
        let mut first_line_bytes = 0usize;
        let mut storing = true;
        loop {
            if cancel.is_cancelled() {
                return Err("Operation aborted".into());
            }
            let next = dipi_ai::util::read_capped_line(&mut reader, MAX_TEXT_LINE_BYTES)
                .map_err(|e| format!("{e}"))?;
            let Some((bytes, actual_len, had_newline)) = next else {
                break;
            };
            let in_write = line_no >= start_line
                && selection_end.is_none_or(|end| line_no < end)
                && line_no < start_line.saturating_add(limit.unwrap_or(usize::MAX));
            if in_write {
                if line_no == start_line {
                    first_line_bytes = actual_len;
                }
                if storing && !(line_no == start_line && actual_len > DEFAULT_MAX_BYTES) {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    selected_bytes = selected_bytes.saturating_add(text.len().saturating_add(1));
                    selected.push(text);
                    if selected.len() > DEFAULT_MAX_LINES
                        || selected_bytes > DEFAULT_MAX_BYTES.saturating_mul(2)
                    {
                        storing = false;
                    }
                }
            }
            total_file_lines = total_file_lines.saturating_add(1);
            line_no = line_no.saturating_add(1);
            file_ends_with_newline = had_newline;
            if !had_newline {
                break;
            }
        }
        if start_line > 0 && start_line >= total_file_lines {
            return Err(format!(
                "Offset {} is beyond end of file ({total_file_lines} lines total)",
                offset.unwrap_or(0.0) as i64
            ));
        }
        let mut selected_string = selected.join("\n");
        if storing
            && !selected.is_empty()
            && file_ends_with_newline
            && selection_end.is_none_or(|end| end >= total_file_lines)
        {
            selected_string.push('\n');
        }
        let mut truncation = if first_line_bytes > DEFAULT_MAX_BYTES {
            let mut trunc = truncate_head(&"x".repeat(DEFAULT_MAX_BYTES + 1), None, None);
            let selected_range = total_file_lines
                .saturating_sub(start_line)
                .min(limit.unwrap_or(usize::MAX));
            trunc.total_lines = selected_range;
            trunc
        } else {
            let mut trunc = truncate_head(&selected_string, None, None);
            if !storing {
                trunc.truncated = true;
            }
            trunc
        };
        if first_line_bytes <= DEFAULT_MAX_BYTES && !storing && !truncation.truncated {
            truncation.truncated = true;
            truncation.truncated_by = Some("lines".into());
        }
        let start_display = start_line + 1;
        let mut details = None;
        let output_text = if truncation.first_line_exceeds_limit {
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
                start_line
                    .saturating_add(l)
                    .min(total_file_lines)
                    .saturating_sub(start_line)
            });
            if let Some(ul) = user_limited
                && ul > 0
                && start_line.saturating_add(ul) < total_file_lines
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dipi-read-test-{name}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn read_streams_large_files_and_reports_offsets() {
        let dir = temp_dir("big");
        let path = dir.join("big.txt");
        let content = (1..=10_000)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, content).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = ReadTool
            .execute(
                json!({"path": "big.txt", "offset": 9998, "limit": 2}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("line 9998\nline 9999"), "{text}");
        assert!(text.contains("1 more lines in file"), "{text}");
    }

    #[tokio::test]
    async fn read_empty_file_returns_empty_content_and_rejects_later_offsets() {
        let dir = temp_dir("empty");
        let path = dir.join("empty.txt");
        std::fs::write(&path, "").unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = ReadTool
            .execute(json!({"path": "empty.txt"}), &ctx, CancelToken::new(), None)
            .await
            .expect("empty file should read successfully");
        assert_eq!(result.content[0].as_text().unwrap(), "");
        assert!(result.details.is_none());
        let err = ReadTool
            .execute(
                json!({"path": "empty.txt", "offset": 2}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("beyond end of file"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn read_rejects_oversized_image_before_loading_it() {
        let dir = temp_dir("huge");
        let path = dir.join("huge.png");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_IMAGE_READ_BYTES + 1).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let err = ReadTool
            .execute(json!({"path": "huge.png"}), &ctx, CancelToken::new(), None)
            .await
            .unwrap_err();
        assert!(err.contains("Image file too large"), "{err}");
    }
    #[tokio::test]
    async fn read_handles_trailing_newline_offsets_limits_and_line_counts() {
        let dir = temp_dir("trailing");
        let path = dir.join("lines.txt");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let full = ReadTool
            .execute(json!({"path": "lines.txt"}), &ctx, CancelToken::new(), None)
            .await
            .unwrap();
        assert_eq!(full.content[0].as_text().unwrap(), "one\ntwo\n");
        let limited = ReadTool
            .execute(
                json!({"path": "lines.txt", "offset": 1, "limit": 2}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let limited_text = limited.content[0].as_text().unwrap();
        assert!(!limited_text.contains("more lines"), "{limited_text}");
        assert_eq!(limited_text, "one\ntwo\n");
        let err = ReadTool
            .execute(
                json!({"path": "lines.txt", "offset": 3}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("beyond end of file (2 lines total)"), "{err}");

        let many = dir.join("many.txt");
        std::fs::write(&many, "x\n".repeat(2000)).unwrap();
        let result = ReadTool
            .execute(json!({"path": "many.txt"}), &ctx, CancelToken::new(), None)
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(!text.contains("Showing lines"), "{text}");
        assert!(!text.contains("more lines"), "{text}");

        let huge_limit = ReadTool
            .execute(
                json!({"path": "lines.txt", "offset": 2, "limit": 1e30}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(huge_limit.content[0].as_text().unwrap(), "two\n");
        let zero_limit = ReadTool
            .execute(
                json!({"path": "lines.txt", "offset": 2, "limit": 0}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(zero_limit.content[0].as_text().unwrap(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_rejects_fifo_and_device_paths_without_blocking() {
        let dir = temp_dir("nonregular");
        let fifo = dir.join("pipe");
        let cpath = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let err = ReadTool
            .execute(json!({"path": "pipe"}), &ctx, CancelToken::new(), None)
            .await
            .unwrap_err();
        assert!(err.contains("Not a regular file"), "{err}");
        if std::path::Path::new("/dev/zero").exists() {
            let err = ReadTool
                .execute(json!({"path": "/dev/zero"}), &ctx, CancelToken::new(), None)
                .await
                .unwrap_err();
            assert!(err.contains("Not a regular file"), "{err}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_checks_cancellation_while_scanning_lines() {
        let dir = temp_dir("cancel-read");
        let path = dir.join("long.txt");
        std::fs::write(&path, "x\n".repeat(800_000)).unwrap();
        let cancel = CancelToken::new();
        let cancel_task = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            cancel_task.cancel();
        });
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = ReadTool
            .execute(
                json!({"path": "long.txt", "offset": 1, "limit": 1}),
                &ctx,
                cancel,
                None,
            )
            .await;
        let _ = std::fs::remove_dir_all(&dir);
        let err = match result {
            Ok(_) => panic!("read scan should have been cancelled"),
            Err(e) => e,
        };
        assert!(err.contains("Operation aborted"), "{err}");
    }
}
