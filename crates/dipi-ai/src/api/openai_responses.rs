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

fn build_input(req: &StreamRequest) -> (String, Vec<Value>) {
    let mut instructions = Vec::new();
    let mut input = Vec::new();
    for msg in &req.messages {
        match msg {
            LlmMessage::System { content, .. } => {
                if !content.is_empty() {
                    instructions.push(content.clone());
                }
            }
            LlmMessage::User { content, .. } => {
                let parts = match content {
                    MessageContent::Text(s) => vec![json!({"type": "input_text", "text": s})],
                    MessageContent::Blocks(blocks) => blocks
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text { text, .. } => {
                                Some(json!({"type": "input_text", "text": text}))
                            }
                            ContentBlock::Image { data, mime_type } => Some(json!({
                                "type": "input_image",
                                "image_url": format!("data:{mime_type};base64,{data}")
                            })),
                            _ => None,
                        })
                        .collect(),
                };
                if !parts.is_empty() {
                    input.push(json!({"role": "user", "content": parts}));
                }
            }
            LlmMessage::Assistant(m) => {
                let mut text_parts = Vec::new();
                for b in &m.content {
                    match b {
                        ContentBlock::Text { text, .. } => text_parts.push(json!({
                            "type": "output_text",
                            "text": text
                        })),
                        ContentBlock::Thinking { .. } => {}
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => {
                            if !text_parts.is_empty() {
                                input.push(json!({
                                    "role": "assistant",
                                    "content": std::mem::take(&mut text_parts)
                                }));
                            }
                            let args = match arguments {
                                Value::String(s) => s.clone(),
                                other => {
                                    serde_json::to_string(other).unwrap_or_else(|_| "{}".into())
                                }
                            };
                            input.push(json!({
                                "type": "function_call",
                                "call_id": id,
                                "name": name,
                                "arguments": args
                            }));
                        }
                        ContentBlock::Image { .. } => {}
                    }
                }
                if !text_parts.is_empty() {
                    input.push(json!({"role": "assistant", "content": text_parts}));
                }
            }
            LlmMessage::ToolResult(r) => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": r.tool_call_id,
                    "output": r.content_text()
                }));
            }
        }
    }
    (instructions.join("\n\n"), input)
}

