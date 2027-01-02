use super::sse::{SseFlow, consume_sse, parse_data_json, truncate};
use super::{
    EventSink, StreamRequest, apply_headers, has_header_ci, request_headers, send_request,
};
use crate::errors::ProviderError;
use crate::types::{
    AssistantMessage, AssistantStreamEvent, ContentBlock, LlmMessage, MessageContent, StopReason,
};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

fn thinking_budget(req: &StreamRequest) -> u64 {
    if let Some(v) = req.thinking_budgets.get(req.thinking_level.as_str()) {
        return *v;
    }
    match req.thinking_level {
        crate::types::ThinkingLevel::Minimal => 1024,
        crate::types::ThinkingLevel::Low => 2048,
        crate::types::ThinkingLevel::Medium => 8192,
        crate::types::ThinkingLevel::High => 16_384,
        crate::types::ThinkingLevel::Xhigh => 16_384,
        crate::types::ThinkingLevel::Max => 32_000,
        crate::types::ThinkingLevel::Off => 0,
    }
}

fn convert_content(content: &MessageContent) -> Value {
    let blocks = content.blocks();
    let has_images = blocks.iter().any(|b| b.is_image());
    if !has_images {
        return match content {
            MessageContent::Text(s) => json!(s),
            _ => json!(
                blocks
                    .iter()
                    .filter_map(|b| b.as_text())
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        };
    }
    let mut out = Vec::new();
    let mut has_text = false;
    for b in blocks {
        match b {
            ContentBlock::Text { text, .. } => {
                has_text = true;
                out.push(json!({"type": "text", "text": text}));
            }
            ContentBlock::Image { data, mime_type } => {
                out.push(json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": mime_type, "data": data}
                }));
            }
            _ => {}
        }
    }
    if !has_text {
        out.insert(0, json!({"type": "text", "text": "(see attached image)"}));
    }
    Value::Array(out)
}

fn build_messages(req: &StreamRequest) -> (Option<String>, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut out: Vec<(String, Vec<Value>)> = Vec::new();

    let mut push = |role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        if let Some(last) = out.last_mut()
            && last.0 == role
        {
            last.1.extend(blocks);
        } else {
            out.push((role.to_string(), blocks));
        }
    };

    for msg in &req.messages {
        match msg {
            LlmMessage::System { content, .. } => {
                if !content.is_empty() {
                    system_parts.push(content.clone());
                }
            }
            LlmMessage::User { content, .. } => match convert_content(content) {
                Value::String(s) => push("user", vec![json!({"type": "text", "text": s})]),
                Value::Array(blocks) => push("user", blocks),
                _ => {}
            },
            LlmMessage::Assistant(m) => {
                let mut blocks = Vec::new();
                for b in &m.content {
                    match b {
                        ContentBlock::Text { text, .. } => {
                            if !text.is_empty() {
                                blocks.push(json!({"type": "text", "text": text}));
                            }
                        }
                        ContentBlock::Thinking {
                            thinking,
                            thinking_signature,
                            redacted,
                        } => {
                            if redacted == &Some(true) {
                                if let Some(data) = thinking_signature {
                                    blocks.push(json!({
                                        "type": "redacted_thinking",
                                        "data": data
                                    }));
                                }
                            } else if let Some(sig) = thinking_signature {
                                blocks.push(json!({
                                    "type": "thinking",
                                    "thinking": thinking,
                                    "signature": sig
                                }));
                            }
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => {
                            let input = match arguments {
                                Value::String(s) => {
                                    serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                                }
                                other => other.clone(),
                            };
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": id,
                                "name": name,
                                "input": input
                            }));
                        }
                        ContentBlock::Image { .. } => {}
                    }
                }
                push("assistant", blocks);
            }
            LlmMessage::ToolResult(r) => {
                let has_images = r.content.iter().any(|b| b.is_image());
                let content_val = if !has_images {
                    json!(r.content_text())
                } else {
                    let mut blocks = Vec::new();
                    for b in &r.content {
                        match b {
                            ContentBlock::Text { text, .. } => {
                                blocks.push(json!({"type": "text", "text": text}))
                            }
                            ContentBlock::Image { data, mime_type } => blocks.push(json!({
                                "type": "image",
                                "source": {"type": "base64", "media_type": mime_type, "data": data}
                            })),
                            _ => {}
                        }
                    }
                    Value::Array(blocks)
                };
                let mut block = Map::new();
                block.insert("type".into(), json!("tool_result"));
                block.insert("tool_use_id".into(), json!(r.tool_call_id));
                block.insert("content".into(), content_val);
                if r.is_error {
                    block.insert("is_error".into(), json!(true));
                }
                push("user", vec![Value::Object(block)]);
            }
        }
    }

    let messages = out
        .into_iter()
        .map(|(role, blocks)| {
            // Anthropic accepts string content for text-only user messages; arrays are always valid.
            json!({"role": role, "content": Value::Array(blocks)})
        })
        .collect();
    let system = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n\n"))
    };
    (system, messages)
}

