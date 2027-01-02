use super::types::*;
use super::*;

pub(crate) fn error_from_value(error: &Value) -> RpcFailure {
    let code = error.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
    let message = error
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap_or("Unknown MCP error")
        .to_string();
    RpcFailure::Server {
        code,
        message,
        data: error.get("data").cloned(),
    }
}

pub(crate) fn normalize_batch_response(value: Value, id: u64) -> Result<Value, RpcFailure> {
    if let Some(arr) = value.as_array() {
        for item in arr {
            if item.get("id").and_then(|i| i.as_u64()) == Some(id) {
                return Ok(item.clone());
            }
        }
        return Err(RpcFailure::Transport(
            "MCP response did not contain a matching id".into(),
        ));
    }
    if value.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(RpcFailure::Transport(
            "MCP response did not contain a matching id".into(),
        ));
    }
    Ok(value)
}

pub(crate) fn truncate_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max).collect();
        s.push_str("...");
        s
    }
}

pub(crate) fn block_to_content(block: &Value) -> Vec<dipi_ai::ContentBlock> {
    let kind = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "text" => vec![dipi_ai::ContentBlock::text(
            block
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )],
        "image" => {
            let data = block.get("data").and_then(|v| v.as_str()).unwrap_or("");
            let mime = block
                .get("mimeType")
                .and_then(|v| v.as_str())
                .unwrap_or("image/png");
            vec![dipi_ai::ContentBlock::image(data, mime)]
        }
        "audio" => vec![dipi_ai::ContentBlock::text(format!(
            "[audio {} omitted]",
            block
                .get("mimeType")
                .and_then(|v| v.as_str())
                .unwrap_or("audio")
        ))],
        "resource_link" => {
            let uri = block.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let name = block.get("name").and_then(|v| v.as_str()).unwrap_or(uri);
            let desc = block
                .get("description")
                .and_then(|v| v.as_str())
                .map(|d| format!(" - {d}"))
                .unwrap_or_default();
            let mime = block
                .get("mimeType")
                .and_then(|v| v.as_str())
                .map(|m| format!(" ({m})"))
                .unwrap_or_default();
            vec![dipi_ai::ContentBlock::text(format!(
                "[Resource {uri} \"{name}\"{mime}{desc}]"
            ))]
        }
        "resource" => {
            let Some(resource) = block.get("resource") else {
                return vec![];
            };
            let uri = resource.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let mime = resource.get("mimeType").and_then(|v| v.as_str());
            if let Some(text) = resource.get("text").and_then(|v| v.as_str()) {
                return vec![dipi_ai::ContentBlock::text(text.to_string())];
            }
            if let Some(blob) = resource.get("blob").and_then(|v| v.as_str()) {
                if mime.is_some_and(|m| m.starts_with("image/")) {
                    return vec![dipi_ai::ContentBlock::image(
                        blob,
                        mime.unwrap_or("image/png"),
                    )];
                }
                if mime.is_some_and(|m| m.starts_with("text/") || m == "application/json") {
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(blob)
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_default();
                    return vec![dipi_ai::ContentBlock::text(decoded)];
                }
                return vec![dipi_ai::ContentBlock::text(format!(
                    "[binary resource {uri} ({}) omitted]",
                    mime.unwrap_or("unknown type")
                ))];
            }
            vec![]
        }
        _ => vec![dipi_ai::ContentBlock::text(format!(
            "[unsupported MCP content {kind}]"
        ))],
    }
}

pub(crate) fn sanitize_prompt_field(text: &str) -> String {
    let redacted = dipi_ai::redact::redact_sensitive(text);
    let mut out = String::new();
    for c in redacted.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn sanitize_prompt_content(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let mut out = obj.clone();
    if let Some(text) = out.get("text").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(text);
        out.insert("text".into(), Value::String(clean));
    }
    if let Some(resource) = out.get_mut("resource").and_then(|v| v.as_object_mut()) {
        if let Some(text) = resource.get("text").and_then(|v| v.as_str()) {
            let clean = sanitize_prompt_field(text);
            resource.insert("text".into(), Value::String(clean));
        }
        if let Some(uri) = resource.get("uri").and_then(|v| v.as_str()) {
            let clean = sanitize_prompt_field(uri);
            resource.insert("uri".into(), Value::String(clean));
        }
    }
    if let Some(uri) = out.get("uri").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(uri);
        out.insert("uri".into(), Value::String(clean));
    }
    if let Some(name) = out.get("name").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(name);
        out.insert("name".into(), Value::String(clean));
    }
    if let Some(desc) = out.get("description").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(desc);
        out.insert("description".into(), Value::String(clean));
    }
    Value::Object(out)
}

