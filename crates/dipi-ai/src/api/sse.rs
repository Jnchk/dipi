use crate::errors::ProviderError;
use crate::types::CancelToken;
use reqwest::Response;

#[derive(Debug, Clone)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Read an SSE byte stream and invoke `on_event` for each dispatched event.
/// Cancellation and idle timeout are enforced while waiting on body chunks.
pub async fn consume_sse<F>(
    mut response: Response,
    signal: &CancelToken,
    idle_timeout_ms: Option<u64>,
    mut on_event: F,
) -> Result<(), ProviderError>
where
    F: FnMut(SseEvent) -> Result<(), ProviderError>,
{
    let mut buf: Vec<u8> = Vec::new();
    let mut event_name: Option<String> = None;
    let mut data_lines: Vec<String> = Vec::new();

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
                if b == b'\r' && i + 1 < buf.len() && buf[i + 1] == b'\n' {
                    i += 2;
                } else if b == b'\r' && i + 1 == buf.len() {
                    break;
                } else {
                    i += 1;
                }
                let raw = &buf[start..line_end];
                let line = String::from_utf8_lossy(raw).into_owned();
                start = i;
                if line.is_empty() {
                    if !data_lines.is_empty() {
                        let data = data_lines.join("\n");
                        on_event(SseEvent {
                            event: event_name.take(),
                            data,
                        })?;
                        data_lines.clear();
                    } else {
                        event_name = None;
                    }
                } else if line.starts_with(':') {
                    // comment
                } else {
                    let (field, value) = match line.find(':') {
                        Some(idx) => {
                            let v = &line[idx + 1..];
                            (&line[..idx], v.strip_prefix(' ').unwrap_or(v))
                        }
                        None => (line.as_str(), ""),
                    };
                    match field {
                        "data" => data_lines.push(value.to_string()),
                        "event" => event_name = Some(value.to_string()),
                        _ => {}
                    }
                }
            } else {
                i += 1;
            }
        }
        if start > 0 {
            buf.drain(..start);
        }
    }
    if !buf.is_empty() {
        let text = String::from_utf8_lossy(&buf);
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(v) = line.strip_prefix("data:") {
                data_lines.push(v.strip_prefix(' ').unwrap_or(v).to_string());
            } else if let Some(v) = line.strip_prefix("event:") {
                event_name = Some(v.trim().to_string());
            }
        }
    }
    if !data_lines.is_empty() {
        on_event(SseEvent {
            event: event_name.take(),
            data: data_lines.join("\n"),
        })?;
    }
    Ok(())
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
                return msg.to_string();
            }
            if let Some(msg) = err.as_str() {
                return msg.to_string();
            }
        }
        if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
            return msg.to_string();
        }
    }
    truncate(body.trim(), 500)
}

pub fn header_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|s| s * 1000)
}