fn build_body(req: &StreamRequest) -> Value {
    let (system, messages) = build_messages(req);
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model.id));
    body.insert("messages".into(), Value::Array(messages));
    body.insert("stream".into(), json!(true));
    let thinking = req.model.reasoning
        && req.thinking_level != crate::types::ThinkingLevel::Off
        && req.effective_max_tokens() > 1024;
    let max_tokens = req.effective_max_tokens();
    if thinking {
        let max_budget_for_tokens = max_tokens.saturating_sub(1).max(1024);
        let budget = thinking_budget(req).clamp(1024, max_budget_for_tokens);
        body.insert(
            "thinking".into(),
            json!({"type": "enabled", "budget_tokens": budget}),
        );
    }
    body.insert("max_tokens".into(), json!(max_tokens));
    if let Some(system) = system {
        body.insert("system".into(), json!(system));
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters
                })
            })
            .collect();
        body.insert("tools".into(), Value::Array(tools));
        if let Some(tool_choice) = req.model.compat_str("toolChoice") {
            body.insert("tool_choice".into(), json!({"type": tool_choice}));
        }
    }
    if let Some(base) = &req.model.sampling_params {
        crate::api::apply_sampling_params(&mut body, base);
    }
    if let Some(by_level) = &req.model.sampling_params_by_thinking_level
        && let Some(overrides) = by_level
            .get(req.thinking_level.as_str())
            .and_then(|v| v.as_object())
    {
        crate::api::apply_sampling_params(&mut body, overrides);
    }
    if let Some(sampling) = &req.sampling_params {
        crate::api::apply_sampling_params(&mut body, sampling);
    }
    Value::Object(body)
}

fn map_stop_reason(reason: Option<&str>, has_tools: bool) -> StopReason {
    match reason {
        Some("end_turn" | "stop_sequence" | "pause_turn") => {
            if has_tools {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }
        }
        Some("tool_use") => StopReason::ToolUse,
        Some("max_tokens" | "model_context_window_exceeded") => StopReason::Length,
        Some("refusal") => StopReason::Error,
        None => {
            if has_tools {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }
        }
        _ => {
            if has_tools {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }
        }
    }
}

struct AnthropicState {
    message: AssistantMessage,
    index_map: HashMap<u64, usize>,
    tool_buffers: HashMap<usize, String>,
    finalized_tools: std::collections::HashSet<usize>,
    stop_reason: Option<String>,
}

impl AnthropicState {
    fn new(req: &StreamRequest) -> Self {
        let mut message = AssistantMessage::empty(&req.model);
        message.thinking_level = Some(req.thinking_level);
        Self {
            message,
            index_map: HashMap::new(),
            tool_buffers: HashMap::new(),
            finalized_tools: std::collections::HashSet::new(),
            stop_reason: None,
        }
    }