fn build_body(req: &StreamRequest) -> Value {
    let (instructions, input) = build_input(req);
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model.id));
    body.insert("input".into(), Value::Array(input));
    body.insert("stream".into(), json!(true));
    body.insert("store".into(), json!(false));
    if !instructions.is_empty() {
        body.insert("instructions".into(), json!(instructions));
    }
    if let Some(max) = Some(req.effective_max_tokens()) {
        body.insert("max_output_tokens".into(), json!(max));
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters
                })
            })
            .collect();
        body.insert("tools".into(), Value::Array(tools));
    }
    if req.model.reasoning && req.thinking_level != crate::types::ThinkingLevel::Off {
        let effort = req
            .model
            .thinking_value(req.thinking_level)
            .unwrap_or_else(|| req.thinking_level.as_str().to_string());
        body.insert("reasoning".into(), json!({"effort": effort}));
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

fn is_blocked_reason(reason: &str) -> bool {
    matches!(
        reason,
        "content_filter"
            | "refusal"
            | "blocklist"
            | "safety"
            | "prohibited_content"
            | "spii"
            | "recitation"
    )
}

fn map_stop_reason(status: Option<&str>, has_tools: bool, incomplete: Option<&str>) -> StopReason {
    if incomplete == Some("max_output_tokens") {
        return StopReason::Length;
    }
    if incomplete.is_some_and(is_blocked_reason) || status == Some("failed") {
        return StopReason::Error;
    }
    if has_tools {
        StopReason::ToolUse
    } else {
        StopReason::Stop
    }
}

fn apply_stop_reason(
    message: &mut AssistantMessage,
    status: Option<&str>,
    has_tools: bool,
    incomplete: Option<&str>,
    provider_error: Option<&str>,
) {
    message.stop_reason = map_stop_reason(status, has_tools, incomplete);
    if message.stop_reason == StopReason::Error
        && message
            .error_message
            .as_deref()
            .is_none_or(|text| text.trim().is_empty())
    {
        message.error_message = Some(if let Some(err) = provider_error {
            format!("Response failed: {err}")
        } else if let Some(reason) = incomplete {
            match reason {
                "content_filter" => "Response blocked by content filter".into(),
                other => format!("Response stopped by provider: {other}"),
            }
        } else {
            "Provider returned an error response".into()
        });
    }
}

fn apply_usage(req: &StreamRequest, message: &mut AssistantMessage, usage: &Value) {
    let mut u = Usage::default();
    let input_tokens = usage
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    u.output = usage
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    u.cache_read = usage
        .pointer("/input_tokens_details/cached_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    u.input = input_tokens.saturating_sub(u.cache_read);
    u.reasoning = usage
        .pointer("/output_tokens_details/reasoning_tokens")
        .and_then(|v| v.as_u64());
    u.total_tokens = usage
        .get("total_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(input_tokens + u.output);
    u.recalc_cost(&req.model);
    message.usage = u;
}

fn responses_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let (path, query) = match base.split_once('?') {
        Some((path, query)) => (path.trim_end_matches('/'), Some(query)),
        None => (base, None),
    };
    let mut url = if path.ends_with("/responses") {
        path.to_string()
    } else {
        format!("{path}/responses")
    };
    if let Some(query) = query {
        url.push('?');
        url.push_str(query);
    }
    url
}

pub async fn stream(
    req: StreamRequest,
    sink: EventSink,
) -> Result<AssistantMessage, ProviderError> {
    let api_key = req.api_key.clone().filter(|k| !k.is_empty());
    let url = responses_url(&req.model.base_url);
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
        && !super::has_auth_header(&headers)
    {
        if req.model.api == "azure-openai-responses" {
            headers.insert("api-key".into(), key);
        } else {
            headers.insert("authorization".into(), format!("Bearer {key}"));
        }
    }
    if !has_header_ci(&headers, "accept") {
        headers.insert("accept".into(), "text/event-stream".into());
    }
    let builder = client.post(&url).json(&body);
    let builder = apply_headers(builder, &headers);
    let response = send_request(builder, &req.signal, req.timeout_ms).await?;

    let mut state = ResponsesState {
        message: AssistantMessage::empty(&req.model),
        open_text: None,
        open_thinking: None,
        open_refusal: None,
        tool_map: HashMap::new(),
        tool_buffers: HashMap::new(),
        finalized_tools: std::collections::HashSet::new(),
        refusal_text: String::new(),
    };
    state.message.thinking_level = Some(req.thinking_level);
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
        let resp = value.get("response").unwrap_or(&value);
        let status = resp
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if let Some(err) = resp
            .get("error")
            .filter(|v| !v.is_null())
            .or_else(|| value.get("error").filter(|v| !v.is_null()))
        {
            return Err(super::provider_error_from_value(err, "Response failed"));
        }
        if status.as_deref() == Some("failed") {
            return Err(ProviderError::new("Response failed"));
        }
        let incomplete = resp
            .pointer("/incomplete_details/reason")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        // Reuse the completed-response handler logic.
        handle_response_object(&req, &mut state, &value, &sink);
        state.finalize(&sink, status.as_deref(), incomplete.as_deref(), None);
        return Ok(state.message);
    }

    let mut final_response: Option<Value> = None;
    let mut completed_status: Option<String> = None;
    let mut incomplete_reason: Option<String> = None;
    let mut stream_error: Option<String> = None;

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
        let kind = value
            .get("type")
            .and_then(|v| v.as_str())
            .or(event.event.as_deref())
            .unwrap_or("");
        match kind {
            "response.created" | "response.in_progress" => {
                if let Some(resp) = value.get("response") {
                    if let Some(id) = resp.get("id").and_then(|v| v.as_str()) {
                        state.message.response_id = Some(id.to_string());
                    }
                    if let Some(model) = resp.get("model").and_then(|v| v.as_str()) {
                        state.message.response_model = Some(model.to_string());
                    }
                }
            }
            "response.output_item.added" => {
                let output_index = value
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if let Some(item) = value.get("item")
                    && item.get("type").and_then(|v| v.as_str()) == Some("function_call")
                {
                    let id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("call_0")
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let args = item
                        .get("arguments")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let idx = state.message.content.len();
                    state.message.content.push(ContentBlock::ToolCall {
                        id,
                        name,
                        arguments: Value::String(String::new()),
                        thought_signature: None,
                        namespace: None,
                    });
                    state.tool_map.insert(output_index, idx);
                    state.tool_buffers.insert(idx, args);
                    sink.send(AssistantStreamEvent::ToolcallStart {
                        content_index: idx,
                        partial: state.message.clone(),
                    });
                }
            }
            "response.output_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(|v| v.as_str()) {
                    state.append_text(delta, &sink);
                }
            }
            "response.refusal.delta" => {
                if let Some(delta) = value.get("delta").and_then(|v| v.as_str()) {
                    state.append_refusal(delta, &sink);
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(|v| v.as_str()) {
                    state.append_thinking(delta, &sink);
                }
            }
            "response.function_call_arguments.delta" => {
                let output_index = value
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let delta = value.get("delta").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(&idx) = state.tool_map.get(&output_index)
                    && !delta.is_empty()
                {
                    state.tool_buffers.entry(idx).or_default().push_str(delta);
                    if let Some(ContentBlock::ToolCall { arguments, .. }) =
                        state.message.content.get_mut(idx)
                    {
                        *arguments = Value::String(
                            state.tool_buffers.get(&idx).cloned().unwrap_or_default(),
                        );
                    }
                    sink.send(AssistantStreamEvent::ToolcallDelta {
                        content_index: idx,
                        delta: delta.to_string(),
                        partial: state.message.clone(),
                    });
                }
            }
            "response.function_call_arguments.done" => {
                let output_index = value
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if let Some(&idx) = state.tool_map.get(&output_index)
                    && let Some(args) = value.get("arguments").and_then(|v| v.as_str())
                {
                    state.tool_buffers.insert(idx, args.to_string());
                }
            }
            "response.output_item.done" => {
                let output_index = value
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if let Some(item) = value.get("item") {
                    if item.get("type").and_then(|v| v.as_str()) == Some("function_call") {
                        if let Some(&idx) = state.tool_map.get(&output_index) {
                            if let Some(args) = item.get("arguments").and_then(|v| v.as_str()) {
                                state.tool_buffers.insert(idx, args.to_string());
                            }
                            state.finalize_tool(idx, &sink);
                        }
                    } else if item.get("type").and_then(|v| v.as_str()) == Some("message") {
                        // Deltas already accumulated; no action needed.
                    }
                }
            }
            "response.completed" | "response.incomplete" | "response.failed" => {
                if let Some(resp) = value.get("response") {
                    final_response = Some(resp.clone());
                    completed_status = resp
                        .get("status")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    incomplete_reason = resp
                        .pointer("/incomplete_details/reason")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    if let Some(err) = resp.get("error").filter(|v| !v.is_null()) {
                        stream_error = Some(
                            super::provider_error_from_value(err, "OpenAI responses stream error")
                                .message,
                        );
                    }
                }
                if kind == "response.failed" {
                    let error_value = value
                        .get("response")
                        .and_then(|resp| resp.get("error"))
                        .unwrap_or(&value);
                    return Err(super::provider_error_from_value(
                        error_value,
                        "Response failed",
                    ));
                }
                return Ok(SseFlow::Stop);
            }
            "error" | "response.error" => {
                let error_value = value.get("error").unwrap_or(&value);
                return Err(super::provider_error_from_value(
                    error_value,
                    "OpenAI responses stream error",
                ));
            }
            _ => {}
        }
        Ok(SseFlow::Continue)
    })
    .await;
    let flow = result?;
    if flow == SseFlow::Continue && final_response.is_none() {
        return Err(ProviderError::transport(
            "unexpected EOF before terminal SSE event",
        ));
    }
    if let Some(err) = stream_error {
        let mut provider_err = ProviderError::new(err);
        // Preserve retryability from the final response payload when available.
        if let Some(resp) = &final_response
            && let Some(error_value) = resp.get("error").filter(|v| !v.is_null())
        {
            provider_err =
                super::provider_error_from_value(error_value, "OpenAI responses stream error");
        }
        return Err(provider_err);
    }

    if let Some(resp) = &final_response {
        if let Some(id) = resp.get("id").and_then(|v| v.as_str()) {
            state.message.response_id = Some(id.to_string());
        }
        if let Some(model) = resp.get("model").and_then(|v| v.as_str()) {
            state.message.response_model = Some(model.to_string());
        }
        if let Some(usage) = resp.get("usage") {
            apply_usage(&req, &mut state.message, usage);
        }
    }
    state.close_open(&sink);
    let indices: Vec<usize> = state.tool_buffers.keys().copied().collect();
    for idx in indices {
        state.finalize_tool(idx, &sink);
    }
    let has_tools = state
        .message
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::ToolCall { .. }));
    apply_stop_reason(
        &mut state.message,
        completed_status.as_deref(),
        has_tools,
        incomplete_reason.as_deref(),
        None,
    );
    if !state.refusal_text.trim().is_empty() {
        state.message.stop_reason = StopReason::Error;
        state.message.error_message = Some(state.refusal_text.trim().to_string());
    }
    state.message.timestamp = crate::types::now_ms();
    sink.send(AssistantStreamEvent::Done {
        reason: state.message.stop_reason,
        message: state.message.clone(),
    });
    Ok(state.message)
}

