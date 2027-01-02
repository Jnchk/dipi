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

fn convert_contents(req: &StreamRequest) -> Vec<Value> {
    let mut out: Vec<Map<String, Value>> = Vec::new();
    let mut system_parts: Vec<String> = Vec::new();

    for msg in &req.messages {
        match msg {
            LlmMessage::System { content, .. } => {
                if !content.is_empty() {
                    system_parts.push(content.clone());
                }
            }
            LlmMessage::User { content, .. } => {
                let parts = match content {
                    MessageContent::Text(s) => vec![json!({"text": s})],
                    MessageContent::Blocks(blocks) => blocks
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text { text, .. } => Some(json!({"text": text})),
                            ContentBlock::Image { data, mime_type } => {
                                Some(json!({"inlineData": {"mimeType": mime_type, "data": data}}))
                            }
                            _ => None,
                        })
                        .collect(),
                };
                if !parts.is_empty() {
                    out.push(
                        [
                            ("role".to_string(), json!("user")),
                            ("parts".to_string(), Value::Array(parts)),
                        ]
                        .into_iter()
                        .collect(),
                    );
                }
            }
            LlmMessage::Assistant(m) => {
                let mut parts = Vec::new();
                for b in &m.content {
                    match b {
                        ContentBlock::Text {
                            text,
                            text_signature,
                        } => {
                            if !text.is_empty() {
                                let mut part = json!({"text": text});
                                if let Some(sig) = text_signature {
                                    part["thoughtSignature"] = json!(sig);
                                }
                                parts.push(part);
                            }
                        }
                        ContentBlock::Thinking {
                            thinking,
                            thinking_signature,
                            ..
                        } => {
                            if !thinking.is_empty() {
                                let mut part = json!({"thought": true, "text": thinking});
                                if let Some(sig) = thinking_signature {
                                    part["thoughtSignature"] = json!(sig);
                                }
                                parts.push(part);
                            }
                        }
                        ContentBlock::ToolCall {
                            name,
                            arguments,
                            thought_signature,
                            ..
                        } => {
                            let args = match arguments {
                                Value::String(s) => {
                                    serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                                }
                                other => other.clone(),
                            };
                            let mut part = json!({"functionCall": {"name": name, "args": args}});
                            if let Some(sig) = thought_signature {
                                part["thoughtSignature"] = json!(sig);
                            }
                            parts.push(part);
                        }
                        ContentBlock::Image { .. } => {}
                    }
                }
                if !parts.is_empty() {
                    out.push(
                        [
                            ("role".to_string(), json!("model")),
                            ("parts".to_string(), Value::Array(parts)),
                        ]
                        .into_iter()
                        .collect(),
                    );
                }
            }
            LlmMessage::ToolResult(r) => {
                let text = r.content_text();
                let value = if text.trim().is_empty() && r.content.iter().any(|b| b.is_image()) {
                    "(see attached image)".to_string()
                } else {
                    text
                };
                let response = if r.is_error {
                    json!({"error": value})
                } else {
                    json!({"output": value})
                };
                let part = json!({
                    "functionResponse": {
                        "name": r.tool_name,
                        "response": response
                    }
                });
                // Merge consecutive function responses into one user turn.
                if let Some(last) = out.last_mut()
                    && last.get("role").and_then(|v| v.as_str()) == Some("user")
                    && last
                        .get("parts")
                        .and_then(|p| p.as_array())
                        .is_some_and(|p| p.iter().any(|x| x.get("functionResponse").is_some()))
                {
                    if let Some(parts) = last.get_mut("parts").and_then(|v| v.as_array_mut()) {
                        parts.push(part);
                    }
                    continue;
                }
                out.push(
                    [
                        ("role".to_string(), json!("user")),
                        ("parts".to_string(), json!([part])),
                    ]
                    .into_iter()
                    .collect(),
                );
            }
        }
    }
    let _ = system_parts;
    out.into_iter().map(Value::Object).collect()
}