    fn on_start(&mut self, index: u64, block: &Value, sink: &EventSink) {
        let kind = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let our_idx = self.message.content.len();
        self.index_map.insert(index, our_idx);
        match kind {
            "text" => {
                self.message.content.push(ContentBlock::text(""));
                sink.send(AssistantStreamEvent::TextStart {
                    content_index: our_idx,
                    partial: self.message.clone(),
                });
            }
            "thinking" => {
                self.message.content.push(ContentBlock::Thinking {
                    thinking: String::new(),
                    thinking_signature: None,
                    redacted: None,
                });
                sink.send(AssistantStreamEvent::ThinkingStart {
                    content_index: our_idx,
                    partial: self.message.clone(),
                });
            }
            "redacted_thinking" => {
                let data = block
                    .get("data")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.message.content.push(ContentBlock::Thinking {
                    thinking: String::new(),
                    thinking_signature: Some(data),
                    redacted: Some(true),
                });
                sink.send(AssistantStreamEvent::ThinkingStart {
                    content_index: our_idx,
                    partial: self.message.clone(),
                });
            }
            "tool_use" => {
                let id = block
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("call_0")
                    .to_string();
                let name = block
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.message.content.push(ContentBlock::ToolCall {
                    id,
                    name,
                    arguments: Value::String(String::new()),
                    thought_signature: None,
                    namespace: None,
                });
                self.tool_buffers.insert(our_idx, String::new());
                sink.send(AssistantStreamEvent::ToolcallStart {
                    content_index: our_idx,
                    partial: self.message.clone(),
                });
            }
            _ => {
                // Unknown block: ignore but keep mapping stable.
                self.index_map.remove(&index);
            }
        }
    }

