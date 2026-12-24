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
        "429",
        "overloaded",
        "rate limit",
        "too many requests",
        "500",
        "502",
        "503",
        "504",
        "529",
        "timeout",
        "timed out",
        "connection reset",
        "connection refused",
        "temporarily unavailable",
        "service unavailable",
        "econnreset",
        "socket",
        "terminated",
        "network",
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