fn system_text(req: &StreamRequest) -> String {
    req.messages
        .iter()
        .filter_map(|m| match m {
            LlmMessage::System { content, .. } if !content.is_empty() => Some(content.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn build_body(req: &StreamRequest) -> Value {
    let mut body = Map::new();
    body.insert("contents".into(), Value::Array(convert_contents(req)));
    let system = system_text(req);
    if !system.is_empty() {
        body.insert(
            "systemInstruction".into(),
            json!({"parts": [{"text": system}]}),
        );
    }
    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parametersJsonSchema": t.parameters
                })
            })
            .collect();
        body.insert("tools".into(), json!([{"functionDeclarations": decls}]));
    }
    let mut generation = Map::new();
    generation.insert("maxOutputTokens".into(), json!(req.effective_max_tokens()));
    if req.model.reasoning && req.thinking_level != crate::types::ThinkingLevel::Off {
        let budget = req
            .thinking_budgets
            .get(req.thinking_level.as_str())
            .copied()
            .unwrap_or(match req.thinking_level {
                crate::types::ThinkingLevel::Minimal => 1024,
                crate::types::ThinkingLevel::Low => 2048,
                crate::types::ThinkingLevel::Medium => 8192,
                crate::types::ThinkingLevel::High => 16_384,
                crate::types::ThinkingLevel::Xhigh => 16_384,
                crate::types::ThinkingLevel::Max => 24_576,
                crate::types::ThinkingLevel::Off => 0,
            });
        generation.insert(
            "thinkingConfig".into(),
            json!({"includeThoughts": true, "thinkingBudget": budget}),
        );
    }
    if let Some(base) = &req.model.sampling_params {
        crate::api::apply_sampling_params(&mut generation, base);
    }
    if let Some(by_level) = &req.model.sampling_params_by_thinking_level
        && let Some(overrides) = by_level
            .get(req.thinking_level.as_str())
            .and_then(|v| v.as_object())
    {
        crate::api::apply_sampling_params(&mut generation, overrides);
    }
    if let Some(sampling) = &req.sampling_params {
        crate::api::apply_sampling_params(&mut generation, sampling);
    }
    body.insert("generationConfig".into(), Value::Object(generation));
    Value::Object(body)
}

fn map_finish_reason(reason: Option<&str>, has_tools: bool) -> StopReason {
    match reason {
        Some("MAX_TOKENS" | "max_tokens") => StopReason::Length,
        Some(
            "SAFETY"
            | "RECITATION"
            | "BLOCKLIST"
            | "PROHIBITED_CONTENT"
            | "SPII"
            | "IMAGE_SAFETY"
            | "IMAGE_PROHIBITED_CONTENT"
            | "IMAGE_RECITATION"
            | "MALFORMED_FUNCTION_CALL"
            | "UNEXPECTED_TOOL_CALL",
        ) => StopReason::Error,
        _ => {
            if has_tools {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }
        }
    }
}