    fn on_delta(&mut self, index: u64, delta: &Value, sink: &EventSink) {
        let Some(&our_idx) = self.index_map.get(&index) else {
            return;
        };
        let kind = delta.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "text_delta" => {
                let text = delta.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(ContentBlock::Text { text: t, .. }) =
                    self.message.content.get_mut(our_idx)
                {
                    t.push_str(text);
                    let content = t.clone();
                    sink.send(AssistantStreamEvent::TextDelta {
                        content_index: our_idx,
                        delta: text.to_string(),
                        partial: self.message.clone(),
                    });
                    let _ = content;
                }
            }
            "thinking_delta" => {
                let text = delta.get("thinking").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(ContentBlock::Thinking { thinking, .. }) =
                    self.message.content.get_mut(our_idx)
                {
                    thinking.push_str(text);
                    sink.send(AssistantStreamEvent::ThinkingDelta {
                        content_index: our_idx,
                        delta: text.to_string(),
                        partial: self.message.clone(),
                    });
                }
            }
            "signature_delta" => {
                let sig = delta
                    .get("signature")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if let Some(ContentBlock::Thinking {
                    thinking_signature, ..
                }) = self.message.content.get_mut(our_idx)
                {
                    match thinking_signature {
                        Some(s) => s.push_str(sig),
                        None => *thinking_signature = Some(sig.to_string()),
                    }
                }
            }
            "input_json_delta" => {
                let partial = delta
                    .get("partial_json")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !partial.is_empty() {
                    let buffer = self.tool_buffers.entry(our_idx).or_default();
                    buffer.push_str(partial);
                    if let Some(ContentBlock::ToolCall { arguments, .. }) =
                        self.message.content.get_mut(our_idx)
                    {
                        *arguments = Value::String(buffer.clone());
                    }
                    sink.send(AssistantStreamEvent::ToolcallDelta {
                        content_index: our_idx,
                        delta: partial.to_string(),
                        partial: self.message.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    fn on_stop(&mut self, index: u64, sink: &EventSink) {
        let Some(&our_idx) = self.index_map.get(&index) else {
            return;
        };
        match self.message.content.get(our_idx).cloned() {
            Some(ContentBlock::Text { text, .. }) => {
                sink.send(AssistantStreamEvent::TextEnd {
                    content_index: our_idx,
                    content: text,
                    partial: self.message.clone(),
                });
            }
            Some(ContentBlock::Thinking { thinking, .. }) => {
                sink.send(AssistantStreamEvent::ThinkingEnd {
                    content_index: our_idx,
                    content: thinking,
                    partial: self.message.clone(),
                });
            }
            Some(ContentBlock::ToolCall { .. }) => {
                if !self.finalized_tools.insert(our_idx) {
                    return;
                }
                if let Some(buffer) = self.tool_buffers.get(&our_idx) {
                    let trimmed = buffer.trim();
                    let parsed = if trimmed.is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str::<Value>(trimmed)
                            .unwrap_or_else(|_| Value::String(buffer.clone()))
                    };
                    if let Some(ContentBlock::ToolCall { arguments, .. }) =
                        self.message.content.get_mut(our_idx)
                    {
                        *arguments = parsed;
                    }
                }
                sink.send(AssistantStreamEvent::ToolcallEnd {
                    content_index: our_idx,
                    partial: self.message.clone(),
                });
            }
            _ => {}
        }
    }

    fn finalize_open(&mut self, sink: &EventSink) {
        let indices: Vec<u64> = self.index_map.keys().copied().collect();
        // Emit missing toolcall_end for tool blocks that never received content_block_stop.
        for idx in indices {
            if let Some(&our_idx) = self.index_map.get(&idx)
                && matches!(
                    self.message.content.get(our_idx),
                    Some(ContentBlock::ToolCall { .. })
                )
                && !self.finalized_tools.contains(&our_idx)
            {
                if !self.finalized_tools.insert(our_idx) {
                    continue;
                }
                if let Some(buffer) = self.tool_buffers.get(&our_idx) {
                    let trimmed = buffer.trim();
                    let parsed = if trimmed.is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str::<Value>(trimmed)
                            .unwrap_or_else(|_| Value::String(buffer.clone()))
                    };
                    if let Some(ContentBlock::ToolCall { arguments, .. }) =
                        self.message.content.get_mut(our_idx)
                    {
                        *arguments = parsed;
                    }
                }
                sink.send(AssistantStreamEvent::ToolcallEnd {
                    content_index: our_idx,
                    partial: self.message.clone(),
                });
            }
        }
    }
}

fn apply_anthropic_usage(
    req: &StreamRequest,
    message: &mut AssistantMessage,
    usage: &Value,
    accumulate_output: bool,
) {
    if let Some(v) = usage.get("input_tokens").and_then(|v| v.as_u64()) {
        message.usage.input = v;
    }
    if let Some(v) = usage
        .get("cache_read_input_tokens")
        .and_then(|v| v.as_u64())
    {
        message.usage.cache_read = v;
    }
    if let Some(v) = usage
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_u64())
    {
        message.usage.cache_write = v;
    }
    if let Some(v) = usage.get("output_tokens").and_then(|v| v.as_u64()) {
        if accumulate_output {
            message.usage.output += v;
        } else {
            message.usage.output = v;
        }
    }
    message.usage.total_tokens = message.usage.input
        + message.usage.output
        + message.usage.cache_read
        + message.usage.cache_write;
    message.usage.recalc_cost(&req.model);
}

fn strip_bearer_prefix(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("bearer") {
        return "";
    }
    match trimmed.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("bearer ") => trimmed[7..].trim(),
        _ => trimmed,
    }
}

pub async fn stream(
    req: StreamRequest,
    sink: EventSink,
) -> Result<AssistantMessage, ProviderError> {
    let api_key = req.api_key.clone().filter(|k| !k.is_empty()).or_else(|| {
        req.headers.iter().find_map(|(k, v)| {
            if k.eq_ignore_ascii_case("x-api-key") {
                let key = v.trim();
                (!key.is_empty()).then(|| key.to_string())
            } else if k.eq_ignore_ascii_case("authorization") {
                let key = strip_bearer_prefix(v);
                (!key.is_empty()).then(|| key.to_string())
            } else {
                None
            }
        })
    });
    let base = req.model.base_url.trim_end_matches('/');
    let url = if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    };
    let body = build_body(&req);
    let client = super::shared_http_client();
    let mut headers = request_headers(&req.model, req.session_id.as_deref(), &req.headers);
    if !has_header_ci(&headers, "anthropic-version") {
        headers.insert("anthropic-version".into(), "2023-06-01".into());
    }
    if !has_header_ci(&headers, "accept") {
        headers.insert("accept".into(), "text/event-stream".into());
    }
    if let Some(key) = api_key {
        if !has_header_ci(&headers, "x-api-key") {
            headers.insert("x-api-key".into(), key.clone());
        }
        if !has_header_ci(&headers, "authorization") {
            headers.insert("authorization".into(), format!("Bearer {key}"));
        }
    }
    let builder = client.post(&url).json(&body);
    let builder = apply_headers(builder, &headers);
    let response = send_request(builder, &req.signal, req.timeout_ms).await?;

