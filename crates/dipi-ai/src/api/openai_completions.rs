use super::sse::{SseFlow, consume_sse, parse_data_json, truncate};
use super::{
    EventSink, StreamRequest, apply_headers, has_header_ci, request_headers, send_request,
};
use crate::errors::ProviderError;
use crate::types::{
    AssistantMessage, AssistantStreamEvent, ContentBlock, LlmMessage, MessageContent, StopReason,
    Usage,
};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

fn detect_thinking_format(req: &StreamRequest) -> String {
    if let Some(f) = req.model.compat_str("thinkingFormat") {
        return f;
    }
    let provider = req.model.provider.to_lowercase();
    let url = req.model.base_url.to_lowercase();
    if provider == "deepseek"
        || provider == "ant-ling"
        || url.contains("deepseek.com")
        || url.contains("api.ant-ling.com")
    {
        "deepseek".into()
    } else if provider == "zai"
        || provider == "zai-coding-cn"
        || url.contains("api.z.ai")
        || url.contains("open.bigmodel.cn")
    {
        "zai".into()
    } else if provider == "together"
        || url.contains("api.together.ai")
        || url.contains("api.together.xyz")
    {
        "together".into()
    } else if provider == "openrouter" || url.contains("openrouter.ai") {
        "openrouter".into()
    } else {
        "openai".into()
    }
}

fn convert_messages(req: &StreamRequest) -> Vec<Value> {
    let mut out = Vec::new();
    let supports_developer = req
        .model
        .compat_bool("supportsDeveloperRole")
        .unwrap_or_else(|| req.model.base_url.contains("api.openai.com"));
    let requires_reasoning = req
        .model
        .compat_bool("requiresReasoningContentOnAssistantMessages")
        .unwrap_or(false);
    let requires_tool_name = req
        .model
        .compat_bool("requiresToolResultName")
        .unwrap_or(false);
    let non_null_assistant = req
        .model
        .compat_bool("requiresNonNullAssistantContent")
        .unwrap_or(false);

    for msg in &req.messages {
        match msg {
            LlmMessage::System { content, .. } => {
                let role = if supports_developer {
                    "developer"
                } else {
                    "system"
                };
                out.push(json!({"role": role, "content": content}));
            }
            LlmMessage::User { content, .. } => {
                let value = match content {
                    MessageContent::Text(s) => json!(s),
                    MessageContent::Blocks(blocks) => {
                        let images = blocks.iter().any(|b| b.is_image());
                        if !images {
                            json!(
                                blocks
                                    .iter()
                                    .filter_map(|b| b.as_text())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            )
                        } else {
                            let mut parts = Vec::new();
                            for b in blocks {
                                match b {
                                    ContentBlock::Text { text, .. } => {
                                        parts.push(json!({"type": "text", "text": text}));
                                    }
                                    ContentBlock::Image { data, mime_type } => {
                                        parts.push(json!({
                                            "type": "image_url",
                                            "image_url": {"url": format!("data:{mime_type};base64,{data}")}
                                        }));
                                    }
                                    _ => {}
                                }
                            }
                            Value::Array(parts)
                        }
                    }
                };
                out.push(json!({"role": "user", "content": value}));
            }
            LlmMessage::Assistant(m) => {
                let mut texts = Vec::new();
                let mut thinking = Vec::new();
                let mut tool_calls = Vec::new();
                for b in &m.content {
                    match b {
                        ContentBlock::Text { text, .. } => texts.push(text.clone()),
                        ContentBlock::Thinking { thinking: t, .. } => thinking.push(t.clone()),
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => {
                            let args = match arguments {
                                Value::String(s) => s.clone(),
                                other => {
                                    serde_json::to_string(other).unwrap_or_else(|_| "{}".into())
                                }
                            };
                            tool_calls.push(json!({
                                "id": id,
                                "type": "function",
                                "function": {"name": name, "arguments": args}
                            }));
                        }
                        _ => {}
                    }
                }
                let content = if !texts.is_empty() {
                    json!(texts.join("\n"))
                } else if !tool_calls.is_empty() && !non_null_assistant {
                    Value::Null
                } else {
                    json!("")
                };
                let mut obj = Map::new();
                obj.insert("role".into(), json!("assistant"));
                obj.insert("content".into(), content);
                if !tool_calls.is_empty() {
                    obj.insert("tool_calls".into(), Value::Array(tool_calls));
                }
                if !thinking.is_empty() || requires_reasoning {
                    obj.insert("reasoning_content".into(), json!(thinking.join("\n")));
                }
                out.push(Value::Object(obj));
            }
            LlmMessage::ToolResult(r) => {
                let mut text = r.content_text();
                if r.content.iter().any(|b| b.is_image()) {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str("[image content omitted]");
                }
                let mut obj = Map::new();
                obj.insert("role".into(), json!("tool"));
                obj.insert("tool_call_id".into(), json!(r.tool_call_id));
                obj.insert("content".into(), json!(text));
                if requires_tool_name {
                    obj.insert("name".into(), json!(r.tool_name));
                }
                out.push(Value::Object(obj));
            }
        }
    }
    out
}

