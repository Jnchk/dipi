pub mod anthropic;
pub mod google;
pub mod openai_completions;
pub mod openai_responses;
pub mod sse;

use crate::errors::ProviderError;
use crate::types::CancelToken;
use crate::types::{
    AssistantMessage, AssistantStreamEvent, LlmMessage, Model, ThinkingLevel, ToolDefinition,
};
use serde_json::Value;
use std::collections::BTreeMap;
use tokio::sync::mpsc::UnboundedSender;

static SHARED_HTTP_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();

/// Shared HTTP client for provider requests so connection pools and TLS sessions
/// are reused across turns.
pub fn shared_http_client() -> reqwest::Client {
    SHARED_HTTP_CLIENT
        .get_or_init(|| {
            crate::install_crypto_provider();
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

#[derive(Debug, Clone)]
pub struct StreamRequest {
    pub model: Model,
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<ToolDefinition>,
    pub thinking_level: ThinkingLevel,
    pub thinking_budgets: BTreeMap<String, u64>,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub timeout_ms: Option<u64>,
    pub max_tokens: Option<u64>,
    pub sampling_params: Option<serde_json::Map<String, Value>>,
    pub session_id: Option<String>,
    pub signal: CancelToken,
}

impl StreamRequest {
    pub fn new(model: Model, messages: Vec<LlmMessage>) -> Self {
        Self {
            model,
            messages,
            tools: Vec::new(),
            thinking_level: ThinkingLevel::Off,
            thinking_budgets: BTreeMap::new(),
            api_key: None,
            headers: BTreeMap::new(),
            timeout_ms: Some(300_000),
            max_tokens: None,
            sampling_params: None,
            session_id: None,
            signal: CancelToken::new(),
        }
    }
    pub fn effective_max_tokens(&self) -> u64 {
        self.max_tokens
            .unwrap_or(self.model.max_tokens)
            .min(self.model.max_tokens.max(1))
    }
}

#[derive(Clone, Default)]
pub struct EventSink {
    tx: Option<UnboundedSender<AssistantStreamEvent>>,
}

impl EventSink {
    pub fn new(tx: Option<UnboundedSender<AssistantStreamEvent>>) -> Self {
        Self { tx }
    }
    pub fn send(&self, event: AssistantStreamEvent) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(event);
        }
    }
}

/// Dispatch a streaming request by `model.api`. Provider errors are normalized into an
/// `AssistantMessage` with `stopReason: error` / `aborted` so callers share one contract.
pub async fn stream_model(req: StreamRequest, sink: EventSink) -> AssistantMessage {
    crate::install_crypto_provider();
    let api = req.model.api.clone();
    let requested_thinking = req.thinking_level;
    let result = match api.as_str() {
        "openai-completions" => openai_completions::stream(req.clone(), sink.clone()).await,
        "anthropic-messages" => anthropic::stream(req.clone(), sink.clone()).await,
        "google-generative-ai" | "google-vertex" => google::stream(req.clone(), sink.clone()).await,
        "openai-responses" | "azure-openai-responses" => {
            openai_responses::stream(req.clone(), sink.clone()).await
        }
        other => Err(ProviderError::new(format!(
            "Unsupported API type \"{other}\" for provider \"{}\"",
            req.model.provider
        ))),
    };
    match result {
        Ok(message) => message,
        Err(err) => {
            let retryable = err.retryable;
            let retry_after_ms = err.retry_after_ms;
            let mut message = if err.aborted {
                let mut m = AssistantMessage::empty(&req.model);
                m.stop_reason = crate::types::StopReason::Aborted;
                m.error_message = Some("Request was aborted".into());
                m
            } else {
                AssistantMessage::error(&req.model, crate::redact::redact_sensitive(&err.message))
            };
            message.retryable = retryable;
            message.retry_after_ms = retry_after_ms;
            message.thinking_level = Some(requested_thinking);
            sink.send(AssistantStreamEvent::Error {
                reason: if message.stop_reason == crate::types::StopReason::Aborted {
                    "aborted".into()
                } else {
                    "error".into()
                },
                error: message.clone(),
            });
            message
        }
    }
}

pub async fn send_request(
    builder: reqwest::RequestBuilder,
    signal: &CancelToken,
    timeout_ms: Option<u64>,
) -> Result<reqwest::Response, ProviderError> {
    let work = async {
        let fut = builder.send();
        if let Some(ms) = timeout_ms.filter(|ms| *ms > 0) {
            match tokio::time::timeout(std::time::Duration::from_millis(ms), fut).await {
                Ok(res) => res.map_err(|e| ProviderError::from_reqwest("Request failed", e)),
                Err(_) => Err(ProviderError::transport(format!(
                    "Request timed out after {ms}ms"
                ))),
            }
        } else {
            fut.await
                .map_err(|e| ProviderError::from_reqwest("Request failed", e))
        }
    };
    let cancel = signal.cancelled();
    futures_util::pin_mut!(work);
    futures_util::pin_mut!(cancel);
    let result = match futures_util::future::select(work, cancel).await {
        futures_util::future::Either::Left((res, _)) => res?,
        futures_util::future::Either::Right((_, _)) => return Err(ProviderError::aborted()),
    };

    let status = result.status();
    if !status.is_success() {
        let headers = result.headers().clone();
        let body = match read_response_text_limited(
            result,
            signal,
            timeout_ms,
            "Reading error response",
            MAX_ERROR_BODY_BYTES,
        )
        .await
        {
            Ok(body) => body,
            Err(err) if err.aborted => return Err(err),
            Err(_) => String::new(),
        };
        let msg = sse::error_body_snippet(&body);
        return Err(ProviderError::status(
            status.as_u16(),
            msg,
            sse::header_retry_after(&headers),
        ));
    }
    Ok(result)
}

const MAX_PROVIDER_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

async fn collect_bounded_body(
    mut response: reqwest::Response,
    context: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, ProviderError> {
    let mut body = Vec::new();
    loop {
        let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| ProviderError::from_reqwest(context, e))?
        else {
            break;
        };
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ProviderError::new(format!(
                "{context}: response body exceeds maximum size of {max_bytes} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Read a complete response body with the request timeout and abort token applied.
pub async fn read_response_bytes(
    response: reqwest::Response,
    signal: &CancelToken,
    timeout_ms: Option<u64>,
    context: &str,
) -> Result<Vec<u8>, ProviderError> {
    read_response_bytes_limited(
        response,
        signal,
        timeout_ms,
        context,
        MAX_PROVIDER_RESPONSE_BYTES,
    )
    .await
}

async fn read_response_bytes_limited(
    response: reqwest::Response,
    signal: &CancelToken,
    timeout_ms: Option<u64>,
    context: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, ProviderError> {
    let work = async {
        let fut = collect_bounded_body(response, context, max_bytes);
        if let Some(ms) = timeout_ms.filter(|ms| *ms > 0) {
            match tokio::time::timeout(std::time::Duration::from_millis(ms), fut).await {
                Ok(res) => res,
                Err(_) => Err(ProviderError::transport(format!(
                    "{context} timed out after {ms}ms"
                ))),
            }
        } else {
            fut.await
        }
    };
    let cancel = signal.cancelled();
    futures_util::pin_mut!(work);
    futures_util::pin_mut!(cancel);
    match futures_util::future::select(work, cancel).await {
        futures_util::future::Either::Left((res, _)) => res,
        futures_util::future::Either::Right((_, _)) => Err(ProviderError::aborted()),
    }
}

/// Read a response body as lossy UTF-8 with the configured timeout and abort token.
pub async fn read_response_text(
    response: reqwest::Response,
    signal: &CancelToken,
    timeout_ms: Option<u64>,
    context: &str,
) -> Result<String, ProviderError> {
    let bytes = read_response_bytes(response, signal, timeout_ms, context).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn read_response_text_limited(
    response: reqwest::Response,
    signal: &CancelToken,
    timeout_ms: Option<u64>,
    context: &str,
    max_bytes: usize,
) -> Result<String, ProviderError> {
    let bytes =
        read_response_bytes_limited(response, signal, timeout_ms, context, max_bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn retryable_stream_label(label: &str) -> Option<bool> {
    let lower = label.to_ascii_lowercase();
    if let Ok(code) = lower.parse::<u16>() {
        return Some(matches!(code, 408 | 409 | 425 | 429 | 500..=599));
    }
    for permanent in [
        "invalid",
        "authentication",
        "permission",
        "not_found",
        "not found",
        "failed_precondition",
        "bad_request",
        "validation",
        "unsupported",
        "content_filter",
        "safety",
        "refusal",
        "cancelled",
        "canceled",
        "forbidden",
        "unauthenticated",
        "request_too_large",
        "failed_precondition",
    ] {
        if lower.contains(permanent) {
            return Some(false);
        }
    }
    for retryable in [
        "rate_limit",
        "rate limit",
        "too_many_requests",
        "too many requests",
        "overloaded",
        "overload",
        "api_error",
        "server_error",
        "internal",
        "unavailable",
        "deadline_exceeded",
        "resource_exhausted",
        "timeout",
        "retry",
        "temporarily",
    ] {
        if lower.contains(retryable) {
            return Some(true);
        }
    }
    None
}

/// Build a provider error from a structured stream error payload, honoring
/// explicit type/code/status retryability instead of always retrying.
pub(crate) fn provider_error_from_value(error: &Value, fallback: &str) -> ProviderError {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .unwrap_or(fallback)
        .to_string();
    let mut err = ProviderError::new(message);
    let mut explicit: Option<bool> = None;
    for key in ["type", "code", "status"] {
        let Some(value) = error.get(key) else {
            continue;
        };
        let classified = if let Some(code) = value.as_u64() {
            if (400..=599).contains(&code) {
                err.status = Some(code as u16);
            }
            retryable_stream_label(&code.to_string())
        } else if let Some(label) = value.as_str() {
            retryable_stream_label(label)
        } else {
            None
        };
        if let Some(retryable) = classified {
            explicit = Some(match (explicit, retryable) {
                // Permanent explicit metadata always wins over a retryable
                // label (e.g. type "api_error" with status/code 401).
                (Some(false), _) | (_, false) => false,
                _ => true,
            });
        }
    }
    if let Some(retryable) = explicit {
        err.retryable = retryable;
    }
    err
}

pub fn apply_headers(
    mut builder: reqwest::RequestBuilder,
    headers: &BTreeMap<String, String>,
) -> reqwest::RequestBuilder {
    for (k, v) in headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    builder
}

fn url_host(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
}

fn is_opencode_target(model: &Model) -> bool {
    model.provider == "opencode"
        || model.provider == "opencode-go"
        || url_host(&model.base_url).as_deref() == Some("opencode.ai")
}

fn is_openrouter_target(model: &Model) -> bool {
    model.provider == "openrouter" || url_host(&model.base_url).as_deref() == Some("openrouter.ai")
}

fn is_nvidia_target(model: &Model) -> bool {
    model.provider == "nvidia"
        || url_host(&model.base_url).as_deref() == Some("integrate.api.nvidia.com")
}

fn merge_case_insensitive(base: &mut BTreeMap<String, String>, key: &str, value: &str) {
    base.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
    base.insert(key.to_string(), value.to_string());
}

pub fn identity_headers(model: &Model) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    let user_agent = format!(
        "dipi/{} ({}; rust; {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    headers.insert("User-Agent".into(), user_agent);
    if is_openrouter_target(model) {
        headers.insert(
            "HTTP-Referer".into(),
            "https://github.com/Jnchk/dipi".into(),
        );
        headers.insert("X-OpenRouter-Title".into(), "dipi".into());
        headers.insert("X-OpenRouter-Categories".into(), "cli-agent".into());
    }
    if is_nvidia_target(model) {
        headers.insert("X-BILLING-INVOKE-ORIGIN".into(), "dipi".into());
    }
    if is_opencode_target(model) {
        headers.insert("x-opencode-client".into(), "dipi".into());
    }
    headers
}

/// Assemble provider request headers in precedence order:
/// identity headers -> OpenCode session header -> API session affinity -> configured/caller headers.
pub fn request_headers(
    model: &Model,
    session_id: Option<&str>,
    custom_headers: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut headers = identity_headers(model);
    // OpenCode requires its session routing header for built-in and custom endpoints hosted on opencode.ai.
    if let Some(sid) = session_id.filter(|s| !s.is_empty())
        && is_opencode_target(model)
    {
        merge_case_insensitive(&mut headers, "x-opencode-session", sid);
    }
    if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
        match model.api.as_str() {
            "openai-completions" => {
                let openrouter = is_openrouter_target(model);
                let send = model
                    .compat_bool("sendSessionAffinityHeaders")
                    .unwrap_or(openrouter);
                let format = model
                    .compat_str("sessionAffinityFormat")
                    .unwrap_or_else(|| {
                        if openrouter {
                            "openrouter".into()
                        } else {
                            "openai".into()
                        }
                    });
                if send {
                    if format == "openrouter" {
                        merge_case_insensitive(&mut headers, "x-session-id", sid);
                    } else {
                        if format == "openai" {
                            merge_case_insensitive(&mut headers, "session_id", sid);
                        }
                        merge_case_insensitive(&mut headers, "x-client-request-id", sid);
                        merge_case_insensitive(&mut headers, "x-session-affinity", sid);
                    }
                }
            }
            "openai-responses" | "azure-openai-responses" => {
                let openrouter = is_openrouter_target(model);
                let send = model
                    .compat_bool("sendSessionAffinityHeaders")
                    .unwrap_or(openrouter);
                let format = model
                    .compat_str("sessionAffinityFormat")
                    .unwrap_or_else(|| {
                        if openrouter {
                            "openrouter".into()
                        } else {
                            "openai".into()
                        }
                    });
                if send {
                    if format == "openrouter" {
                        merge_case_insensitive(&mut headers, "x-session-id", sid);
                    } else {
                        if format == "openai" {
                            merge_case_insensitive(&mut headers, "session-id", sid);
                        }
                        merge_case_insensitive(&mut headers, "x-client-request-id", sid);
                    }
                }
            }
            "anthropic-messages" => {
                let openrouter = is_openrouter_target(model);
                let send = model
                    .compat_bool("sendSessionAffinityHeaders")
                    .unwrap_or(openrouter);
                let format = model
                    .compat_str("sessionAffinityFormat")
                    .unwrap_or_else(|| {
                        if openrouter {
                            "openrouter".into()
                        } else {
                            "openai".into()
                        }
                    });
                if send {
                    let header = if format == "openrouter" {
                        "x-session-id"
                    } else {
                        "x-session-affinity"
                    };
                    merge_case_insensitive(&mut headers, header, sid);
                }
            }
            _ => {}
        }
    }
    for (k, v) in custom_headers {
        merge_case_insensitive(&mut headers, k, v);
    }
    headers
}

pub(crate) fn close_open_stream_blocks(
    message: &crate::types::AssistantMessage,
    open_text: &mut Option<usize>,
    open_thinking: &mut Option<usize>,
    sink: &EventSink,
) {
    if let Some(idx) = open_text.take()
        && let Some(crate::types::ContentBlock::Text { text, .. }) =
            message.content.get(idx).cloned()
    {
        sink.send(crate::types::AssistantStreamEvent::TextEnd {
            content_index: idx,
            content: text,
            partial: message.clone(),
        });
    }
    if let Some(idx) = open_thinking.take()
        && let Some(crate::types::ContentBlock::Thinking { thinking, .. }) =
            message.content.get(idx).cloned()
    {
        sink.send(crate::types::AssistantStreamEvent::ThinkingEnd {
            content_index: idx,
            content: thinking,
            partial: message.clone(),
        });
    }
}

pub fn has_header_ci(headers: &BTreeMap<String, String>, name: &str) -> bool {
    headers.keys().any(|k| k.eq_ignore_ascii_case(name))
}

/// Whether the merged request headers already carry provider authentication.
/// Matches the auth header names accepted by `ModelRegistry`.
pub(crate) fn has_auth_header(headers: &BTreeMap<String, String>) -> bool {
    ["authorization", "x-api-key", "x-goog-api-key", "api-key"]
        .iter()
        .any(|name| has_header_ci(headers, name))
}

const RESERVED_SAMPLING_KEYS: &[&str] = &[
    "model",
    "messages",
    "input",
    "instructions",
    "stream",
    "stream_options",
    "store",
    "tools",
    "tool_choice",
    "functions",
    "function_call",
    "system",
    "systemInstruction",
    "contents",
    "generationConfig",
    "thinking",
    "reasoning",
    "reasoning_effort",
    "enable_thinking",
    "thinkingConfig",
    "max_tokens",
    "max_completion_tokens",
    "max_output_tokens",
    "maxOutputTokens",
];

/// Apply user/model sampling parameters without letting them overwrite
/// protocol-critical request fields (model, messages/input, tools, streaming,
/// token limits, or thinking/reasoning controls).
pub(crate) fn apply_sampling_params(
    target: &mut serde_json::Map<String, Value>,
    params: &serde_json::Map<String, Value>,
) {
    for (key, value) in params {
        if RESERVED_SAMPLING_KEYS.contains(&key.as_str()) {
            continue;
        }
        target.insert(key.clone(), value.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Model, ModelCost, ThinkingLevel};
    use serde_json::json;

    fn custom_model(provider: &str, base_url: &str, api: &str) -> Model {
        Model {
            id: "test-model".into(),
            name: "Test".into(),
            api: api.into(),
            provider: provider.into(),
            base_url: base_url.into(),
            reasoning: true,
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
        }
    }

    #[test]
    fn opencode_session_and_identity_headers() {
        let model = custom_model(
            "custom opencode",
            "https://opencode.ai/inference/go/openai/v1",
            "openai-completions",
        );
        let headers = request_headers(&model, Some("session-123"), &BTreeMap::new());
        assert_eq!(
            headers.get("x-opencode-session").map(String::as_str),
            Some("session-123")
        );
        assert_eq!(
            headers.get("x-opencode-client").map(String::as_str),
            Some("dipi")
        );
        assert!(
            headers
                .get("User-Agent")
                .is_some_and(|u| u.starts_with("dipi/"))
        );
        // Custom configured header wins case-insensitively.
        let custom = BTreeMap::from([("X-OpenCode-Session".to_string(), "configured".to_string())]);
        let headers = request_headers(&model, Some("session-123"), &custom);
        assert_eq!(
            headers.get("X-OpenCode-Session").map(String::as_str),
            Some("configured")
        );
        assert_eq!(headers.get("x-opencode-session"), None);
        // No session id -> no fabricated header.
        let headers = request_headers(&model, None, &BTreeMap::new());
        assert!(
            !headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("x-opencode-session"))
        );
        // OpenRouter affinity defaults.
        let or = custom_model(
            "custom-router",
            "https://openrouter.ai/api/v1",
            "openai-completions",
        );
        let headers = request_headers(&or, Some("s1"), &BTreeMap::new());
        assert_eq!(headers.get("x-session-id").map(String::as_str), Some("s1"));
        assert_eq!(
            headers.get("HTTP-Referer").map(String::as_str),
            Some("https://github.com/Jnchk/dipi")
        );
    }

    #[test]
    fn openai_responses_affinity_headers_respect_compat() {
        use serde_json::json;
        let mut model = custom_model("custom", "https://api.openai.com/v1", "openai-responses");
        let headers = request_headers(&model, Some("s1"), &BTreeMap::new());
        assert!(!headers.keys().any(|k| k.eq_ignore_ascii_case("session-id")));
        assert!(
            !headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("x-client-request-id"))
        );

        model.compat = Some(json!({"sendSessionAffinityHeaders": true}));
        let headers = request_headers(&model, Some("s1"), &BTreeMap::new());
        assert_eq!(headers.get("session-id").map(String::as_str), Some("s1"));
        assert_eq!(
            headers.get("x-client-request-id").map(String::as_str),
            Some("s1")
        );

        model.compat = Some(json!({
            "sendSessionAffinityHeaders": true,
            "sessionAffinityFormat": "openrouter"
        }));
        let headers = request_headers(&model, Some("s1"), &BTreeMap::new());
        assert_eq!(headers.get("x-session-id").map(String::as_str), Some("s1"));
        assert!(
            !headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("x-client-request-id"))
        );

        let or = custom_model(
            "custom-router",
            "https://openrouter.ai/api/v1",
            "openai-responses",
        );
        let headers = request_headers(&or, Some("s2"), &BTreeMap::new());
        assert_eq!(headers.get("x-session-id").map(String::as_str), Some("s2"));
    }

    #[test]
    fn permanent_status_overrides_retryable_type_label() {
        let err = provider_error_from_value(
            &json!({
                "message": "invalid request timeout",
                "type": "api_error",
                "status": 401
            }),
            "fallback",
        );
        assert!(!err.retryable, "{err:?}");
        assert_eq!(err.status, Some(401));
    }

    #[test]
    fn thinking_clamp_matches_expected() {
        let mut model = custom_model("mock", "http://localhost", "openai-completions");
        let mut map = BTreeMap::new();
        for level in ["off", "minimal", "medium", "xhigh"] {
            map.insert(level.to_string(), None);
        }
        map.insert("low".into(), Some("low".into()));
        map.insert("high".into(), Some("high".into()));
        map.insert("max".into(), Some("max".into()));
        model.thinking_level_map = Some(map);
        let supported = ThinkingLevel::supported_for(true, model.thinking_level_map.as_ref());
        assert_eq!(
            supported,
            vec![ThinkingLevel::Low, ThinkingLevel::High, ThinkingLevel::Max]
        );
        assert_eq!(
            model.clamp_thinking(ThinkingLevel::Medium),
            ThinkingLevel::High
        );
        assert_eq!(
            model.clamp_thinking(ThinkingLevel::Minimal),
            ThinkingLevel::Low
        );
        assert_eq!(model.clamp_thinking(ThinkingLevel::Max), ThinkingLevel::Max);
    }
    async fn stalled_body_server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{")
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn abort_during_error_body_read_returns_aborted_not_http_status() {
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
            let _ = tokio::io::AsyncWriteExt::write_all(
                &mut socket,
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{",
            )
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });
        let client = reqwest::Client::new();
        let builder = client.get(format!("http://{addr}/"));
        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            cancel_clone.cancel();
        });
        let err = send_request(builder, &cancel, Some(5_000))
            .await
            .unwrap_err();
        assert!(err.aborted, "{}", err.message);
    }

    #[tokio::test]
    async fn shared_client_does_not_follow_cross_host_redirects() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        crate::install_crypto_provider();
        let redirected_hits = Arc::new(AtomicUsize::new(0));
        let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let hits = redirected_hits.clone();
        let target_task = tokio::spawn(async move {
            if let Ok((mut socket, _)) = target_listener.accept().await {
                hits.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await;
            }
        });
        let source_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source_addr = source_listener.local_addr().unwrap();
        let source_task = tokio::spawn(async move {
            let (mut socket, _) = source_listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target_addr}/steal\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let client = shared_http_client();
        let response = client
            .post(format!("http://{source_addr}/send"))
            .header("x-api-key", "secret-key")
            .body("sensitive prompt body")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 307);
        source_task.await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            redirected_hits.load(Ordering::SeqCst),
            0,
            "redirect target must not receive the request"
        );
        target_task.abort();
    }

    #[tokio::test]
    async fn bounded_body_reads_reject_oversized_responses() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = "x".repeat(256);
        let body_len = body.len();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n"
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(body.as_bytes()).await;
        });
        let client = shared_http_client();
        let response = client.get(format!("http://{addr}/")).send().await.unwrap();
        let err = read_response_bytes_limited(
            response,
            &CancelToken::new(),
            Some(5_000),
            "test body",
            64,
        )
        .await
        .unwrap_err();
        assert!(
            err.message.contains("exceeds maximum size"),
            "{}",
            err.message
        );
        assert!(!err.retryable);
        let _ = server.await;
    }

    #[test]
    fn error_body_snippet_truncates_long_json_messages() {
        use crate::api::sse::error_body_snippet;
        let msg = "z".repeat(2000);
        let snippet = error_body_snippet(&format!("{{\"error\":{{\"message\":\"{msg}\"}}}}"));
        assert!(snippet.len() <= 503, "{}", snippet.len());
        assert!(snippet.ends_with("..."), "{snippet}");
        assert!(error_body_snippet("plain error").len() <= 500);
    }

    #[test]
    fn structured_stream_errors_classify_explicit_retryability() {
        let permanent = provider_error_from_value(
            &json!({"type":"invalid_request_error","message":"max_tokens too large"}),
            "fallback",
        );
        assert!(!permanent.retryable, "{permanent:?}");
        let auth = provider_error_from_value(
            &json!({"status":"UNAUTHENTICATED","message":"bad key"}),
            "fallback",
        );
        assert!(!auth.retryable);
        let rate = provider_error_from_value(
            &json!({"type":"rate_limit_error","message":"slow down"}),
            "fallback",
        );
        assert!(rate.retryable);
        let google = provider_error_from_value(
            &json!({"code":503,"status":"UNAVAILABLE","message":"try later"}),
            "fallback",
        );
        assert!(google.retryable);
        assert_eq!(google.status, Some(503));
        let invalid =
            provider_error_from_value(&json!({"code":400,"message":"bad request"}), "fallback");
        assert!(!invalid.retryable);
    }

    #[tokio::test]
    async fn stream_model_redacts_secrets_in_provider_errors() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        crate::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = "sk-1234567890abcdef1234567890abcdef";
        let body = format!(
            "{{\"error\":{{\"message\":\"Incorrect API key provided: {secret}\",\"type\":\"invalid_request_error\"}}}}"
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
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
        req.api_key = Some("sk-ant-secret".into());
        let message = stream_model(req, EventSink::new(None)).await;
        let err = message.error_message.unwrap_or_default();
        assert!(!err.contains(secret), "{err}");
        assert!(err.contains("<redacted>"), "{err}");
        assert!(!message.retryable);
    }

    #[tokio::test]
    async fn response_body_reads_honor_timeout_and_cancel() {
        crate::install_crypto_provider();
        let client = reqwest::Client::new();
        let url = stalled_body_server().await;
        let response = client.get(&url).send().await.unwrap();
        let started = std::time::Instant::now();
        let err = read_response_text(response, &CancelToken::new(), Some(80), "test body")
            .await
            .unwrap_err();
        assert!(err.message.contains("timed out"), "{}", err.message);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));

        let url = stalled_body_server().await;
        let response = client.get(&url).send().await.unwrap();
        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            cancel_clone.cancel();
        });
        let err = read_response_text(response, &cancel, Some(5_000), "test body")
            .await
            .unwrap_err();
        assert!(err.aborted, "{}", err.message);
    }
}

