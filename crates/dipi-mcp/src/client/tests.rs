use super::http::*;
use super::session::*;
use super::*;

#[cfg(test)]
mod timeout_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn stalled_http_body_read_times_out() {
        dipi_ai::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{")
                .await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let response = reqwest::Client::new()
            .get(format!("http://{addr}"))
            .send()
            .await
            .unwrap();
        let err = read_mcp_response_text(response, 80, "MCP test body")
            .await
            .unwrap_err();
        assert!(matches!(err, RpcFailure::Timeout), "{err}");
    }
    #[tokio::test]
    async fn http_response_body_over_cap_is_rejected() {
        dipi_ai::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            let total = MAX_MCP_RESPONSE_BYTES + 1;
            let _ = socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await;
            let chunk = vec![b'x'; 64 * 1024];
            let mut sent = 0usize;
            while sent < total {
                let n = (total - sent).min(chunk.len());
                if socket.write_all(&chunk[..n]).await.is_err() {
                    break;
                }
                sent += n;
            }
        });
        let response = reqwest::Client::new()
            .get(format!("http://{addr}"))
            .send()
            .await
            .unwrap();
        let err = read_mcp_response_text(response, 5000, "MCP large body")
            .await
            .unwrap_err();
        assert!(matches!(err, RpcFailure::Transport(_)), "{err}");
        assert!(err.to_string().contains("too large"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_write_times_out_and_close_does_not_block_on_stdin_lock() {
        let script = concat!(
            "IFS= read -r line; ",
            "printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"serverInfo\":{\"name\":\"slow\",\"version\":\"1\"}}}'; ",
            "sleep 30"
        );
        let transport = ResolvedTransport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), script.into()],
            env: Default::default(),
            cwd: None,
        };
        let client = McpClient::connect("slow", &transport, 100).await.unwrap();
        let big = "x".repeat(256 * 1024);
        let started = std::time::Instant::now();
        let err = client
            .call_tool_with_cancel("echo", json!({"message": big}), None)
            .await
            .unwrap_err();
        assert!(matches!(err, RpcFailure::Timeout), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let err2 = client
            .call_tool_with_cancel("echo", json!({"message": "again"}), None)
            .await
            .unwrap_err();
        assert!(matches!(err2, RpcFailure::Closed(_)), "{err2}");
        let close_started = std::time::Instant::now();
        tokio::time::timeout(std::time::Duration::from_secs(2), client.close())
            .await
            .expect("close must not block on stdin lock")
            .unwrap();
        assert!(close_started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[tokio::test]
    async fn sse_stops_once_matching_response_arrives() {
        dipi_ai::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    let mut pending = String::new();
                    loop {
                        let n = match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                        let Some(pos) = pending.find("\r\n\r\n") else {
                            continue;
                        };
                        let head = pending[..pos].to_string();
                        let len = head
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        let body_start = pos + 4;
                        while pending.len() < body_start + len {
                            let n = match socket.read(&mut buf).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => n,
                            };
                            pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                        }
                        let body = pending[body_start..body_start + len].to_string();
                        pending = pending[body_start + len..].to_string();
                        let Ok(msg) = serde_json::from_str::<Value>(&body) else {
                            continue;
                        };
                        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
                        if let Some(id) = msg.get("id").cloned() {
                            if method == "initialize" {
                                let result = json!({"jsonrpc":"2.0","id":id,"result":{
                                    "protocolVersion": LATEST_PROTOCOL_VERSION,
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name":"sse-cap","version":"1"}
                                }});
                                let text = serde_json::to_string(&result).unwrap();
                                let resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                                    text.len(),
                                    text
                                );
                                let _ = socket.write_all(resp.as_bytes()).await;
                            } else {
                                let notification = json!({"jsonrpc":"2.0","method":"notifications/progress","params":{}});
                                let result = json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"done"}]}});
                                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                                let _ = socket.write_all(head.as_bytes()).await;
                                let _ = socket
                                    .write_all(format!("data: {notification}\n\n").as_bytes())
                                    .await;
                                let _ = socket
                                    .write_all(format!("data: {result}\n\n").as_bytes())
                                    .await;
                                // Keep the body open: the client must stop as soon as
                                // it sees the matching response.
                                tokio::time::sleep(Duration::from_secs(30)).await;
                            }
                        } else {
                            let _ = socket
                                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                                .await;
                        }
                    }
                });
            }
        });
        let client = McpClient {
            name: "sse-cap".into(),
            transport: Transport::Http(HttpTransport {
                client: reqwest::Client::new(),
                url: format!("http://{addr}/mcp"),
                headers: Vec::new(),
                session_id: Arc::new(StdMutex::new(None)),
                protocol_version: Arc::new(StdMutex::new(LATEST_PROTOCOL_VERSION.to_string())),
                reinit_lock: tokio::sync::Mutex::new(()),
                reinit_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            }),
            next_id: AtomicU64::new(1),
            timeout_ms: 10_000,
            info: ServerInfo::default(),
        };
        let started = std::time::Instant::now();
        let result = client.call_tool("x", json!({})).await.unwrap();
        assert_eq!(result.content[0]["text"], "done");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "SSE response should finish once matching id arrives"
        );
    }

    #[tokio::test]
    async fn http_call_tool_aborts_promptly_on_cancel() {
        dipi_ai::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let client = McpClient {
            name: "test".into(),
            transport: Transport::Http(HttpTransport {
                client: reqwest::Client::new(),
                url: format!("http://{addr}/mcp"),
                headers: Vec::new(),
                session_id: Arc::new(StdMutex::new(None)),
                protocol_version: Arc::new(StdMutex::new(LATEST_PROTOCOL_VERSION.to_string())),
                reinit_lock: tokio::sync::Mutex::new(()),
                reinit_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            }),
            next_id: AtomicU64::new(1),
            timeout_ms: 10_000,
            info: ServerInfo::default(),
        };
        let cancel = dipi_ai::CancelToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_clone.cancel();
        });
        let started = std::time::Instant::now();
        let err = client
            .call_tool_with_cancel("slow", json!({}), Some(&cancel))
            .await
            .unwrap_err();
        assert!(matches!(err, RpcFailure::Cancelled), "{err}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

#[cfg(test)]
mod sse_timeout_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn keepalive_sse_stream_hits_overall_request_timeout() {
        dipi_ai::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    for _ in 0..1000 {
                        if socket.write_all(b": keepalive\n\n").await.is_err() {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                });
            }
        });
        let client = McpClient {
            name: "sse-timeout".into(),
            transport: Transport::Http(HttpTransport {
                client: reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap(),
                url: format!("http://{addr}/mcp"),
                headers: Vec::new(),
                session_id: Arc::new(StdMutex::new(None)),
                protocol_version: Arc::new(StdMutex::new(LATEST_PROTOCOL_VERSION.to_string())),
                reinit_lock: tokio::sync::Mutex::new(()),
                reinit_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            }),
            next_id: AtomicU64::new(1),
            timeout_ms: 120,
            info: ServerInfo::default(),
        };
        let started = std::time::Instant::now();
        let err = client.call_tool("slow", json!({})).await.unwrap_err();
        assert!(matches!(err, RpcFailure::Timeout), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "SSE request must be bounded by timeout: {:?}",
            started.elapsed()
        );
    }
}