fn build_body(req: &StreamRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model.id));
    body.insert("messages".into(), Value::Array(convert_messages(req)));
    body.insert("stream".into(), json!(true));
    let supports_usage_streaming = req
        .model
        .compat_bool("supportsUsageInStreaming")
        .unwrap_or(true);
    if supports_usage_streaming {
        body.insert("stream_options".into(), json!({"include_usage": true}));
    }
    let field = req.model.compat_str("maxTokensField").unwrap_or_else(|| {
        if req.model.base_url.contains("api.openai.com") {
            "max_completion_tokens".into()
        } else {
            "max_tokens".into()
        }
    });
    body.insert(field, json!(req.effective_max_tokens()));

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters
                    }
                })
            })
            .collect();
        body.insert("tools".into(), Value::Array(tools));
        body.insert("tool_choice".into(), json!("auto"));
    }

    if req.model.reasoning && req.thinking_level != crate::types::ThinkingLevel::Off {
        let effort = req
            .model
            .thinking_value(req.thinking_level)
            .unwrap_or_else(|| req.thinking_level.as_str().to_string());
        let format = detect_thinking_format(req);
        let supports_effort = req
            .model
            .compat_bool("supportsReasoningEffort")
            .unwrap_or(true);
        match format.as_str() {
            "openrouter" => {
                body.insert("reasoning".into(), json!({"effort": effort}));
            }
            "deepseek" | "ant-ling" => {
                body.insert("thinking".into(), json!({"type": "enabled"}));
                if supports_effort {
                    body.insert("reasoning_effort".into(), json!(effort));
                }
            }
            "zai" => {
                body.insert("thinking".into(), json!({"type": "enabled"}));
            }
            "qwen" => {
                body.insert("enable_thinking".into(), json!(true));
            }
            "together" => {
                body.insert("reasoning".into(), json!({"enabled": true}));
                if supports_effort {
                    body.insert("reasoning_effort".into(), json!(effort));
                }
            }
            "string-thinking" => {
                body.insert("thinking".into(), json!(effort));
            }
            _ => {
                if supports_effort {
                    body.insert("reasoning_effort".into(), json!(effort));
                }
            }
        }
    }

    // Sampling params: model defaults, per-thinking-level override, request override.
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
    let _ = truncate; // keep helper imported for future diagnostics
    Value::Object(body)
}

struct OutputState {
    message: AssistantMessage,
    open_text: Option<usize>,
    open_thinking: Option<usize>,
    tool_blocks: HashMap<u64, usize>,
    tool_buffers: HashMap<usize, String>,
}

impl OutputState {
    fn new(req: &StreamRequest) -> Self {
        let mut message = AssistantMessage::empty(&req.model);
        message.thinking_level = Some(req.thinking_level);
        Self {
            message,
            open_text: None,
            open_thinking: None,
            tool_blocks: HashMap::new(),
            tool_buffers: HashMap::new(),
        }
    }

    fn close_open(&mut self, sink: &EventSink) {
        crate::api::close_open_stream_blocks(
            &self.message,
            &mut self.open_text,
            &mut self.open_thinking,
            sink,
        );
    }