    let mut state = AnthropicState::new(&req);
    sink.send(AssistantStreamEvent::Start {
        partial: state.message.clone(),
    });

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.contains("text/event-stream") {
        let text = super::read_response_text(
            response,
            &req.signal,
            req.timeout_ms,
            "Failed reading response",
        )
        .await?;
        let value: Value = serde_json::from_str(&text).map_err(|e| {
            ProviderError::transport(format!(
                "Invalid JSON response: {e}: {}",
                truncate(&text, 300)
            ))
        })?;
        if let Some(err) = value.get("error").filter(|v| !v.is_null()) {
            return Err(super::provider_error_from_value(
                err,
                "Anthropic response error",
            ));
        }
        if let Some(blocks) = value.get("content").and_then(|v| v.as_array()) {
            for (i, b) in blocks.iter().enumerate() {
                state.on_start(i as u64, b, &sink);
                if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                    let text = b.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    state.on_delta(
                        i as u64,
                        &json!({"type": "text_delta", "text": text}),
                        &sink,
                    );
                } else if b.get("type").and_then(|v| v.as_str()) == Some("thinking") {
                    let thinking = b.get("thinking").and_then(|v| v.as_str()).unwrap_or("");
                    state.on_delta(
                        i as u64,
                        &json!({"type": "thinking_delta", "thinking": thinking}),
                        &sink,
                    );
                    if let Some(signature) = b.get("signature").and_then(|v| v.as_str()) {
                        state.on_delta(
                            i as u64,
                            &json!({"type": "signature_delta", "signature": signature}),
                            &sink,
                        );
                    }
                } else if b.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                    let input = b.get("input").cloned().unwrap_or_else(|| json!({}));
                    let text = serde_json::to_string(&input).unwrap_or_default();
                    state.on_delta(
                        i as u64,
                        &json!({"type": "input_json_delta", "partial_json": text}),
                        &sink,
                    );
                }
                state.on_stop(i as u64, &sink);
            }
        }
        if let Some(usage) = value.get("usage") {
            apply_anthropic_usage(&req, &mut state.message, usage, false);
        }
        state.stop_reason = value
            .get("stop_reason")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let has_tools = state
            .message
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolCall { .. }));
        state.message.stop_reason = map_stop_reason(state.stop_reason.as_deref(), has_tools);
        if state.message.stop_reason == StopReason::Error && state.message.error_message.is_none() {
            state.message.error_message = Some("Model refused the request".into());
        }
        state.message.timestamp = crate::types::now_ms();
        sink.send(AssistantStreamEvent::Done {
            reason: state.message.stop_reason,
            message: state.message.clone(),
        });
        return Ok(state.message);
    }

    let signal = req.signal.clone();
    let idle = req.timeout_ms;
    let result = consume_sse(response, &signal, idle, |event| {
        let data = event.data.trim();
        if data.is_empty() {
            return Ok(SseFlow::Continue);
        }
        let value = parse_data_json(data)?;
        let kind = value
            .get("type")
            .and_then(|v| v.as_str())
            .or(event.event.as_deref())
            .unwrap_or("");
        match kind {
            "message_start" => {
                if let Some(message) = value.get("message") {
                    if let Some(id) = message.get("id").and_then(|v| v.as_str()) {
                        state.message.response_id = Some(id.to_string());
                    }
                    if let Some(model) = message.get("model").and_then(|v| v.as_str()) {
                        state.message.response_model = Some(model.to_string());
                    }
                    if let Some(usage) = message.get("usage") {
                        apply_anthropic_usage(&req, &mut state.message, usage, false);
                    }
                }
            }
            "content_block_start" => {
                let index = value.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                if let Some(block) = value.get("content_block") {
                    state.on_start(index, block, &sink);
                }
            }
            "content_block_delta" => {
                let index = value.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                if let Some(delta) = value.get("delta") {
                    state.on_delta(index, delta, &sink);
                }
            }
            "content_block_stop" => {
                let index = value.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                state.on_stop(index, &sink);
            }
            "message_delta" => {
                if let Some(delta) = value.get("delta")
                    && let Some(reason) = delta.get("stop_reason").and_then(|v| v.as_str())
                {
                    state.stop_reason = Some(reason.to_string());
                }
                if let Some(usage) = value.get("usage") {
                    apply_anthropic_usage(&req, &mut state.message, usage, false);
                }
            }
            "message_stop" => return Ok(SseFlow::Stop),
            "error" => {
                let error = value.pointer("/error").unwrap_or(&value);
                return Err(super::provider_error_from_value(
                    error,
                    "Anthropic stream error",
                ));
            }
            "ping" => {}
            _ => {}
        }
        Ok(SseFlow::Continue)
    })
    .await;
    let flow = result?;
    if flow == SseFlow::Continue {
        return Err(ProviderError::transport(
            "unexpected EOF before terminal SSE event",
        ));
    }

    state.finalize_open(&sink);
    let has_tools = state
        .message
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::ToolCall { .. }));
    state.message.stop_reason = map_stop_reason(state.stop_reason.as_deref(), has_tools);
    if state.message.stop_reason == StopReason::Error && state.message.error_message.is_none() {
        state.message.error_message = Some("Model refused the request".into());
    }
    state.message.usage.total_tokens = state.message.usage.input
        + state.message.usage.output
        + state.message.usage.cache_read
        + state.message.usage.cache_write;
    state.message.usage.recalc_cost(&req.model);
    state.message.timestamp = crate::types::now_ms();
    sink.send(AssistantStreamEvent::Done {
        reason: state.message.stop_reason,
        message: state.message.clone(),
    });
    Ok(state.message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AssistantStreamEvent, Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn bearer_prefix_extraction_handles_case_and_trim() {
        assert_eq!(strip_bearer_prefix("Bearer sk-ant-1"), "sk-ant-1");
        assert_eq!(strip_bearer_prefix("bearer   sk-ant-2 "), "sk-ant-2");
        assert_eq!(strip_bearer_prefix("sk-ant-3"), "sk-ant-3");
        assert_eq!(strip_bearer_prefix("Bearer "), "");
    }

    #[tokio::test]
    async fn header_only_bearer_auth_sends_clean_x_api_key() {
        crate::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let captured_server = captured.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            *captured_server.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = concat!(
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "claude-test",
            "name": "Claude Test",
            "api": "anthropic-messages",
            "provider": "anthropic",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.thinking_level = ThinkingLevel::Off;
        req.headers
            .insert("Authorization".into(), "Bearer sk-ant-secret".into());
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.stop_reason, StopReason::Stop);
        let headers = captured.lock().unwrap().to_lowercase();
        assert!(headers.contains("x-api-key: sk-ant-secret"), "{headers}");
        assert!(
            headers.contains("authorization: bearer sk-ant-secret"),
            "{headers}"
        );
        assert!(!headers.contains("x-api-key: bearer"), "{headers}");
    }

    #[tokio::test]
    async fn sse_tool_use_emits_single_toolcall_end() {
        crate::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tool_1\",\"name\":\"read\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "claude-test",
            "name": "Claude Test",
            "api": "anthropic-messages",
            "provider": "anthropic",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(async move { stream(req, EventSink::new(Some(tx))).await });
        let mut ends = 0usize;
        while let Some(event) = rx.recv().await {
            if matches!(event, AssistantStreamEvent::ToolcallEnd { .. }) {
                ends += 1;
            }
        }
        let message = task.await.unwrap().unwrap();
        assert_eq!(ends, 1, "expected exactly one toolcall_end event");
        assert!(matches!(
            &message.content[0],
            ContentBlock::ToolCall { arguments, .. } if arguments["path"] == "a.txt"
        ));
    }

    #[tokio::test]
    async fn permanent_sse_error_stops_stream_without_waiting_for_eof() {
        crate::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
            let _ = socket.write_all(head.as_bytes()).await;
            let event = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"max_tokens too large\"}}\n\n";
            let _ = socket.write_all(event.as_bytes()).await;
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "claude-test",
            "name": "Claude Test",
            "api": "anthropic-messages",
            "provider": "anthropic",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.timeout_ms = Some(30_000);
        let started = std::time::Instant::now();
        let err = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stream(req, EventSink::new(None)),
        )
        .await
        .expect("stream must stop on error event")
        .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert!(
            err.message.contains("max_tokens too large"),
            "{}",
            err.message
        );
        assert!(!err.retryable, "{err:?}");
    }

    #[tokio::test]
    async fn refusal_finish_reason_sets_error_message() {
        crate::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "claude-test",
            "name": "Claude Test",
            "api": "anthropic-messages",
            "provider": "anthropic",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("refused")),
            "{:?}",
            message.error_message
        );
    }
}