fn handle_response_object(
    req: &StreamRequest,
    state: &mut ResponsesState,
    value: &Value,
    sink: &EventSink,
) {
    let resp = match value.get("response") {
        Some(v) => v,
        None => value,
    };
    {
        if let Some(id) = resp.get("id").and_then(|v| v.as_str()) {
            state.message.response_id = Some(id.to_string());
        }
        if let Some(usage) = resp.get("usage") {
            apply_usage(req, &mut state.message, usage);
        }
        if let Some(output) = resp.get("output").and_then(|v| v.as_array()) {
            for (oi, item) in output.iter().enumerate() {
                match item.get("type").and_then(|v| v.as_str()) {
                    Some("reasoning") => {
                        for key in ["summary", "content"] {
                            if let Some(parts) = item.get(key).and_then(|v| v.as_array()) {
                                for part in parts {
                                    if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                                        state.append_thinking(text, sink);
                                    }
                                }
                            }
                        }
                    }
                    Some("message") => {
                        if let Some(content) = item.get("content").and_then(|v| v.as_array()) {
                            for part in content {
                                if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                                    state.append_text(text, sink);
                                } else if let Some(refusal) =
                                    part.get("refusal").and_then(|v| v.as_str())
                                {
                                    state.append_refusal(refusal, sink);
                                }
                            }
                        }
                    }
                    Some("function_call") => {
                        let id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_0")
                            .to_string();
                        let name = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let args = item
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let idx = state.message.content.len();
                        state.message.content.push(ContentBlock::ToolCall {
                            id,
                            name,
                            arguments: Value::String(String::new()),
                            thought_signature: None,
                            namespace: None,
                        });
                        state.tool_map.insert(oi as u64, idx);
                        state.tool_buffers.insert(idx, args);
                        sink.send(AssistantStreamEvent::ToolcallStart {
                            content_index: idx,
                            partial: state.message.clone(),
                        });
                    }
                    _ => {}
                }
            }
        }
    }
}