#[cfg(test)]
mod reserved_sampling_key_tests {
    use super::*;

    #[test]
    fn sampling_params_cannot_override_reasoning_controls() {
        let mut target = serde_json::Map::from_iter([
            ("reasoning_effort".to_string(), serde_json::json!("medium")),
            ("enable_thinking".to_string(), serde_json::json!(true)),
            ("temperature".to_string(), serde_json::json!(0.1)),
        ]);
        let params = serde_json::Map::from_iter([
            ("reasoning_effort".to_string(), serde_json::json!("none")),
            ("enable_thinking".to_string(), serde_json::json!(false)),
            ("temperature".to_string(), serde_json::json!(0.9)),
        ]);
        apply_sampling_params(&mut target, &params);
        assert_eq!(target["reasoning_effort"], "medium");
        assert_eq!(target["enable_thinking"], true);
        assert_eq!(target["temperature"], 0.9);
    }
}

#[cfg(test)]
mod eleventh_auth_route_tests {
    use super::*;
    use crate::types::{LlmMessage, MessageContent, Model, ModelCost, ThinkingLevel};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn custom_model(api: &str, base_url: &str) -> Model {
        Model {
            id: "test-model".into(),
            name: "Test".into(),
            api: api.into(),
            provider: "mock".into(),
            base_url: base_url.into(),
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
        }
    }