#[cfg(test)]
mod non_streaming_thinking_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};

    #[tokio::test]
    async fn non_streaming_fallback_preserves_thinking_and_signature() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = json!({
            "content": [
                {"type": "thinking", "thinking": "step by step", "signature": "sig-123"},
                {"type": "text", "text": "final answer"}
            ],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 10, "output_tokens": 5}
        })
        .to_string();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test",
            "name": "Test",
            "api": "anthropic-messages",
            "provider": "mock",
            "baseUrl": format!("http://{addr}"),
            "reasoning": true
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Medium;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert!(
            matches!(
                message.content.first(),
                Some(ContentBlock::Thinking { thinking, thinking_signature, .. })
                    if thinking == "step by step" && thinking_signature.as_deref() == Some("sig-123")
            ),
            "{:?}",
            message.content
        );
        assert_eq!(message.text(), "final answer");
    }
}

#[cfg(test)]
mod thinking_budget_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};

    fn reasoning_model(max_tokens: u64) -> Model {
        serde_json::from_value(json!({
            "id": "test",
            "name": "Test",
            "api": "anthropic-messages",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1",
            "reasoning": true,
            "maxTokens": max_tokens
        }))
        .unwrap()
    }

    #[test]
    fn defaults_match_documented_budgets_and_clamp_to_model_max_tokens() {
        let mut req = StreamRequest::new(reasoning_model(64_000), vec![]);
        req.thinking_level = ThinkingLevel::Medium;
        let body = build_body(&req);
        assert_eq!(body["thinking"]["budget_tokens"], 8192);
        assert_eq!(body["max_tokens"], 64_000);

        let mut req = StreamRequest::new(reasoning_model(4_096), vec![]);
        req.thinking_level = ThinkingLevel::High;
        let body = build_body(&req);
        assert_eq!(body["thinking"]["budget_tokens"], 4095);
        assert_eq!(body["max_tokens"], 4096);

        let mut req = StreamRequest::new(reasoning_model(4_096), vec![]);
        req.thinking_level = ThinkingLevel::Medium;
        req.thinking_budgets.insert("medium".into(), 12_000);
        let body = build_body(&req);
        assert_eq!(body["thinking"]["budget_tokens"], 4095);
        assert_eq!(body["max_tokens"], 4096);
    }
}