struct ResponsesState {
    message: AssistantMessage,
    open_text: Option<usize>,
    open_thinking: Option<usize>,
    open_refusal: Option<usize>,
    tool_map: HashMap<u64, usize>,
    tool_buffers: HashMap<usize, String>,
    finalized_tools: std::collections::HashSet<usize>,
    refusal_text: String,
}

impl ResponsesState {
    fn close_open(&mut self, sink: &EventSink) {
        if let Some(idx) = self.open_refusal.take()
            && let Some(ContentBlock::Text { text, .. }) = self.message.content.get(idx).cloned()
        {
            sink.send(AssistantStreamEvent::TextEnd {
                content_index: idx,
                content: text,
                partial: self.message.clone(),
            });
        }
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
            self.close_open(sink);
            let idx = self.message.content.len();
            self.message.content.push(ContentBlock::text(""));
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

    fn append_refusal(&mut self, delta: &str, sink: &EventSink) {
        if delta.is_empty() {
            return;
        }
        self.refusal_text.push_str(delta);
        let idx = if let Some(idx) = self.open_refusal {
            idx
        } else {
            self.close_open(sink);
            let idx = self.message.content.len();
            self.message.content.push(ContentBlock::text(""));
            self.open_refusal = Some(idx);
            sink.send(AssistantStreamEvent::TextStart {
                content_index: idx,
                partial: self.message.clone(),
            });
            idx
        };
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
            self.close_open(sink);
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

    fn finalize_tool(&mut self, idx: usize, sink: &EventSink) {
        if !self.finalized_tools.insert(idx) {
            return;
        }
        if let Some(buffer) = self.tool_buffers.get(&idx) {
            let trimmed = buffer.trim();
            let parsed = if trimmed.is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(trimmed)
                    .unwrap_or_else(|_| Value::String(buffer.clone()))
            };
            if let Some(ContentBlock::ToolCall { arguments, .. }) =
                self.message.content.get_mut(idx)
            {
                *arguments = parsed;
            }
        }
        sink.send(AssistantStreamEvent::ToolcallEnd {
            content_index: idx,
            partial: self.message.clone(),
        });
    }

    fn finalize(
        &mut self,
        sink: &EventSink,
        status: Option<&str>,
        incomplete: Option<&str>,
        provider_error: Option<&str>,
    ) {
        self.close_open(sink);
        let indices: Vec<usize> = self.tool_buffers.keys().copied().collect();
        for idx in indices {
            self.finalize_tool(idx, sink);
        }
        let has_tools = self
            .message
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolCall { .. }));
        apply_stop_reason(
            &mut self.message,
            status,
            has_tools,
            incomplete,
            provider_error,
        );
        if !self.refusal_text.trim().is_empty() {
            self.message.stop_reason = StopReason::Error;
            self.message.error_message = Some(self.refusal_text.trim().to_string());
        }
        self.message.timestamp = crate::types::now_ms();
        sink.send(AssistantStreamEvent::Done {
            reason: self.message.stop_reason,
            message: self.message.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Model, ModelCost};

    #[test]
    fn responses_usage_cost_does_not_double_count_cached_tokens() {
        let model = Model {
            id: "test".into(),
            name: "Test".into(),
            api: "openai-responses".into(),
            provider: "mock".into(),
            base_url: "http://127.0.0.1:1".into(),
            reasoning: false,
            input: vec!["text".into()],
            context_window: 100_000,
            max_tokens: 4096,
            cost: ModelCost {
                input: 1.0,
                output: 2.0,
                cache_read: 0.1,
                cache_write: 0.0,
            },
            headers: None,
            compat: None,
            input_limits: None,
            thinking_level_map: None,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            prompt_cache: None,
            extra: Default::default(),
        };
        let req = StreamRequest::new(model, vec![]);
        let mut message = AssistantMessage::empty(&req.model);
        apply_usage(
            &req,
            &mut message,
            &json!({
                "input_tokens": 1000,
                "output_tokens": 100,
                "total_tokens": 1100,
                "input_tokens_details": {"cached_tokens": 400}
            }),
        );
        assert_eq!(message.usage.input, 600);
        assert_eq!(message.usage.cache_read, 400);
        assert_eq!(message.usage.total(), 1100);
        assert!((message.usage.cost.input - 0.0006).abs() < 1e-12);
        assert!((message.usage.cost.cache_read - 0.00004).abs() < 1e-12);
        assert!((message.usage.cost.cache_write - 0.0).abs() < 1e-12);
    }

    #[tokio::test]
    async fn sse_function_call_emits_single_toolcall_end() {
        use crate::types::{AssistantStreamEvent, ContentBlock, ThinkingLevel};
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "test",
            "name": "Test",
            "api": "openai-responses",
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
            ContentBlock::ToolCall { arguments, .. }
                if arguments["path"] == "a.txt"
        ));
    }
}