    fn append_text(&mut self, delta: &str, sink: &EventSink) {
        if delta.is_empty() {
            return;
        }
        if self.open_text.is_none() {
            if self.open_thinking.is_some() {
                self.close_open(sink);
            }
            let idx = self.message.content.len();
            self.message.content.push(ContentBlock::text(String::new()));
            self.open_text = Some(idx);
            sink.send(AssistantStreamEvent::TextStart {
                content_index: idx,
                partial: self.message.clone(),
            });
        }
        let idx = self.open_text.unwrap();
        if let Some(ContentBlock::Text { text, .. }) = self.message.content.get_mut(idx) {
            text.push_str(delta);
        }
        sink.send(AssistantStreamEvent::TextDelta {
            content_index: idx,
            delta: delta.to_string(),
            partial: self.message.clone(),
        });
    }

    fn append_thinking(&mut self, delta: &str, sink: &EventSink) {
        if delta.is_empty() {
            return;
        }
        if self.open_thinking.is_none() {
            if self.open_text.is_some() {
                self.close_open(sink);
            }
            let idx = self.message.content.len();
            self.message
                .content
                .push(ContentBlock::thinking(String::new()));
            self.open_thinking = Some(idx);
            sink.send(AssistantStreamEvent::ThinkingStart {
                content_index: idx,
                partial: self.message.clone(),
            });
        }
        let idx = self.open_thinking.unwrap();
        if let Some(ContentBlock::Thinking { thinking, .. }) = self.message.content.get_mut(idx) {
            thinking.push_str(delta);
        }
        sink.send(AssistantStreamEvent::ThinkingDelta {
            content_index: idx,
            delta: delta.to_string(),
            partial: self.message.clone(),
        });
    }

    fn append_tool_call(
        &mut self,
        stream_index: u64,
        id: Option<&str>,
        name: Option<&str>,
        args_delta: Option<&str>,
        sink: &EventSink,
    ) {
        let existing = self.tool_blocks.get(&stream_index).copied();
        let was_new = existing.is_none();
        let idx = match existing {
            Some(idx) => idx,
            None => {
                self.close_open(sink);
                let idx = self.message.content.len();
                let call_id = id
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("call_{stream_index}"));
                self.message.content.push(ContentBlock::ToolCall {
                    id: call_id,
                    name: name.unwrap_or("").to_string(),
                    arguments: Value::String(String::new()),
                    thought_signature: None,
                    namespace: None,
                });
                self.tool_blocks.insert(stream_index, idx);
                self.tool_buffers.insert(idx, String::new());
                sink.send(AssistantStreamEvent::ToolcallStart {
                    content_index: idx,
                    partial: self.message.clone(),
                });
                idx
            }
        };
        if let Some(ContentBlock::ToolCall {
            id: existing_id,
            name: existing_name,
            ..
        }) = self.message.content.get_mut(idx)
        {
            if let Some(new_id) = id
                && !new_id.is_empty()
                && (existing_id.is_empty() || existing_id.starts_with("call_"))
            {
                *existing_id = new_id.to_string();
            }
            if let Some(n) = name
                && !n.is_empty()
                && !was_new
            {
                // Some providers split the name across deltas; append subsequent fragments.
                existing_name.push_str(n);
            }
        }
        if let Some(delta) = args_delta
            && !delta.is_empty()
        {
            let buf = self.tool_buffers.entry(idx).or_default();
            buf.push_str(delta);
            if let Some(ContentBlock::ToolCall {
                arguments, name, ..
            }) = self.message.content.get_mut(idx)
            {
                *arguments = Value::String(buf.clone());
                let _ = name;
            }
            sink.send(AssistantStreamEvent::ToolcallDelta {
                content_index: idx,
                delta: delta.to_string(),
                partial: self.message.clone(),
            });
        } else if name.is_some() || id.is_some() {
            sink.send(AssistantStreamEvent::ToolcallDelta {
                content_index: idx,
                delta: String::new(),
                partial: self.message.clone(),
            });
        }
    }

    fn finalize_tool_fields(&mut self) {
        for (idx, buf) in &self.tool_buffers {
            if let Some(ContentBlock::ToolCall {
                arguments, name, ..
            }) = self.message.content.get_mut(*idx)
            {
                let trimmed = buf.trim();
                *arguments = if trimmed.is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(buf.clone()))
                };
                *name = name.trim().to_string();
            }
        }
    }

    fn finish_tool_events(&mut self, sink: &EventSink) {
        let indices: Vec<usize> = self.tool_buffers.keys().copied().collect();
        for idx in indices {
            sink.send(AssistantStreamEvent::ToolcallEnd {
                content_index: idx,
                partial: self.message.clone(),
            });
        }
    }
}