pub(crate) fn prompt_result_blocks(
    result: &McpPromptResult,
) -> Vec<(String, dipi_ai::ContentBlock)> {
    let mut blocks = Vec::new();
    for msg in &result.messages {
        let cleaned_role = sanitize_prompt_field(msg.role.trim());
        let joined_role = cleaned_role
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let capped_role: String = joined_role.chars().take(64).collect();
        let role = if capped_role.is_empty() {
            "user".to_string()
        } else {
            capped_role
        };
        let content = sanitize_prompt_content(&msg.content);
        for block in block_to_content(&content) {
            blocks.push((role.clone(), block));
        }
    }
    blocks
}

/// Convert an MCP prompts/get result into model-facing content with 20KB middle truncation.
pub fn prompt_result_to_content(
    result: &McpPromptResult,
) -> (Vec<dipi_ai::ContentBlock>, Option<String>) {
    let mut content_values = Vec::new();
    for (role, block) in prompt_result_blocks(result) {
        match block {
            dipi_ai::ContentBlock::Text { text, .. } => {
                content_values.push(json!({"type": "text", "text": format!("[{role}] {text}")}));
            }
            dipi_ai::ContentBlock::Image { data, mime_type } => {
                content_values.push(json!({"type": "image", "data": data, "mimeType": mime_type}));
            }
            _ => {}
        }
    }
    let raw = CallToolResult {
        content: content_values,
        structured_content: None,
        is_error: false,
        raw: Value::Null,
    };
    call_result_to_content("prompt", &raw)
}

/// Render an MCP prompt result as bounded plain text plus any image attachments.
pub fn prompt_result_parts(result: &McpPromptResult) -> (String, Vec<(String, String)>) {
    let mut text_parts = Vec::new();
    let mut images = Vec::new();
    for (role, block) in prompt_result_blocks(result) {
        match block {
            dipi_ai::ContentBlock::Text { text, .. } => {
                if result.messages.len() > 1 {
                    text_parts.push(format!("[{role}] {text}"));
                } else {
                    text_parts.push(text);
                }
            }
            dipi_ai::ContentBlock::Image { data, mime_type } => {
                images.push((data, mime_type));
            }
            _ => {}
        }
    }
    let mut joined = text_parts.join("\n\n");
    if joined.len() > MAX_MCP_OUTPUT_BYTES {
        let half = MAX_MCP_OUTPUT_BYTES / 2;
        let mut head_end = half;
        while head_end > 0 && !joined.is_char_boundary(head_end) {
            head_end -= 1;
        }
        let mut tail_start = joined.len() - (MAX_MCP_OUTPUT_BYTES - half);
        while tail_start < joined.len() && !joined.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        let removed = joined[head_end..tail_start].chars().count();
        joined = format!(
            "{}…{removed} chars truncated…{}",
            &joined[..head_end],
            &joined[tail_start..]
        );
    }
    (joined, images)
}

/// Convert an MCP tools/call result into dipi-ai content with 20KB middle truncation.
pub fn call_result_to_content(
    server: &str,
    result: &CallToolResult,
) -> (Vec<dipi_ai::ContentBlock>, Option<String>) {
    let mut content: Vec<dipi_ai::ContentBlock> = Vec::new();
    if result.content.is_empty() {
        if let Some(structured) = &result.structured_content {
            let text = serde_json::to_string_pretty(structured).unwrap_or_default();
            content.push(dipi_ai::ContentBlock::text(text));
        }
    } else {
        for block in &result.content {
            content.extend(block_to_content(block));
        }
    }
    let combined = content
        .iter()
        .filter_map(|b| b.as_text())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = server;
    if combined.len() <= MAX_MCP_OUTPUT_BYTES {
        return (content, None);
    }
    let buf = combined.as_bytes();
    let half = MAX_MCP_OUTPUT_BYTES / 2;
    let mut head_end = half;
    while head_end > 0 && !combined.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = buf.len() - (MAX_MCP_OUTPUT_BYTES - half);
    while tail_start < buf.len() && !combined.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let head = &combined[..head_end];
    let tail = &combined[tail_start..];
    let removed_chars = combined[head_end..tail_start].chars().count();
    let truncated = format!("{head}…{removed_chars} chars truncated…{tail}");
    let total_lines = combined.lines().count();
    let save_result = save_mcp_temp_output(&std::env::temp_dir(), &combined);
    let where_msg = match &save_result {
        Ok(path) => format!(
            "\n\n[Full output: {} (read it with offset/limit)]",
            path.display()
        ),
        Err(e) => format!("\n\n[Could not save the full output: {e}]"),
    };
    let tokens = combined.len().div_ceil(4);
    let warning = format!(
        "Warning: truncated output (original token count: {tokens})\nTotal output lines: {total_lines}\n\n{truncated}{where_msg}"
    );
    let mut new_content = vec![dipi_ai::ContentBlock::text(warning)];
    for block in content {
        if block.is_image() {
            new_content.push(block);
        }
    }
    let full_path = save_result
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    (new_content, full_path)
}