#[cfg(test)]
mod sampling_param_tests {
    use super::*;
    use crate::types::{LlmMessage, Model, ThinkingLevel};

    #[test]
    fn anthropic_applies_level_and_request_sampling_params_safely() {
        let model: Model = serde_json::from_value(json!({
            "id": "claude-test",
            "name": "Claude Test",
            "api": "anthropic-messages",
            "provider": "anthropic",
            "baseUrl": "http://127.0.0.1:1",
            "reasoning": true,
            "maxTokens": 4096,
            "samplingParams": {
                "temperature": 0.5,
                "stream": false,
                "model": "evil",
                "messages": [],
                "system": "evil",
                "max_tokens": 1,
                "tools": [],
                "thinking": {"type": "disabled"}
            },
            "samplingParamsByThinkingLevel": {
                "medium": {"temperature": 0.2}
            }
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![
                LlmMessage::System {
                    content: "real system".into(),
                    timestamp: None,
                },
                LlmMessage::User {
                    content: MessageContent::Text("hi".into()),
                    timestamp: 0,
                },
            ],
        );
        req.thinking_level = ThinkingLevel::Medium;
        req.sampling_params = Some(
            serde_json::from_value(json!({"top_k": 9, "stream": false, "tools": []})).unwrap(),
        );
        let body = build_body(&req);
        assert_eq!(body["model"], "claude-test");
        assert_eq!(body["stream"], true);
        assert_eq!(body["system"], "real system");
        assert_eq!(body["max_tokens"], 4096);
        assert_eq!(body["thinking"]["type"], "enabled");
        assert!(body.get("tools").is_none());
        assert_eq!(body["temperature"], 0.2);
        assert_eq!(body["top_k"], 9);
    }
}

#[cfg(test)]
mod non_streaming_error_payload_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};