fn apply_usage(req: &StreamRequest, message: &mut AssistantMessage, usage_val: &Value) {
    let mut usage = Usage::default();
    let prompt_tokens = usage_val
        .get("prompt_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    usage.output = usage_val
        .get("completion_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    usage.cache_read = usage_val
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    usage.input = prompt_tokens.saturating_sub(usage.cache_read);
    usage.total_tokens = usage_val
        .get("total_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(prompt_tokens + usage.output);
    usage.cache_write = 0;
    usage.reasoning = usage_val
        .pointer("/completion_tokens_details/reasoning_tokens")
        .and_then(|v| v.as_u64());
    usage.recalc_cost(&req.model);
    message.usage = usage;
}

fn map_finish_reason(reason: Option<&str>, has_tools: bool) -> StopReason {
    match reason {
        Some("tool_calls" | "function_call") => StopReason::ToolUse,
        Some("length" | "max_tokens") => StopReason::Length,
        Some(
            "content_filter" | "refusal" | "safety" | "blocklist" | "prohibited_content" | "spii"
            | "recitation",
        ) => StopReason::Error,
        Some("stop" | "end_turn") | None => {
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

fn apply_finish_reason(message: &mut AssistantMessage, reason: Option<&str>, has_tools: bool) {
    message.stop_reason = map_finish_reason(reason, has_tools);
    if message.stop_reason == StopReason::Error
        && message
            .error_message
            .as_deref()
            .is_none_or(|message| message.trim().is_empty())
    {
        message.error_message = Some(match reason {
            Some("content_filter") => "Response blocked by content filter".into(),
            Some("refusal") => "Model refused the request".into(),
            Some("safety" | "blocklist" | "prohibited_content" | "spii" | "recitation") => {
                format!(
                    "Response blocked by provider safety filter ({})",
                    reason.unwrap_or("")
                )
            }
            Some(other) => format!("Response stopped with finish reason {other}"),
            None => "Provider returned an error response".into(),
        });
    }
}

pub async fn stream(
    req: StreamRequest,
    sink: EventSink,
) -> Result<AssistantMessage, ProviderError> {
    let api_key = req.api_key.clone().filter(|k| !k.is_empty());

    let url = format!(
        "{}/chat/completions",
        req.model.base_url.trim_end_matches('/')
    );
    let body = build_body(&req);
    let client = super::shared_http_client();
    let mut headers = request_headers(&req.model, req.session_id.as_deref(), &req.headers);
    if api_key.is_none() && !super::has_auth_header(&headers) {
        return Err(ProviderError::new(format!(
            "No API key for provider: {}",
            req.model.provider
        )));
    }
    if let Some(key) = api_key
        && !has_header_ci(&headers, "authorization")
    {
        headers.insert("authorization".into(), format!("Bearer {key}"));
    }
    if !has_header_ci(&headers, "accept") {
        headers.insert("accept".into(), "text/event-stream".into());
    }
    let builder = client.post(&url).json(&body);
    let builder = apply_headers(builder, &headers);
    let response = send_request(builder, &req.signal, req.timeout_ms).await?;

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut state = OutputState::new(&req);
    sink.send(AssistantStreamEvent::Start {
        partial: state.message.clone(),
    });

    if !content_type.contains("text/event-stream") {
        // Non-streaming JSON fallback.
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
                "OpenAI response error",
            ));
        }
        let mut refusal_text: Option<String> = None;
        if let Some(message) = value.pointer("/choices/0/message") {
            if let Some(reasoning) = message
                .get("reasoning_content")
                .or_else(|| message.get("reasoning"))
                .and_then(|v| v.as_str())
            {
                state.append_thinking(reasoning, &sink);
            }
            if let Some(content) = message.get("content").and_then(|v| v.as_str()) {
                state.append_text(content, &sink);
            }
            if let Some(refusal) = message
                .get("refusal")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                state.append_text(refusal, &sink);
                refusal_text = Some(refusal.to_string());
            }
            if let Some(calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
                for (i, call) in calls.iter().enumerate() {
                    let id = call.get("id").and_then(|v| v.as_str());
                    let name = call.pointer("/function/name").and_then(|v| v.as_str());
                    let args = call.pointer("/function/arguments").and_then(|v| v.as_str());
                    state.append_tool_call(i as u64, id, name, args, &sink);
                }
            }
        }
        if let Some(usage) = value.get("usage") {
            apply_usage(&req, &mut state.message, usage);
        }
        state.close_open(&sink);
        state.finalize_tool_fields();
        state.finish_tool_events(&sink);
        let finish = value
            .pointer("/choices/0/finish_reason")
            .and_then(|v| v.as_str());
        let has_tools = !state.tool_buffers.is_empty();
        apply_finish_reason(&mut state.message, finish, has_tools);
        if let Some(refusal) = refusal_text {
            state.message.stop_reason = StopReason::Error;
            state.message.error_message = Some(refusal);
        }
        state.message.timestamp = crate::types::now_ms();
        sink.send(AssistantStreamEvent::Done {
            reason: state.message.stop_reason,
            message: state.message.clone(),
        });
        return Ok(state.message);
    }

    let mut finish_reason: Option<String> = None;
    let mut refusal_text = String::new();
    let mut stream_error: Option<ProviderError> = None;
    let signal = req.signal.clone();
    let idle = req.timeout_ms;
    let result = consume_sse(response, &signal, idle, |event| {
        let data = event.data.trim();
        if data.is_empty() {
            return Ok(SseFlow::Continue);
        }
        if data == "[DONE]" {
            return Ok(SseFlow::Stop);
        }
        let value = parse_data_json(data)?;
        if let Some(err) = value.get("error").filter(|v| !v.is_null()) {
            let provider_err = super::provider_error_from_value(err, "OpenAI stream error");
            stream_error = Some(provider_err.clone());
            return Err(provider_err);
        }
        if let Some(usage) = value.get("usage").filter(|v| v.is_object()) {
            apply_usage(&req, &mut state.message, usage);
        }
        if let Some(choice) = value.pointer("/choices/0") {
            if let Some(reason) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                finish_reason = Some(reason.to_string());
            }
            if let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) {
                if let Some(reasoning) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(|v| v.as_str())
                {
                    state.append_thinking(reasoning, &sink);
                }
                if let Some(content) = delta.get("content").and_then(|v| v.as_str()) {
                    state.append_text(content, &sink);
                }
                if let Some(refusal) = delta
                    .get("refusal")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    refusal_text.push_str(refusal);
                    state.append_text(refusal, &sink);
                }
                if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                    for (array_idx, call) in calls.iter().enumerate() {
                        let stream_idx = call
                            .get("index")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(array_idx as u64);
                        let id = call.get("id").and_then(|v| v.as_str());
                        let name = call.pointer("/function/name").and_then(|v| v.as_str());
                        let args = call.pointer("/function/arguments").and_then(|v| v.as_str());
                        state.append_tool_call(stream_idx, id, name, args, &sink);
                    }
                }
            }
        }
        Ok(SseFlow::Continue)
    })
    .await;

    let flow = match result {
        Ok(flow) => flow,
        Err(err) => return Err(stream_error.unwrap_or(err)),
    };
    if flow == SseFlow::Continue && finish_reason.is_none() {
        return Err(ProviderError::transport(
            "unexpected EOF before terminal SSE event",
        ));
    }

    state.close_open(&sink);
    state.finalize_tool_fields();
    state.finish_tool_events(&sink);
    let has_tools = !state.tool_buffers.is_empty();
    apply_finish_reason(&mut state.message, finish_reason.as_deref(), has_tools);
    if !refusal_text.trim().is_empty() {
        state.message.stop_reason = StopReason::Error;
        state.message.error_message = Some(refusal_text.trim().to_string());
    }
    state.message.timestamp = crate::types::now_ms();
    if state.message.usage.total_tokens == 0 {
        state.message.usage.total_tokens =
            state.message.usage.input + state.message.usage.output + state.message.usage.cache_read;
    }
    sink.send(AssistantStreamEvent::Done {
        reason: state.message.stop_reason,
        message: state.message.clone(),
    });
    Ok(state.message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn sse_server(body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        format!("http://{addr}")
    }

    fn test_model(base_url: String) -> Model {
        Model {
            id: "test-model".into(),
            name: "Test".into(),
            api: "openai-completions".into(),
            provider: "mock".into(),
            base_url,
            reasoning: false,
            input: vec!["text".into()],
            context_window: 100_000,
            max_tokens: 4096,
            cost: Default::default(),
            headers: None,
            compat: None,
            input_limits: None,
            thinking_level_map: None,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            prompt_cache: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn content_filter_finish_reason_sets_error_message() {
        let model = test_model("http://127.0.0.1:1".into());
        let req = StreamRequest::new(model, vec![]);
        let mut message = AssistantMessage::empty(&req.model);
        apply_finish_reason(&mut message, Some("content_filter"), false);
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("content filter")),
            "{:?}",
            message.error_message
        );
    }

    #[tokio::test]
    async fn sse_error_event_is_returned_as_provider_error() {
        crate::install_crypto_provider();
        let base = sse_server(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n\
             data: {\"error\":{\"message\":\"rate limited\"}}\n\n",
        )
        .await;
        let mut req = StreamRequest::new(
            test_model(base),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let err = stream(req, EventSink::new(None)).await.unwrap_err();
        assert!(err.message.contains("rate limited"), "{}", err.message);
        assert!(!err.aborted);
    }
    #[test]
    fn usage_cost_does_not_double_count_cached_tokens() {
        let model = test_model("http://127.0.0.1:1".into());
        let req = StreamRequest::new(model, vec![]);
        let mut message = AssistantMessage::empty(&req.model);
        apply_usage(
            &req,
            &mut message,
            &json!({
                "prompt_tokens": 1000,
                "completion_tokens": 100,
                "total_tokens": 1100,
                "prompt_tokens_details": {"cached_tokens": 400}
            }),
        );
        assert_eq!(message.usage.input, 600);
        assert_eq!(message.usage.cache_read, 400);
        assert_eq!(message.usage.output, 100);
        assert_eq!(message.usage.total(), 1100);
    }
}

#[cfg(test)]
mod header_auth_tests {
    use super::*;
    use crate::types::{LlmMessage, Model, ThinkingLevel};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn header_only_auth_is_accepted_for_openai_completions() {
        crate::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(std::sync::Mutex::new(String::new()));
        let captured_server = captured.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            *captured_server.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": format!("http://{addr}"),
            "maxTokens": 1024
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
            .insert("x-api-key".into(), "header-only-key".into());
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.text(), "ok");
        let headers = captured.lock().unwrap().to_lowercase();
        assert!(headers.contains("x-api-key: header-only-key"), "{headers}");
        assert!(!headers.contains("authorization:"), "{headers}");
    }
}

#[cfg(test)]
mod sampling_param_tests {
    use super::*;
    use crate::types::{LlmMessage, Model, ThinkingLevel};

    #[test]
    fn sampling_params_apply_overrides_without_clobbering_protocol_fields() {
        let model: Model = serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1",
            "reasoning": true,
            "maxTokens": 4096,
            "samplingParams": {
                "temperature": 0.5,
                "stream": false,
                "model": "evil",
                "messages": [],
                "max_tokens": 1,
                "max_completion_tokens": 1,
                "tools": [],
                "stream_options": {},
                "reasoning_effort": "low",
                "enable_thinking": false
            },
            "samplingParamsByThinkingLevel": {
                "medium": {"temperature": 0.2, "top_p": 0.4}
            }
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.thinking_level = ThinkingLevel::Medium;
        req.sampling_params = Some(
            serde_json::from_value(json!({
                "temperature": 0.7,
                "model": "evil2",
                "max_completion_tokens": 1,
                "reasoning_effort": "none",
                "enable_thinking": false
            }))
            .unwrap(),
        );
        let body = build_body(&req);
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["max_tokens"], 4096);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert!(body.get("tools").is_none());
        assert_eq!(body["temperature"], 0.7);
        assert_eq!(body["top_p"], 0.4);
        assert_eq!(body["reasoning_effort"], "medium");
        assert!(body.get("enable_thinking").is_none());
    }
}

