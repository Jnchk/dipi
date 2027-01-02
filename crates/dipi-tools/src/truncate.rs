use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const DEFAULT_MAX_LINES: usize = 2000;
pub const DEFAULT_MAX_BYTES: usize = 50 * 1024;
pub const GREP_MAX_LINE_LENGTH: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TruncationResult {
    pub content: String,
    pub truncated: bool,
    pub truncated_by: Option<String>,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub output_lines: usize,
    pub output_bytes: usize,
    pub last_line_partial: bool,
    pub first_line_exceeds_limit: bool,
    pub max_lines: usize,
    pub max_bytes: usize,
}

pub fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn split_lines_for_counting(content: &str) -> Vec<&str> {
    if content.is_empty() {
        return vec![];
    }
    let mut lines: Vec<&str> = content.split('\n').collect();
    if content.ends_with('\n') {
        lines.pop();
    }
    lines
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

pub fn truncate_head(
    content: &str,
    max_lines: Option<usize>,
    max_bytes: Option<usize>,
) -> TruncationResult {
    let max_lines = max_lines.unwrap_or(DEFAULT_MAX_LINES);
    let max_bytes = max_bytes.unwrap_or(DEFAULT_MAX_BYTES);
    let total_bytes = content.len();
    let lines = split_lines_for_counting(content);
    let total_lines = lines.len();
    if total_lines <= max_lines && total_bytes <= max_bytes {
        return TruncationResult {
            content: content.to_string(),
            truncated: false,
            truncated_by: None,
            total_lines,
            total_bytes,
            output_lines: total_lines,
            output_bytes: total_bytes,
            last_line_partial: false,
            first_line_exceeds_limit: false,
            max_lines,
            max_bytes,
        };
    }
    let first_line_bytes = lines.first().map(|l| l.len()).unwrap_or(0);
    if first_line_bytes > max_bytes {
        return TruncationResult {
            content: String::new(),
            truncated: true,
            truncated_by: Some("bytes".into()),
            total_lines,
            total_bytes,
            output_lines: 0,
            output_bytes: 0,
            last_line_partial: false,
            first_line_exceeds_limit: true,
            max_lines,
            max_bytes,
        };
    }
    let mut arr = Vec::new();
    let mut output_bytes_count = 0usize;
    let mut truncated_by = "lines";
    for (i, line) in lines.iter().enumerate() {
        if i >= max_lines {
            break;
        }
        let line_bytes = line.len() + if i > 0 { 1 } else { 0 };
        if output_bytes_count + line_bytes > max_bytes {
            truncated_by = "bytes";
            break;
        }
        arr.push(*line);
        output_bytes_count += line_bytes;
    }
    if arr.len() >= max_lines && output_bytes_count <= max_bytes {
        truncated_by = "lines";
    }
    let output_content = arr.join("\n");
    let final_output_bytes = output_content.len();
    TruncationResult {
        content: output_content,
        truncated: true,
        truncated_by: Some(truncated_by.into()),
        total_lines,
        total_bytes,
        output_lines: arr.len(),
        output_bytes: final_output_bytes,
        last_line_partial: false,
        first_line_exceeds_limit: false,
        max_lines,
        max_bytes,
    }
}

fn truncate_string_to_bytes_from_end(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

pub fn truncate_tail(
    content: &str,
    max_lines: Option<usize>,
    max_bytes: Option<usize>,
) -> TruncationResult {
    let max_lines = max_lines.unwrap_or(DEFAULT_MAX_LINES);
    let max_bytes = max_bytes.unwrap_or(DEFAULT_MAX_BYTES);
    let total_bytes = content.len();
    let lines = split_lines_for_counting(content);
    let total_lines = lines.len();
    if total_lines <= max_lines && total_bytes <= max_bytes {
        return TruncationResult {
            content: content.to_string(),
            truncated: false,
            truncated_by: None,
            total_lines,
            total_bytes,
            output_lines: total_lines,
            output_bytes: total_bytes,
            last_line_partial: false,
            first_line_exceeds_limit: false,
            max_lines,
            max_bytes,
        };
    }
    let mut arr: VecDeque<String> = VecDeque::new();
    let mut output_bytes_count = 0usize;
    let mut truncated_by = "lines";
    let mut last_line_partial = false;
    let mut i = lines.len();
    while i > 0 && arr.len() < max_lines {
        i -= 1;
        let line = lines[i];
        let line_bytes = line.len() + if !arr.is_empty() { 1 } else { 0 };
        if output_bytes_count + line_bytes > max_bytes {
            truncated_by = "bytes";
            let sep = usize::from(!arr.is_empty());
            let remaining = max_bytes.saturating_sub(output_bytes_count + sep);
            if arr.is_empty()
                || (!is_blank(line) && arr.iter().all(|l| is_blank(l)) && remaining > 0)
            {
                let truncated_line = truncate_string_to_bytes_from_end(line, remaining);
                output_bytes_count += truncated_line.len();
                arr.push_front(truncated_line);
                last_line_partial = true;
            }
            break;
        }
        arr.push_front(line.to_string());
        output_bytes_count += line_bytes;
    }
    if arr.len() >= max_lines && output_bytes_count <= max_bytes {
        truncated_by = "lines";
    }
    let output_content = arr
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    let final_output_bytes = output_content.len();
    TruncationResult {
        content: output_content,
        truncated: true,
        truncated_by: Some(truncated_by.into()),
        total_lines,
        total_bytes,
        output_lines: arr.len(),
        output_bytes: final_output_bytes,
        last_line_partial,
        first_line_exceeds_limit: false,
        max_lines,
        max_bytes,
    }
}

/// Read one line from a buffered reader while keeping at most `cap` bytes in
/// memory. Returns `(bytes, actual_line_len, had_newline)` or `None` at EOF.
pub(crate) fn read_line_capped<R: std::io::BufRead>(
    reader: &mut R,
    cap: usize,
) -> std::io::Result<Option<(Vec<u8>, usize, bool)>> {
    let mut bytes = Vec::new();
    let mut actual_len = 0usize;
    let mut had_newline = false;
    let mut any = false;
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

pub fn truncate_line(line: &str, max_chars: Option<usize>) -> (String, bool) {
    let max_chars = max_chars.unwrap_or(GREP_MAX_LINE_LENGTH);
    let count = line.chars().count();
    if count <= max_chars {
        (line.to_string(), false)
    } else {
        let head: String = line.chars().take(max_chars).collect();
        (format!("{head}... [truncated]"), true)
    }
}