    #[test]
    fn anthropic_openrouter_affinity_defaults_to_x_session_id() {
        let mut model = custom_model("anthropic-messages", "https://openrouter.ai/api/v1");
        model.reasoning = true;
        let headers = request_headers(&model, Some("s1"), &BTreeMap::new());
        assert_eq!(headers.get("x-session-id").map(String::as_str), Some("s1"));
        assert!(
            !headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("x-session-affinity"))
        );

        model.compat = Some(serde_json::json!({"sessionAffinityFormat": "openai"}));
        let headers = request_headers(&model, Some("s1"), &BTreeMap::new());
        assert_eq!(
            headers.get("x-session-affinity").map(String::as_str),
            Some("s1")
        );
    }

    #[tokio::test]
    async fn configured_auth_header_suppresses_generated_openai_auth() {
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
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let mut req = StreamRequest::new(
            custom_model("openai-completions", &format!("http://{addr}")),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("env-key".into());
        req.headers
            .insert("x-api-key".into(), "configured-key".into());
        req.thinking_level = ThinkingLevel::Off;
        openai_completions::stream(req, EventSink::new(None))
            .await
            .unwrap();
        let text = captured.lock().unwrap().to_lowercase();
        assert!(text.contains("x-api-key: configured-key"), "{text}");
        assert!(!text.contains("authorization:"), "{text}");
    }

    #[tokio::test]
    async fn configured_google_auth_header_suppresses_generated_key() {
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
            let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let mut req = StreamRequest::new(
            custom_model("google-generative-ai", &format!("http://{addr}")),
            vec![LlmMessage::User {
                content: MessageContent::Text("hi".into()),
                timestamp: 0,
            }],
        );
        req.api_key = Some("env-key".into());
        req.headers
            .insert("authorization".into(), "Bearer oauth".into());
        req.thinking_level = ThinkingLevel::Off;
        google::stream(req, EventSink::new(None)).await.unwrap();
        let text = captured.lock().unwrap().to_lowercase();
        assert!(text.contains("authorization: bearer oauth"), "{text}");
        assert!(!text.contains("x-goog-api-key:"), "{text}");
    }
}
