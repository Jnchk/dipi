use crate::errors::ProviderError;
use crate::types::CancelToken;
use reqwest::Response;

#[derive(Debug, Clone)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SSE_EVENT_LINES: usize = 65_536;

fn protocol_error(message: impl Into<String>) -> ProviderError {
    let mut err = ProviderError::new(message);
    err.retryable = false;
    err
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseFlow {
    Continue,
    Stop,
}

#[derive(Default)]
struct SseAccumulator {
    event_name: Option<String>,
    data: String,
    data_lines: usize,
    has_data: bool,
}

impl SseAccumulator {
    fn reset(&mut self) {
        self.event_name = None;
        self.data.clear();
        self.data_lines = 0;
        self.has_data = false;
    }

    fn set_event(&mut self, value: String) -> Result<(), ProviderError> {
        if value.len() > MAX_SSE_LINE_BYTES {
            return Err(protocol_error(format!(
                "SSE event name exceeds maximum size of {MAX_SSE_LINE_BYTES} bytes"
            )));
        }
        self.event_name = Some(value);
        Ok(())
    }

    fn push_data(&mut self, value: &str) -> Result<(), ProviderError> {
        if self.data_lines >= MAX_SSE_EVENT_LINES {
            return Err(protocol_error(format!(
                "SSE event exceeds maximum of {MAX_SSE_EVENT_LINES} data lines"
            )));
        }
        let add = value.len() + usize::from(self.data_lines > 0);
        if self.data.len().saturating_add(add) > MAX_SSE_EVENT_BYTES {
            return Err(protocol_error(format!(
                "SSE event exceeds maximum size of {MAX_SSE_EVENT_BYTES} bytes"
            )));
        }
        if self.data_lines > 0 {
            self.data.push('\n');
        }
        self.data.push_str(value);
        self.data_lines += 1;
        self.has_data = true;
        Ok(())
    }

    fn take_event(&mut self) -> Option<SseEvent> {
        if !self.has_data {
            self.reset();
            return None;
        }
        let event = SseEvent {
            event: self.event_name.take(),
            data: std::mem::take(&mut self.data),
        };
        self.data_lines = 0;
        self.has_data = false;
        Some(event)
    }

    fn apply_line(&mut self, line: &str) -> Result<Option<SseEvent>, ProviderError> {
        if line.is_empty() {
            let event = self.take_event();
            if event.is_none() {
                self.reset();
            }
            return Ok(event);
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = match line.find(':') {
            Some(idx) => {
                let v = &line[idx + 1..];
                (&line[..idx], v.strip_prefix(' ').unwrap_or(v))
            }
            None => (line, ""),
        };
        match field {
            "data" => self.push_data(value)?,
            "event" => self.set_event(value.to_string())?,
            _ => {}
        }
        Ok(None)
    }
}

/// Read an SSE byte stream and invoke `on_event` for each dispatched event.
/// Cancellation and idle timeout are enforced while waiting on body chunks.
pub async fn consume_sse<F>(
    mut response: Response,
    signal: &CancelToken,
    idle_timeout_ms: Option<u64>,
    mut on_event: F,
) -> Result<SseFlow, ProviderError>
where
    F: FnMut(SseEvent) -> Result<SseFlow, ProviderError>,
{
    let mut buf: Vec<u8> = Vec::new();
    let mut state = SseAccumulator::default();

    loop {
        let work = async {
            match idle_timeout_ms {
                Some(ms) if ms > 0 => match tokio::time::timeout(
                    std::time::Duration::from_millis(ms),
                    response.chunk(),
                )
                .await
                {
                    Ok(item) => {
                        item.map_err(|e| ProviderError::from_reqwest("Stream read error", e))
                    }
                    Err(_) => Err(ProviderError::transport(
                        "Request timed out waiting for stream data",
                    )),
                },
                _ => response
                    .chunk()
                    .await
                    .map_err(|e| ProviderError::from_reqwest("Stream read error", e)),
            }
        };
        let cancel = signal.cancelled();
        futures_util::pin_mut!(work);
        futures_util::pin_mut!(cancel);
        let next = match futures_util::future::select(work, cancel).await {
            futures_util::future::Either::Left((res, _)) => res?,
            futures_util::future::Either::Right((_, _)) => return Err(ProviderError::aborted()),
        };
        let Some(chunk) = next else { break };
        buf.extend_from_slice(&chunk);

        let mut start = 0usize;
        let mut i = 0usize;
        while i < buf.len() {
            let b = buf[i];
            if b == b'\n' || b == b'\r' {
                let line_end = i;
                let next_i = if b == b'\r' && i + 1 < buf.len() && buf[i + 1] == b'\n' {
                    i + 2
                } else if b == b'\r' && i + 1 == buf.len() {
                    break;
                } else {
                    i + 1
                };
                let raw = &buf[start..line_end];
                if raw.len() > MAX_SSE_LINE_BYTES {
                    return Err(protocol_error(format!(
                        "SSE line exceeds maximum size of {MAX_SSE_LINE_BYTES} bytes"
                    )));
                }
                let line = String::from_utf8_lossy(raw).into_owned();
                start = next_i;
                i = next_i;
                if let Some(event) = state.apply_line(&line)?
                    && on_event(event)? == SseFlow::Stop
                {
                    return Ok(SseFlow::Stop);
                }
            } else {
                i += 1;
            }
        }
        if start > 0 {
            buf.drain(..start);
        }
        if buf.len() > MAX_SSE_LINE_BYTES {
            return Err(protocol_error(format!(
                "SSE line exceeds maximum size of {MAX_SSE_LINE_BYTES} bytes"
            )));
        }
    }
    if !buf.is_empty() {
        if buf.len() > MAX_SSE_LINE_BYTES {
            return Err(protocol_error(format!(
                "SSE line exceeds maximum size of {MAX_SSE_LINE_BYTES} bytes"
            )));
        }
        let text = String::from_utf8_lossy(&buf);
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(v) = line.strip_prefix("data:") {
                state.push_data(v.strip_prefix(' ').unwrap_or(v))?;
            } else if let Some(v) = line.strip_prefix("event:") {
                state.set_event(v.trim().to_string())?;
            }
        }
    }
    if let Some(event) = state.take_event()
        && on_event(event)? == SseFlow::Stop
    {
        return Ok(SseFlow::Stop);
    }
    Ok(SseFlow::Continue)
}

pub fn parse_data_json(data: &str) -> Result<serde_json::Value, ProviderError> {
    serde_json::from_str(data).map_err(|e| {
        ProviderError::transport(format!(
            "Invalid JSON in SSE data: {e}: {}",
            truncate(data, 300)
        ))
    })
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

pub fn error_body_snippet(body: &str) -> String {
    let value: Option<serde_json::Value> = serde_json::from_str(body).ok();
    if let Some(v) = value {
        if let Some(err) = v.get("error") {
            if let Some(msg) = err.get("message").and_then(|m| m.as_str()) {
                return truncate(msg, 500);
            }
            if let Some(msg) = err.as_str() {
                return truncate(msg, 500);
            }
        }
        if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
            return truncate(msg, 500);
        }
    }
    truncate(body.trim(), 500)
}

pub fn header_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|s| s.saturating_mul(1000))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn accumulator_rejects_oversized_events() {
        let mut acc = SseAccumulator::default();
        for _ in 0..MAX_SSE_EVENT_LINES {
            acc.apply_line("data: x").unwrap();
        }
        let err = acc.apply_line("data: x").unwrap_err();
        assert!(!err.retryable);
        assert!(err.message.contains("maximum"), "{}", err.message);

        let mut acc = SseAccumulator::default();
        let chunk = "x".repeat(MAX_SSE_LINE_BYTES - 8);
        for _ in 0..6 {
            let line = format!("data: {chunk}");
            if let Err(err) = acc.apply_line(&line) {
                assert!(err.message.contains("maximum"), "{}", err.message);
                return;
            }
        }
        panic!("expected oversized SSE event to be rejected");
    }

    #[tokio::test]
    async fn consume_sse_rejects_oversized_line() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = format!("data: {}\n\n", "x".repeat(MAX_SSE_LINE_BYTES + 16));
        let body_len = body.len();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut req).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
        let response = reqwest::Client::new()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap();
        let err = consume_sse(response, &CancelToken::new(), Some(5000), |_| {
            Ok(SseFlow::Continue)
        })
        .await
        .unwrap_err();
        assert!(
            err.message.contains("SSE line exceeds maximum"),
            "{}",
            err.message
        );
        let _ = server.await;
    }
}

#[cfg(test)]
mod retry_after_tests {
    use super::*;

    #[test]
    fn retry_after_large_value_saturates_without_overflow() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::RETRY_AFTER,
            "18446744073709552".parse().unwrap(),
        );
        assert_eq!(header_retry_after(&headers), Some(u64::MAX));
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "5".parse().unwrap());
        assert_eq!(header_retry_after(&headers), Some(5_000));
    }
}