#[cfg(test)]
mod truncated_stream_tests {
    use super::*;
    use crate::types::{Model, ModelCost};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn eof_without_finish_reason_or_done_is_retryable_error() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model = Model {
            id: "test-model".into(),
            name: "Test".into(),
            api: "openai-completions".into(),
            provider: "mock".into(),
            base_url: format!("http://{addr}/v1"),
            reasoning: false,
            input: vec!["text".into()],
            context_window: 100_000,
            max_tokens: 4096,
            cost: ModelCost::default(),
            headers: None,
            compat: None,
            input_limits: None,
            thinking_level_map: None,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            prompt_cache: None,
            extra: Default::default(),
        };
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        let err = stream(req, EventSink::new(None)).await.unwrap_err();
        assert!(err.retryable, "{err:?}");
        assert!(err.message.contains("unexpected EOF"), "{err:?}");
    }
}

#[cfg(test)]
mod non_streaming_order_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn non_streaming_fallback_emits_thinking_before_text() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"choices":[{"message":{"reasoning_content":"reason","content":"answer"},"finish_reason":"stop"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": format!("http://{addr}"),
            "reasoning": true
        }))
        .unwrap();
        let mut req = StreamRequest::new(model, vec![]);
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Medium;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert!(message.content.len() >= 2, "{:?}", message.content);
        assert!(
            matches!(&message.content[0], ContentBlock::Thinking { thinking, .. } if thinking == "reason"),
            "{:?}",
            message.content
        );
        assert!(
            matches!(&message.content[1], ContentBlock::Text { text, .. } if text == "answer"),
            "{:?}",
            message.content
        );
    }
}