pub async fn stream(
    req: StreamRequest,
    sink: EventSink,
) -> Result<AssistantMessage, ProviderError> {
    let api_key = req.api_key.clone().filter(|k| !k.is_empty());
    let base = req.model.base_url.trim_end_matches('/');
    let url = format!(
        "{base}/models/{}:streamGenerateContent?alt=sse",
        req.model.id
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
        && !has_header_ci(&headers, "x-goog-api-key")
    {
        headers.insert("x-goog-api-key".into(), key);
    }
    if !has_header_ci(&headers, "accept") {
        headers.insert("accept".into(), "text/event-stream".into());
    }
    let builder = client.post(&url).json(&body);
    let builder = apply_headers(builder, &headers);
    let response = send_request(builder, &req.signal, req.timeout_ms).await?;

    let mut message = AssistantMessage::empty(&req.model);
    message.thinking_level = Some(req.thinking_level);
    sink.send(AssistantStreamEvent::Start {
        partial: message.clone(),
    });

    let mut state = GoogleState {
        message,
        current_kind: None,
        tool_counter: 0,
        finish_reason: None,
    };

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("text/event-stream") {
        let signal = req.signal.clone();
        let idle = req.timeout_ms;
        let flow = consume_sse(response, &signal, idle, |event| {
            let data = event.data.trim();
            if data.is_empty() {
                return Ok(SseFlow::Continue);
            }
            let value = parse_data_json(data)?;
            process_google_value(&req, &mut state, &sink, &value)?;
            if state.finish_reason.is_some() {
                Ok(SseFlow::Stop)
            } else {
                Ok(SseFlow::Continue)
            }
        })
        .await?;
        if flow == SseFlow::Continue && state.finish_reason.is_none() {
            return Err(ProviderError::transport(
                "unexpected EOF before terminal SSE event",
            ));
        }
    } else {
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
        if let Some(arr) = value.as_array() {
            for item in arr {
                process_google_value(&req, &mut state, &sink, item)?;
            }
        } else {
            process_google_value(&req, &mut state, &sink, &value)?;
        }
    }

    state.close_open(&sink);
    let has_tools = state
        .message
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::ToolCall { .. }));
    state.message.stop_reason = map_finish_reason(state.finish_reason.as_deref(), has_tools);
    if state.message.stop_reason == StopReason::Error && state.message.error_message.is_none() {
        state.message.error_message = Some(format!(
            "Response blocked: {}",
            state.finish_reason.as_deref().unwrap_or("unknown")
        ));
    }
    state.message.timestamp = crate::types::now_ms();
    sink.send(AssistantStreamEvent::Done {
        reason: state.message.stop_reason,
        message: state.message.clone(),
    });
    Ok(state.message)
}

fn process_google_value(
    req: &StreamRequest,
    state: &mut GoogleState,
    sink: &EventSink,
    value: &Value,
) -> Result<(), ProviderError> {
    if let Some(err) = value.get("error").filter(|v| !v.is_null()) {
        return Err(super::provider_error_from_value(err, "Google stream error"));
    }
    if let Some(feedback) = value.get("promptFeedback")
        && let Some(reason) = feedback.get("blockReason").and_then(|v| v.as_str())
    {
        return Err(ProviderError::new(format!(
            "Google prompt blocked: {reason}"
        )));
    }
    if let Some(usage) = value.get("usageMetadata") {
        apply_usage(req, &mut state.message, usage);
    }
    if let Some(candidate) = value.pointer("/candidates/0") {
        if let Some(parts) = candidate
            .pointer("/content/parts")
            .and_then(|v| v.as_array())
        {
            for part in parts {
                if let Some(function_call) = part.get("functionCall") {
                    state.close_open(sink);
                    let name = function_call
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let args = function_call
                        .get("args")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let id = function_call
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            state.tool_counter += 1;
                            format!("call_{}_{}", name, state.tool_counter)
                        });
                    let idx = state.message.content.len();
                    state.message.content.push(ContentBlock::ToolCall {
                        id,
                        name,
                        arguments: args.clone(),
                        thought_signature: part
                            .get("thoughtSignature")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        namespace: None,
                    });
                    sink.send(AssistantStreamEvent::ToolcallStart {
                        content_index: idx,
                        partial: state.message.clone(),
                    });
                    sink.send(AssistantStreamEvent::ToolcallDelta {
                        content_index: idx,
                        delta: serde_json::to_string(&args).unwrap_or_default(),
                        partial: state.message.clone(),
                    });
                    sink.send(AssistantStreamEvent::ToolcallEnd {
                        content_index: idx,
                        partial: state.message.clone(),
                    });
                    continue;
                }
                if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                    let is_thought = part
                        .get("thought")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let sig = part
                        .get("thoughtSignature")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    state.append_text_or_thinking(text, is_thought, sig, sink);
                }
            }
        }
        if let Some(reason) = candidate.get("finishReason").and_then(|v| v.as_str()) {
            state.finish_reason = Some(reason.to_string());
        }
    }
    Ok(())
}