#[cfg(test)]
mod stop_reason_tests {
    use super::*;
    use crate::types::{LlmMessage, MessageContent, Model};

    fn model(base_url: &str) -> Model {
        serde_json::from_value(json!({
            "id": "test",
            "name": "Test",
            "api": "openai-responses",
            "provider": "mock",
            "baseUrl": base_url
        }))
        .unwrap()
    }

    #[test]
    fn incomplete_content_filter_and_failed_map_to_error_with_message() {
        let mut message = AssistantMessage::empty(&model("http://127.0.0.1:1"));
        apply_stop_reason(
            &mut message,
            Some("incomplete"),
            false,
            Some("content_filter"),
            None,
        );
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .unwrap()
                .contains("content filter")
        );

        let mut message = AssistantMessage::empty(&model("http://127.0.0.1:1"));
        apply_stop_reason(
            &mut message,
            Some("failed"),
            false,
            None,
            Some("upstream failed"),
        );
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .unwrap()
                .contains("upstream failed")
        );

        let mut message = AssistantMessage::empty(&model("http://127.0.0.1:1"));
        apply_stop_reason(
            &mut message,
            Some("incomplete"),
            false,
            Some("max_output_tokens"),
            None,
        );
        assert_eq!(message.stop_reason, StopReason::Length);
    }

    #[tokio::test]
    async fn completed_terminal_event_stops_stream_without_eof() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, head.as_bytes()).await;
            let event = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, event.as_bytes()).await;
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        });
        let mut req = StreamRequest::new(
            model(&format!("http://{addr}")),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = crate::types::ThinkingLevel::Off;
        req.timeout_ms = Some(30_000);
        let message = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stream(req, EventSink::new(None)),
        )
        .await
        .expect("stream must stop on response.completed")
        .unwrap();
        assert_eq!(message.text(), "ok");
    }

    #[tokio::test]
    async fn non_streaming_response_maps_incomplete_status_and_reason() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = json!({
            "status": "incomplete",
            "incomplete_details": {"reason": "content_filter"},
            "output": [{"type": "message", "content": [{"type": "output_text", "text": "partial"}]}]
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
        let mut req = StreamRequest::new(
            model(&format!("http://{addr}")),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = crate::types::ThinkingLevel::Off;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("content filter"))
        );
    }

    #[tokio::test]
    async fn streaming_incomplete_content_filter_maps_to_error() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = "data: {\"type\":\"response.incomplete\",\"response\":{\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"content_filter\"}}}\n\n";
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
        });
        let mut req = StreamRequest::new(
            model(&format!("http://{addr}")),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = crate::types::ThinkingLevel::Off;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("content filter"))
        );
    }
}