#[cfg(test)]
mod redirect_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn mcp_http_client_does_not_follow_redirects() {
        dipi_ai::install_crypto_provider();
        let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_server = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = target_listener.accept().await {
                hits_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .await;
            }
        });
        let source_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source_addr = source_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = source_listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target_addr}/mcp\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let client = McpClient {
            name: "redirect".into(),
            transport: Transport::Http(HttpTransport {
                client: reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap(),
                url: format!("http://{source_addr}/mcp"),
                headers: Vec::new(),
                session_id: Arc::new(StdMutex::new(None)),
                protocol_version: Arc::new(StdMutex::new(LATEST_PROTOCOL_VERSION.to_string())),
                reinit_lock: tokio::sync::Mutex::new(()),
                reinit_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            }),
            next_id: AtomicU64::new(1),
            timeout_ms: 1000,
            info: ServerInfo::default(),
        };
        let _ = client.call_tool("x", json!({})).await.unwrap_err();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "redirect target was contacted"
        );
    }
}

#[cfg(test)]
mod redaction_tests {
    use super::*;

    #[test]
    fn rpc_failure_display_redacts_url_and_body_secrets() {
        let err = RpcFailure::Transport(
            "MCP HTTP request failed for url (https://example.test/mcp?api_key=SUPERSECRETTOKEN1234567890)"
                .into(),
        );
        let text = err.to_string();
        assert!(!text.contains("SUPERSECRETTOKEN1234567890"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
        let server = RpcFailure::Server {
            code: -1,
            message: "Authorization: Bearer topsecret".into(),
            data: None,
        };
        let text = server.to_string();
        assert!(!text.contains("topsecret"), "{text}");
    }
}

#[cfg(test)]
mod protocol_version_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn negotiated_protocol_version_is_sent_on_later_http_requests() {
        dipi_ai::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(StdMutex::new(Vec::<String>::new()));
        let captured_server = captured.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let captured = captured_server.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    let mut pending = String::new();
                    loop {
                        let n = match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                        let Some(pos) = pending.find("\r\n\r\n") else {
                            continue;
                        };
                        let head = pending[..pos].to_string();
                        let len = head
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        while pending.len() < pos + 4 + len {
                            let n = match socket.read(&mut buf).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => n,
                            };
                            pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                        }
                        let body = pending[pos + 4..pos + 4 + len].to_string();
                        pending = pending[pos + 4 + len..].to_string();
                        let msg: Value = serde_json::from_str(&body).unwrap();
                        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
                        if method == "tools/list" {
                            captured.lock().unwrap().push(head.clone());
                        }
                        if let Some(id) = msg.get("id").cloned() {
                            let result = if method == "initialize" {
                                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"old","version":"1"}})
                            } else {
                                json!({"tools":[]})
                            };
                            let text = json!({"jsonrpc":"2.0","id":id,"result":result}).to_string();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                                text.len(),
                                text
                            );
                            let _ = socket.write_all(resp.as_bytes()).await;
                        } else {
                            let _ = socket
                                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                                .await;
                        }
                    }
                });
            }
        });
        let transport = ResolvedTransport::Http {
            url: format!("http://{addr}/mcp"),
            headers: Vec::new(),
        };
        let client = McpClient::connect("oldproto", &transport, 2000)
            .await
            .unwrap();
        client.list_tools().await.unwrap();
        let heads = captured.lock().unwrap().clone();
        let tools_head = heads
            .iter()
            .find(|h| h.to_ascii_lowercase().contains("tools/list"))
            .or_else(|| heads.last())
            .expect("captured request");
        assert!(
            tools_head
                .to_ascii_lowercase()
                .contains("mcp-protocol-version: 2024-11-05"),
            "{heads:?}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_eof_after_request_fails_pending_promptly() {
    let script = concat!(
        "IFS= read -r line; ",
        "printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"serverInfo\":{\"name\":\"eof\",\"version\":\"1\"}}}'; ",
        "IFS= read -r line; ",
        "exit 0"
    );
    let transport = ResolvedTransport::Stdio {
        command: "sh".into(),
        args: vec!["-c".into(), script.into()],
        env: Default::default(),
        cwd: None,
    };
    let client = McpClient::connect("eof", &transport, 1000).await.unwrap();
    let started = std::time::Instant::now();
    let err = client
        .call_tool_with_cancel("echo", json!({"message": "x"}), None)
        .await
        .unwrap_err();
    assert!(matches!(err, RpcFailure::Closed(_)), "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    let _ = client.close().await;
}

#[cfg(test)]
mod notify_retry_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn http_notification_retries_transient_failures() {
        dipi_ai::install_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = attempts.clone();
        tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let body_start = text.find("\r\n\r\n").map(|i| i + 4).unwrap_or(text.len());
                let body = &text[body_start..];
                let is_notification = !body.contains("\"id\"");
                if is_notification {
                    let attempt = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if attempt < 2 {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    } else {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    }
                    continue;
                }
                let resp_body = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "protocolVersion": super::super::LATEST_PROTOCOL_VERSION,
                        "capabilities": {},
                        "serverInfo": {"name": "retry", "version": "1"}
                    }
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });
        let transport = ResolvedTransport::Http {
            url: format!("http://{addr}/mcp"),
            headers: Vec::new(),
        };
        let client = McpClient::connect("retry", &transport, 2000).await.unwrap();
        assert_eq!(client.info().name, "retry");
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
    }
}