    #[tokio::test]
    async fn http_200_json_error_payload_is_a_provider_error() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let body =
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test",
            "name": "Test",
            "api": "anthropic-messages",
            "provider": "mock",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let err = stream(req, EventSink::new(None)).await.unwrap_err();
        assert!(err.retryable, "{err:?}");
        assert!(err.message.contains("Overloaded"), "{err:?}");
    }
}

#[cfg(test)]
mod redacted_thinking_tests {
    use super::*;
    use crate::types::{AssistantMessage, ContentBlock, LlmMessage, MessageContent, Model};

    #[test]
    fn redacted_thinking_blocks_round_trip_in_requests() {
        let model: Model = serde_json::from_value(json!({
            "id": "claude-test", "name": "Claude Test", "api": "anthropic-messages",
            "provider": "mock", "baseUrl": "http://127.0.0.1:1", "reasoning": true
        }))
        .unwrap();
        let assistant = AssistantMessage {
            content: vec![ContentBlock::Thinking {
                thinking: String::new(),
                thinking_signature: Some("opaque-data".into()),
                redacted: Some(true),
            }],
            ..AssistantMessage::empty(&model)
        };
        let req = StreamRequest::new(model, vec![LlmMessage::Assistant(assistant)]);
        let (_, messages) = build_messages(&req);
        assert_eq!(messages[0]["content"][0]["type"], "redacted_thinking");
        assert_eq!(messages[0]["content"][0]["data"], "opaque-data");
    }

    #[tokio::test]
    async fn non_streaming_redacted_thinking_creates_one_block() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = json!({
            "content": [{"type": "redacted_thinking", "data": "opaque"}],
            "stop_reason": "end_turn"
        })
        .to_string();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
        });
        let req = StreamRequest::new(
            serde_json::from_value(json!({
                "id": "m", "name": "m", "api": "anthropic-messages",
                "provider": "mock", "baseUrl": format!("http://{addr}"), "reasoning": true
            }))
            .unwrap(),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.content.len(), 1, "{:?}", message.content);
        assert!(matches!(
            &message.content[0],
            ContentBlock::Thinking { thinking_signature, redacted, .. }
                if thinking_signature.as_deref() == Some("opaque") && *redacted == Some(true)
        ));
    }

    #[test]
    fn non_streaming_redacted_thinking_is_preserved() {
        let req = StreamRequest::new(
            serde_json::from_value(json!({
                "id": "m", "name": "m", "api": "anthropic-messages",
                "provider": "mock", "baseUrl": "http://127.0.0.1:1"
            }))
            .unwrap(),
            vec![],
        );
        let mut state = AnthropicState::new(&req);
        let block = json!({"type":"redacted_thinking","data":"opaque"});
        state.on_start(0, &block, &EventSink::new(None));
        state.on_stop(0, &EventSink::new(None));
        assert!(matches!(
            state.message.content.first(),
            Some(ContentBlock::Thinking { thinking_signature, redacted, .. })
                if thinking_signature.as_deref() == Some("opaque") && *redacted == Some(true)
        ));
        let _ = MessageContent::Text(String::new());
    }
}