#[cfg(test)]
mod header_auth_tests {
    use super::*;
    use crate::types::{LlmMessage, Model, ThinkingLevel};
    use std::sync::Arc;

    #[tokio::test]
    async fn header_only_auth_is_accepted_for_openai_responses() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(std::sync::Mutex::new(String::new()));
        let captured_server = captured.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            *captured_server.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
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
            "api": "openai-responses",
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
            .insert("api-key".into(), "header-only-key".into());
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.text(), "ok");
        let headers = captured.lock().unwrap().to_lowercase();
        assert!(headers.contains("api-key: header-only-key"), "{headers}");
        assert!(!headers.contains("authorization:"), "{headers}");
    }
}

#[cfg(test)]
mod sampling_param_tests {
    use super::*;
    use crate::types::{LlmMessage, Model, ThinkingLevel};

    #[test]
    fn responses_apply_level_and_request_sampling_params_safely() {
        let model: Model = serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-responses",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1",
            "reasoning": true,
            "maxTokens": 4096,
            "samplingParams": {
                "temperature": 0.5,
                "stream": false,
                "model": "evil",
                "input": [],
                "max_output_tokens": 1,
                "reasoning": {"effort": "low"}
            },
            "samplingParamsByThinkingLevel": {
                "high": {"top_p": 0.8}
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
        req.thinking_level = ThinkingLevel::High;
        let mut body = build_body(&req);
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_output_tokens"], 4096);
        assert_eq!(body["input"].as_array().unwrap().len(), 1);
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["temperature"], 0.5);
        assert_eq!(body["top_p"], 0.8);

        req.sampling_params = Some(
            serde_json::from_value(json!({"top_p": 0.6, "stream": false, "model": "evil2"}))
                .unwrap(),
        );
        body = build_body(&req);
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["top_p"], 0.6);
    }
}

