use std::fmt;

#[derive(Debug, Clone)]
pub struct ProviderError {
    pub message: String,
    pub status: Option<u16>,
    pub retryable: bool,
    pub retry_after_ms: Option<u64>,
    pub aborted: bool,
}

impl ProviderError {
    pub fn new(message: impl Into<String>) -> Self {
        let message = message.into();
        let retryable = looks_retryable(&message);
        Self {
            message,
            status: None,
            retryable,
            retry_after_ms: None,
            aborted: false,
        }
    }
    /// Transport/network-layer failure: always retryable unless explicitly marked
    /// otherwise by the caller.
    pub fn transport(message: impl Into<String>) -> Self {
        let mut err = Self::new(message);
        err.retryable = true;
        err
    }
    /// Normalize a reqwest failure, preserving the underlying cause chain and
    /// classifying it as retryable unless it is a builder/redirect configuration error.
    pub fn from_reqwest(context: &str, err: reqwest::Error) -> Self {
        let mut message = if context.is_empty() {
            format!("{err}")
        } else {
            format!("{context}: {err}")
        };
        let mut source: Option<&(dyn std::error::Error + 'static)> =
            std::error::Error::source(&err);
        let mut depth = 0usize;
        while let Some(cause) = source {
            let detail = cause.to_string();
            if !detail.is_empty() && !message.contains(&detail) {
                message.push_str(": ");
                message.push_str(&detail);
            }
            source = cause.source();
            depth += 1;
            if depth >= 5 {
                break;
            }
        }
        let mut out = Self::new(message);
        out.retryable = !(err.is_builder() || err.is_redirect());
        out
    }
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }
    pub fn status(status: u16, message: impl Into<String>, retry_after_ms: Option<u64>) -> Self {
        Self {
            message: format!("HTTP {status}: {}", message.into()),
            status: Some(status),
            retryable: matches!(status, 408 | 409 | 425 | 429 | 500..=599),
            retry_after_ms,
            aborted: false,
        }
    }
    pub fn aborted() -> Self {
        Self {
            message: "Request was aborted".into(),
            status: None,
            retryable: false,
            retry_after_ms: None,
            aborted: true,
        }
    }
}

pub fn looks_retryable(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        // HTTP statuses commonly emitted as transport/gateway errors.
        "429",
        "408",
        "409",
        "425",
        "500",
        "502",
        "503",
        "504",
        "529",
        "http 5",
        // Explicit provider/service transient phrases.
        "overloaded",
        "rate limit",
        "too many requests",
        "too early",
        "temporarily unavailable",
        "service unavailable",
        "unavailable",
        "internal error",
        "internal server error",
        "bad gateway",
        "gateway timeout",
        "server error",
        "try again",
        "retry later",
        // Network/transport failures (including reqwest's generic display).
        "request failed",
        "error sending request",
        "error decoding response body",
        "failed reading response",
        "stream read error",
        "stream error",
        "invalid json response",
        "invalid json in sse data",
        "unexpected eof",
        "incomplete message",
        "connection reset",
        "connection refused",
        "connection closed",
        "reset by peer",
        "broken pipe",
        "tcp connect",
        "connect error",
        "dns error",
        "failed to lookup address",
        "handshake",
        "received fatal alert",
        "http2",
        "timeout",
        "timed out",
        "temporarily",
        "econnreset",
        "socket",
        "terminated",
        "network",
        "eof",
        "closed",
        "failed to read",
        "failed to write",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ProviderError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_classification_covers_transport_and_transient_errors() {
        let err = ProviderError::transport(
            "Request failed: error sending request for url (https://example.invalid/v1)",
        );
        assert!(err.retryable);
        assert!(looks_retryable(
            "Request failed: error sending request for url (https://opencode.ai/inference/go/openai/v1/chat/completions)"
        ));
        assert!(looks_retryable(
            "Stream read error: error decoding response body"
        ));
        assert!(looks_retryable("HTTP 408: request timeout"));
        assert!(looks_retryable("HTTP 502: bad gateway"));
        assert!(!looks_retryable("HTTP 401: invalid api key"));
        assert!(!looks_retryable("Unsupported API type \"foo\""));
        assert!(!looks_retryable("No API key for provider: opencode"));
    }
}