#[cfg(test)]
mod null_error_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn null_error_field_does_not_abort_successful_stream() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = "data: {\"error\":null,\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(model, vec![]);
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.text(), "ok");
    }
}

#[cfg(test)]
mod non_streaming_error_payload_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn http_200_json_error_payload_is_a_provider_error() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":{"message":"rate limited","type":"rate_limit_error"}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(model, vec![]);
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let err = stream(req, EventSink::new(None)).await.unwrap_err();
        assert!(err.retryable, "{err:?}");
        assert!(err.message.contains("rate limited"), "{err:?}");
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn refusal_field_maps_to_error_with_message() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"choices":[{"message":{"content":null,"refusal":"I can't assist"},"finish_reason":"stop"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test-model", "name": "Test", "api": "openai-completions",
            "provider": "mock", "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut req = StreamRequest::new(model, vec![]);
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.stop_reason, StopReason::Error);
        assert_eq!(message.text(), "I can't assist");
        assert!(
            message
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("can't assist"))
        );
    }

    #[test]
    fn safety_finish_reasons_map_to_error() {
        for reason in ["refusal", "safety", "content_filter"] {
            let mut msg = AssistantMessage::empty(
                &serde_json::from_value(json!({
                    "id": "x", "name": "x", "api": "openai-completions",
                    "provider": "mock", "baseUrl": "http://127.0.0.1:1"
                }))
                .unwrap(),
            );
            apply_finish_reason(&mut msg, Some(reason), false);
            assert_eq!(msg.stop_reason, StopReason::Error, "{reason}");
            assert!(msg.error_message.as_deref().is_some_and(|m| !m.is_empty()));
        }
    }
}