fn apply_usage(req: &StreamRequest, message: &mut AssistantMessage, usage: &Value) {
    let prompt = usage
        .get("promptTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cached = usage
        .get("cachedContentTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let candidates = usage
        .get("candidatesTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let thoughts = usage
        .get("thoughtsTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let total = usage
        .get("totalTokenCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(prompt + candidates + thoughts);
    let mut u = Usage {
        input: prompt.saturating_sub(cached),
        output: candidates + thoughts,
        cache_read: cached,
        reasoning: if thoughts > 0 { Some(thoughts) } else { None },
        total_tokens: total,
        ..Default::default()
    };
    u.recalc_cost(&req.model);
    message.usage = u;
}

struct GoogleState {
    message: AssistantMessage,
    current_kind: Option<(bool, usize)>, // (is_thinking, content index)
    tool_counter: u64,
    finish_reason: Option<String>,
}

impl GoogleState {
    fn close_open(&mut self, sink: &EventSink) {
        if let Some((is_thinking, idx)) = self.current_kind.take() {
            if is_thinking {
                if let Some(ContentBlock::Thinking { thinking, .. }) =
                    self.message.content.get(idx).cloned()
                {
                    sink.send(AssistantStreamEvent::ThinkingEnd {
                        content_index: idx,
                        content: thinking,
                        partial: self.message.clone(),
                    });
                }
            } else if let Some(ContentBlock::Text { text, .. }) =
                self.message.content.get(idx).cloned()
            {
                sink.send(AssistantStreamEvent::TextEnd {
                    content_index: idx,
                    content: text,
                    partial: self.message.clone(),
                });
            }
        }
    }

    fn append_text_or_thinking(
        &mut self,
        text: &str,
        is_thinking: bool,
        signature: Option<String>,
        sink: &EventSink,
    ) {
        if text.is_empty() {
            return;
        }
        if let Some((current_thinking, _)) = self.current_kind
            && current_thinking != is_thinking
        {
            self.close_open(sink);
        }
        if self.current_kind.is_none() {
            let idx = self.message.content.len();
            if is_thinking {
                self.message
                    .content
                    .push(ContentBlock::thinking(String::new()));
                self.current_kind = Some((true, idx));
                sink.send(AssistantStreamEvent::ThinkingStart {
                    content_index: idx,
                    partial: self.message.clone(),
                });
            } else {
                self.message.content.push(ContentBlock::text(""));
                self.current_kind = Some((false, idx));
                sink.send(AssistantStreamEvent::TextStart {
                    content_index: idx,
                    partial: self.message.clone(),
                });
            }
        }
        let idx = self.current_kind.unwrap().1;
        if is_thinking {
            if let Some(ContentBlock::Thinking {
                thinking,
                thinking_signature,
                ..
            }) = self.message.content.get_mut(idx)
            {
                thinking.push_str(text);
                if signature.is_some() {
                    *thinking_signature = signature;
                }
            }
            sink.send(AssistantStreamEvent::ThinkingDelta {
                content_index: idx,
                delta: text.to_string(),
                partial: self.message.clone(),
            });
        } else {
            if let Some(ContentBlock::Text {
                text: t,
                text_signature,
            }) = self.message.content.get_mut(idx)
            {
                t.push_str(text);
                if signature.is_some() {
                    *text_signature = signature;
                }
            }
            sink.send(AssistantStreamEvent::TextDelta {
                content_index: idx,
                delta: text.to_string(),
                partial: self.message.clone(),
            });
        }
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::*;
    use crate::types::{LlmMessage, Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn google_sse_events_are_emitted_before_stream_ends() {
        crate::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            socket
                .write_all(
                    b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"first\"}]}}]}\n\n",
                )
                .await
                .unwrap();
            socket.flush().await.unwrap();
            let _ = finish_rx.await;
            socket
                .write_all(
                    b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"second\"}]},\"finishReason\":\"STOP\"}]}\n\n",
                )
                .await
                .unwrap();
            let _ = socket.shutdown().await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "gemini-test",
            "name": "Gemini Test",
            "api": "google-generative-ai",
            "provider": "google",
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
        let mut saw_delta = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let event = tokio::time::timeout(remaining, rx.recv())
                .await
                .expect("timed out waiting for streaming event")
                .expect("event channel closed");
            if matches!(event, crate::types::AssistantStreamEvent::TextDelta { .. }) {
                saw_delta = true;
                break;
            }
        }
        assert!(
            saw_delta,
            "first SSE chunk must emit a TextDelta before stream end"
        );
        let _ = finish_tx.send(());
        let message = task.await.unwrap().unwrap();
        assert_eq!(message.text(), "firstsecond");
    }
    #[test]
    fn google_thinking_budget_uses_request_overrides() {
        let model: Model = serde_json::from_value(json!({
            "id": "gemini-test",
            "name": "Gemini Test",
            "api": "google-generative-ai",
            "provider": "google",
            "baseUrl": "http://127.0.0.1:1",
            "reasoning": true
        }))
        .unwrap();
        let mut req = StreamRequest::new(model, vec![]);
        req.thinking_level = ThinkingLevel::High;
        req.thinking_budgets.insert("high".into(), 12345);
        let body = build_body(&req);
        assert_eq!(
            body.pointer("/generationConfig/thinkingConfig/thinkingBudget"),
            Some(&json!(12345))
        );
        // Without request overrides the media defaults match settings defaults.
        req.thinking_budgets.clear();
        req.thinking_level = ThinkingLevel::Medium;
        let body = build_body(&req);
        assert_eq!(
            body.pointer("/generationConfig/thinkingConfig/thinkingBudget"),
            Some(&json!(8192))
        );
    }

    #[cfg(test)]
    mod thought_signature_tests {
        use super::*;
        use crate::types::{AssistantMessage, LlmMessage, ThinkingLevel};

        fn model() -> crate::types::Model {
            serde_json::from_value(json!({
                "id": "gemini-test",
                "name": "Gemini Test",
                "api": "google-generative-ai",
                "provider": "google",
                "baseUrl": "http://127.0.0.1:1",
                "reasoning": true
            }))
            .unwrap()
        }

        #[test]
        fn google_round_trips_thought_signatures() {
            let model = model();
            let mut assistant = AssistantMessage::empty(&model);
            assistant.content = vec![
                ContentBlock::Thinking {
                    thinking: "think".into(),
                    thinking_signature: Some("sig-think".into()),
                    redacted: None,
                },
                ContentBlock::Text {
                    text: "answer".into(),
                    text_signature: Some("sig-text".into()),
                },
                ContentBlock::ToolCall {
                    id: "call-1".into(),
                    name: "read".into(),
                    arguments: json!({"path": "a.txt"}),
                    thought_signature: Some("sig-call".into()),
                    namespace: None,
                },
            ];
            let req = StreamRequest::new(model, vec![LlmMessage::Assistant(assistant)]);
            let body = build_body(&req);
            let parts = body["contents"][0]["parts"].as_array().unwrap();
            assert_eq!(parts[0]["thoughtSignature"], "sig-think", "{parts:?}");
            assert_eq!(parts[1]["thoughtSignature"], "sig-text", "{parts:?}");
            assert_eq!(parts[2]["thoughtSignature"], "sig-call", "{parts:?}");
        }

        #[test]
        fn google_captures_text_and_tool_call_signatures_from_stream_parts() {
            let model = model();
            let req = StreamRequest::new(model, vec![]);
            let mut state = GoogleState {
                message: AssistantMessage::empty(&req.model),
                current_kind: None,
                tool_counter: 0,
                finish_reason: None,
            };
            let sink = EventSink::new(None);
            let value = json!({
                "candidates": [{
                    "content": {
                        "parts": [
                            {"text": "hello", "thoughtSignature": "sig-text"},
                            {"functionCall": {"name": "read", "args": {"path": "a.txt"}}, "thoughtSignature": "sig-call"}
                        ]
                    }
                }]
            });
            process_google_value(&req, &mut state, &sink, &value).unwrap();
            match &state.message.content[0] {
                ContentBlock::Text {
                    text,
                    text_signature,
                } => {
                    assert_eq!(text, "hello");
                    assert_eq!(text_signature.as_deref(), Some("sig-text"));
                }
                other => panic!("expected text block, got {other:?}"),
            }
            match &state.message.content[1] {
                ContentBlock::ToolCall {
                    name,
                    thought_signature,
                    ..
                } => {
                    assert_eq!(name, "read");
                    assert_eq!(thought_signature.as_deref(), Some("sig-call"));
                }
                other => panic!("expected tool call, got {other:?}"),
            }
            let _ = ThinkingLevel::Off;
        }
    }
}

#[cfg(test)]
mod finish_error_tests {
    use super::*;
    use crate::types::{Model, ThinkingLevel};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn safety_finish_reason_sets_error_message() {
        crate::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = "data: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\n";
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
            "id": "gemini-test",
            "name": "Gemini Test",
            "api": "google-generative-ai",
            "provider": "google",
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
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.stop_reason, StopReason::Error);
        assert!(
            message
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("SAFETY")),
            "{:?}",
            message.error_message
        );
    }
}

#[cfg(test)]
mod header_auth_tests {
    use super::*;
    use crate::types::{LlmMessage, Model, ThinkingLevel};
    use std::sync::Arc;

    #[tokio::test]
    async fn non_google_auth_header_is_accepted_for_google() {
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
            let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "gemini-test",
            "name": "Gemini Test",
            "api": "google-generative-ai",
            "provider": "google",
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
            .insert("authorization".into(), "Bearer oauth-header".into());
        let message = stream(req, EventSink::new(None)).await.unwrap();
        assert_eq!(message.text(), "ok");
        let headers = captured.lock().unwrap().to_lowercase();
        assert!(
            headers.contains("authorization: bearer oauth-header"),
            "{headers}"
        );
        assert!(!headers.contains("x-goog-api-key:"), "{headers}");
    }
}

#[cfg(test)]
mod sampling_param_tests {
    use super::*;
    use crate::types::{LlmMessage, MessageContent, Model, ThinkingLevel};

    #[test]
    fn google_applies_level_and_request_sampling_params_safely() {
        let model: Model = serde_json::from_value(json!({
            "id": "gemini-test",
            "name": "Gemini Test",
            "api": "google-generative-ai",
            "provider": "google",
            "baseUrl": "http://127.0.0.1:1",
            "reasoning": true,
            "maxTokens": 4096,
            "samplingParams": {
                "temperature": 0.5,
                "maxOutputTokens": 1,
                "thinkingConfig": {"thinkingBudget": 1},
                "stream": false
            },
            "samplingParamsByThinkingLevel": {
                "high": {"temperature": 0.2}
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
        req.sampling_params = Some(
            serde_json::from_value(json!({"temperature": 0.7, "maxOutputTokens": 2})).unwrap(),
        );
        let body = build_body(&req);
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 4096);
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            16_384
        );
        assert_eq!(body["generationConfig"]["temperature"], 0.7);
        assert!(body.get("stream").is_none());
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
            let body = "data: {\"error\":null,\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let model: Model = serde_json::from_value(json!({
            "id": "gemini-test",
            "name": "Gemini Test",
            "api": "google-generative-ai",
            "provider": "google",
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
mod safety_finish_reason_tests {
    use super::*;

    #[test]
    fn safety_and_malformed_tool_finish_reasons_map_to_error() {
        for reason in [
            "IMAGE_SAFETY",
            "IMAGE_PROHIBITED_CONTENT",
            "IMAGE_RECITATION",
            "MALFORMED_FUNCTION_CALL",
            "UNEXPECTED_TOOL_CALL",
            "SAFETY",
        ] {
            assert_eq!(
                map_finish_reason(Some(reason), false),
                StopReason::Error,
                "{reason}"
            );
        }
    }
}