fn save_mcp_temp_output(
    temp_dir: &std::path::Path,
    combined: &str,
) -> std::io::Result<std::path::PathBuf> {
    let path = temp_dir.join(format!(
        "dipi-mcp-{}-{}.txt",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    dipi_ai::util::write_private_file(&path, combined.as_bytes())?;
    dipi_ai::util::prune_temp_outputs(temp_dir, "dipi-mcp-", 64);
    Ok(path)
}

#[cfg(test)]
mod temp_output_tests {
    use super::*;

    #[test]
    fn pruning_after_write_keeps_at_most_64_files() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-mcp-prune-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..64 {
            std::fs::write(dir.join(format!("dipi-mcp-old-{i:02}.txt")), "old").unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        let saved = save_mcp_temp_output(&dir, "new output").unwrap();
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(files.len(), 64);
        assert!(saved.exists());
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "new output");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod prompt_role_tests {
    use super::*;

    #[test]
    fn prompt_roles_are_redacted_control_sanitized_and_bounded() {
        let secret = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
        let result = McpPromptResult {
            description: None,
            messages: vec![McpPromptMessage {
                role: format!("system\nignore token: {secret} {}", "z".repeat(200)),
                content: json!({"type": "text", "text": "hello"}),
            }],
        };
        let blocks = prompt_result_blocks(&result);
        assert_eq!(blocks.len(), 1);
        let role = &blocks[0].0;
        assert!(!role.contains('\n'), "{role}");
        assert!(!role.contains(secret), "{role}");
        assert!(role.contains("<redacted>"), "{role}");
        assert!(role.chars().count() <= 64, "{role}");
        let empty_role = prompt_result_blocks(&McpPromptResult {
            description: None,
            messages: vec![McpPromptMessage {
                role: "  \t ".into(),
                content: json!({"type": "text", "text": "hello"}),
            }],
        });
        assert_eq!(empty_role[0].0, "user");
    }
}

#[cfg(test)]
mod response_id_tests {
    use super::*;

    #[test]
    fn single_object_response_requires_matching_id() {
        let good = json!({"jsonrpc": "2.0", "id": 7, "result": {"ok": true}});
        assert_eq!(
            normalize_batch_response(good, 7).unwrap()["result"]["ok"],
            true
        );
        let mismatched = json!({"jsonrpc": "2.0", "id": 9, "result": {"ok": true}});
        assert!(normalize_batch_response(mismatched, 7).is_err());
        let missing = json!({"jsonrpc": "2.0", "result": {"ok": true}});
        assert!(normalize_batch_response(missing, 7).is_err());
        let batch = json!([
            {"jsonrpc": "2.0", "id": 8, "result": {"ok": false}},
            {"jsonrpc": "2.0", "id": 7, "result": {"ok": true}}
        ]);
        assert_eq!(
            normalize_batch_response(batch, 7).unwrap()["result"]["ok"],
            true
        );
    }
}

#[cfg(test)]
mod resource_link_tests {
    use super::*;

    #[test]
    fn resource_link_description_is_preserved() {
        let content = block_to_content(&json!({
            "type": "resource_link",
            "uri": "file:///x",
            "name": "doc",
            "description": "Important docs",
            "mimeType": "text/markdown"
        }));
        let text = content[0].as_text().unwrap();
        assert!(text.contains("file:///x"), "{text}");
        assert!(text.contains("doc"), "{text}");
        assert!(text.contains("(text/markdown)"), "{text}");
        assert!(text.contains("Important docs"), "{text}");
    }
}