#[cfg(test)]
mod null_error_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_model(base_url: &str) -> Model {
        serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-responses",
            "provider": "mock",
            "baseUrl": base_url
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn null_error_field_does_not_abort_completed_stream() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"error\":null}}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let mut req = StreamRequest::new(
            test_model(&format!("http://{addr}")),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.text(), "ok");
    }
}

#[cfg(test)]
mod non_streaming_error_payload_tests {
    use super::*;
    use crate::types::{LlmMessage, MessageContent, Model, StopReason, ThinkingLevel};

    fn model(base_url: &str) -> Model {
        serde_json::from_value(json!({
            "id": "test-model",
            "name": "Test",
            "api": "openai-responses",
            "provider": "mock",
            "baseUrl": base_url
        }))
        .unwrap()
    }

    async fn one_response(body: &'static str) -> String {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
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
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn http_200_error_payload_is_rejected() {
        let base = one_response(
            r#"{"error":{"message":"invalid request","type":"invalid_request_error"}}"#,
        )
        .await;
        let mut req = StreamRequest::new(
            model(&base),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let err = stream(req, EventSink::new(None)).await.unwrap_err();
        assert!(!err.retryable, "{err:?}");
        assert!(err.message.contains("invalid request"), "{err:?}");
    }

    #[tokio::test]
    async fn failed_status_uses_structured_error_redaction_and_retryability() {
        let base = one_response(
            r#"{"status":"failed","error":{"message":"Incorrect API key provided: sk-1234567890abcdef1234567890abcdef","type":"invalid_request_error"}}"#,
        )
        .await;
        let mut req = StreamRequest::new(
            model(&base),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let message = crate::api::stream_model(req, EventSink::new(None)).await;
        assert_eq!(message.stop_reason, StopReason::Error);
        let error = message.error_message.clone().unwrap_or_default();
        assert!(
            !error.contains("sk-1234567890abcdef1234567890abcdef"),
            "{error}"
        );
        assert!(error.contains("<redacted>"), "{error}");
        assert!(!message.retryable, "{message:?}");
    }
}

#[cfg(test)]
mod content_preservation_tests {
    use super::*;
    use crate::types::{
        ContentBlock, LlmMessage, MessageContent, Model, StopReason, ThinkingLevel,
    };

    #[test]
    fn non_streaming_object_preserves_reasoning_and_refusal() {
        let req = StreamRequest::new(
            serde_json::from_value(json!({
                "id": "m", "name": "m", "api": "openai-responses",
                "provider": "mock", "baseUrl": "http://127.0.0.1:1"
            }))
            .unwrap(),
            vec![],
        );
        let mut state = ResponsesState {
            message: AssistantMessage::empty(&req.model),
            open_text: None,
            open_thinking: None,
            open_refusal: None,
            tool_map: HashMap::new(),
            tool_buffers: HashMap::new(),
            finalized_tools: std::collections::HashSet::new(),
            refusal_text: String::new(),
        };
        let value = json!({
            "status": "completed",
            "output": [
                {"type":"reasoning","summary":[{"type":"summary_text","text":"because"}]},
                {"type":"message","content":[{"type":"output_text","text":"answer"},{"type":"refusal","refusal":"no"}]}
            ]
        });
        handle_response_object(&req, &mut state, &value, &EventSink::new(None));
        state.finalize(
            &EventSink::new(None),
            Some("completed"),
            Some("reasoning"),
            None,
        );
        assert!(
            matches!(
                state.message.content.first(),
                Some(ContentBlock::Thinking { thinking, .. }) if thinking == "because"
            ),
            "{:?}",
            state.message.content
        );
        assert!(state.message.text().contains("answer"));
        assert!(state.message.text().contains("no"));
        assert_eq!(state.message.stop_reason, StopReason::Error);
    }

    #[tokio::test]
    async fn streaming_refusal_deltas_share_one_text_block() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = concat!(
            "data: {\"type\":\"response.refusal.delta\",\"delta\":\"I can't \"}\n\n",
            "data: {\"type\":\"response.refusal.delta\",\"delta\":\"help\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
        });
        let mut req = StreamRequest::new(
            serde_json::from_value(json!({
                "id": "m", "name": "m", "api": "openai-responses",
                "provider": "mock", "baseUrl": format!("http://{addr}")
            }))
            .unwrap(),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("test-key".into());
        req.thinking_level = ThinkingLevel::Off;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.content.len(), 1, "{:?}", message.content);
        assert_eq!(message.text(), "I can't help");
        assert_eq!(message.stop_reason, StopReason::Error);
    }

    #[tokio::test]
    async fn non_streaming_reasoning_and_refusal_are_projected() {
        let _ = ThinkingLevel::Off;
        let base = {
            crate::install_crypto_provider();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
                let body = json!({
                    "status": "completed",
                    "output": [
                        {"type":"reasoning","summary":[{"type":"summary_text","text":"why"}]},
                        {"type":"message","content":[{"type":"output_text","text":"ok"}]}
                    ]
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;
            });
            format!("http://{addr}")
        };
        let model: Model = serde_json::from_value(json!({
            "id": "m", "name": "m", "api": "openai-responses",
            "provider": "mock", "baseUrl": base
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("k".into());
        req.thinking_level = ThinkingLevel::Off;
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert!(
            matches!(
                message.content.first(),
                Some(ContentBlock::Thinking { thinking, .. }) if thinking == "why"
            ),
            "{:?}",
            message.content
        );
        assert_eq!(message.text(), "ok");
    }
}

#[cfg(test)]
mod azure_responses_tests {
    use super::*;
    use crate::types::{LlmMessage, MessageContent, Model, ThinkingLevel};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn responses_url_appends_path_before_query_and_keeps_existing_suffix() {
        assert_eq!(
            responses_url("https://example.test/openai?api-version=2024-10-21"),
            "https://example.test/openai/responses?api-version=2024-10-21"
        );
        assert_eq!(
            responses_url("https://example.test/openai/responses?api-version=1"),
            "https://example.test/openai/responses?api-version=1"
        );
        assert_eq!(
            responses_url("https://example.test/v1/"),
            "https://example.test/v1/responses"
        );
    }

    #[tokio::test]
    async fn azure_uses_api_key_header() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(String::new()));
        let cap = captured.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            *cap.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "deployment", "name": "Azure", "api": "azure-openai-responses",
            "provider": "azure", "baseUrl": format!("http://{addr}/openai?api-version=2024-10-21")
        }))
        .unwrap();
        let mut req = StreamRequest::new(
            model,
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("azure-key".into());
        req.thinking_level = ThinkingLevel::Off;
        stream(req, EventSink::new(None)).await.unwrap();
        let text = captured.lock().unwrap().clone();
        let lower = text.to_lowercase();
        assert!(
            lower.contains("/openai/responses?api-version=2024-10-21"),
            "{text}"
        );
        assert!(lower.contains("api-key: azure-key"), "{text}");
        assert!(!lower.contains("authorization:"), "{text}");
    }
}
