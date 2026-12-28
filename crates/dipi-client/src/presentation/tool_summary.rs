//! Pure tool-call summary, status, and path helpers shared by frontends.

use crate::presentation::session_text::{normalize_modified_path, truncate_chars};
use serde_json::Value;

pub fn is_command_or_mcp_name(name: &str) -> bool {
    name == "bash"
        || name == "powershell"
        || name.starts_with("mcp__")
        || matches!(
            name,
            "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource"
        )
}

pub fn is_file_edit_tool(name: &str) -> bool {
    name == "write" || name == "edit"
}

/// File-edit tools (`write`/`edit`) and `read` use per-call fold rows.
pub fn is_file_tool(name: &str) -> bool {
    name == "write" || name == "edit" || name == "read"
}

pub fn file_edit_label(name: &str) -> &'static str {
    if name == "read" {
        "Read file"
    } else if name == "edit" {
        "Edit file"
    } else {
        "Write file"
    }
}

pub fn file_edit_active_status(name: &str) -> &'static str {
    if name == "read" {
        "reading"
    } else if name == "edit" {
        "editing"
    } else {
        "writing"
    }
}

pub fn tool_call_path(args: &Value) -> Option<String> {
    let parsed;
    let obj = match args {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            parsed = serde_json::from_str::<Value>(trimmed).ok()?;
            &parsed
        }
        Value::Object(_) => args,
        _ => return None,
    };
    let path = obj
        .get("path")
        .or_else(|| obj.get("file_path"))
        .or_else(|| obj.get("filePath"))
        .and_then(Value::as_str)?;
    normalize_modified_path(path)
}

pub fn file_edit_summary(name: &str, args: &Value, status_text: &str) -> String {
    let label = file_edit_label(name);
    match tool_call_path(args) {
        Some(path) => format!("{label} {path} [{status_text}]"),
        None => format!("{label} [{status_text}]"),
    }
}

/// Format a measured millisecond duration for display. Tool timing is recorded
/// with `as_millis()` truncation, so `0ms` means the operation took under 1ms;
/// render it explicitly as `<1ms` instead of a misleading `0ms`.
pub fn format_duration_ms(duration_ms: u64) -> String {
    if duration_ms == 0 {
        "<1ms".to_string()
    } else {
        format!("{duration_ms}ms")
    }
}

pub fn file_edit_status_text(name: &str, status: &str, duration_ms: Option<u64>) -> String {
    match status {
        "generating" | "running" | "writing" => file_edit_active_status(name).to_string(),
        "done" => duration_ms
            .map(|d| format!("done ({})", format_duration_ms(d)))
            .unwrap_or_else(|| "done".to_string()),
        other => other.to_string(),
    }
}

pub fn tool_category_icon(name: &str) -> &'static str {
    if name == "bash" || name == "powershell" {
        "⌘"
    } else if name.starts_with("mcp__")
        || matches!(
            name,
            "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource"
        )
    {
        "◎"
    } else if name == "write" || name == "edit" || name == "read" {
        "✎"
    } else {
        "⚙"
    }
}

pub fn tool_error_is_cancelled(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("aborted") || lower.contains("cancelled") || lower.contains("canceled")
}

pub fn tool_result_status(is_error: bool, content: &str) -> &'static str {
    if !is_error {
        "done"
    } else if tool_error_is_cancelled(content) {
        "cancelled"
    } else {
        "error"
    }
}

pub fn normalized_tool_status<'a>(status: &'a str, output: &str) -> &'a str {
    if status == "error" && tool_error_is_cancelled(output) {
        "cancelled"
    } else if matches!(status, "running" | "done" | "error" | "cancelled") {
        status
    } else {
        "running"
    }
}

pub fn compact_args(args: &Value, max_chars: usize) -> String {
    let raw = args.to_string().replace('\n', " ");
    truncate_chars(&raw, max_chars)
}

pub fn tool_fold_key(id: &str, name: &str) -> usize {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if id.is_empty() {
        "synthetic".hash(&mut hasher);
        name.hash(&mut hasher);
    } else {
        id.hash(&mut hasher);
    }
    let key = hasher.finish() as usize;
    if key == 0 { 1 } else { key }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_ms_duration_is_rendered_as_less_than_one_ms() {
        assert_eq!(format_duration_ms(0), "<1ms");
        assert_eq!(format_duration_ms(1), "1ms");
        assert_eq!(format_duration_ms(82), "82ms");
        assert_eq!(
            file_edit_status_text("write", "done", Some(0)),
            "done (<1ms)"
        );
        assert_eq!(
            file_edit_status_text("edit", "done", Some(12)),
            "done (12ms)"
        );
        assert_eq!(file_edit_status_text("read", "done", None), "done");
        assert_eq!(file_edit_status_text("read", "running", None), "reading");
    }
}
