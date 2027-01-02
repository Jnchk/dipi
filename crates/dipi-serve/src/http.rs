use super::*;
use crate::web_auth;

pub(crate) const MAX_HTTP_CONNECTIONS: usize = 128;
#[cfg(test)]
pub(crate) const HTTP_IO_TIMEOUT: Duration = Duration::from_millis(200);
#[cfg(not(test))]
pub(crate) const HTTP_IO_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn random_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(crate) fn resolve_http_token(arg: Option<String>, socket: &Path) -> Result<String, String> {
    if let Some(token) = arg
        && !token.is_empty()
    {
        return Ok(token);
    }
    if let Ok(token) = std::env::var("DIPI_SERVE_TOKEN")
        && !token.is_empty()
    {
        return Ok(token);
    }
    let token_path = local_ipc::token_path_for_socket(socket);
    match std::fs::read_to_string(&token_path) {
        Ok(existing) => {
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "Cannot read HTTP token file {}: {e}",
                token_path.display()
            ));
        }
    }
    let token = random_token();
    if let Some(parent) = token_path.parent() {
        ensure_private_parent_dir(parent).map_err(|e| {
            format!(
                "Cannot create HTTP token directory {}: {e}",
                parent.display()
            )
        })?;
    }
    dipi_ai::util::write_private_file(&token_path, token.as_bytes())
        .map_err(|e| format!("Cannot write HTTP token file {}: {e}", token_path.display()))?;
    Ok(token)
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(crate) struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    /// Bytes already read past the header terminator (start of the body).
    body_prefix: Vec<u8>,
}

pub(crate) async fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("read HTTP request: {e}"))?;
        if n == 0 {
            return Err("connection closed before HTTP headers".into());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            if pos + 4 > 64 * 1024 {
                return Err("HTTP headers too large".into());
            }
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return Err("HTTP headers too large".into());
        }
    };
    let text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let body_prefix = buf[header_end + 4..].to_vec();
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if let Some(existing) = headers.get(&name).cloned() {
                if name == "content-length" {
                    return Err("duplicate Content-Length header".into());
                }
                let sep = if name == "cookie" { "; " } else { ", " };
                headers.insert(name, format!("{existing}{sep}{value}"));
            } else {
                headers.insert(name, value.to_string());
            }
        }
    }
    Ok(HttpRequest {
        method,
        path,
        headers,
        body_prefix,
    })
}

pub(crate) async fn read_http_body(
    stream: &mut TcpStream,
    req: &HttpRequest,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let len = match req.headers.get("content-length") {
        None => 0,
        Some(raw) => raw
            .trim()
            .parse::<usize>()
            .map_err(|_| "invalid Content-Length header".to_string())?,
    };
    if len > limit {
        return Err("request body too large".into());
    }
    let mut body = req.body_prefix.clone();
    if body.len() > len {
        body.truncate(len);
    }
    while body.len() < len {
        let mut tmp = vec![0u8; (len - body.len()).min(4096)];
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("read HTTP body: {e}"))?;
        if n == 0 {
            return Err("connection closed before HTTP body".into());
        }
        body.extend_from_slice(&tmp[..n]);
    }
    Ok(body)
}

pub(crate) async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    write_http_response_with_headers(stream, status, content_type, &[], body).await
}

pub(crate) async fn write_http_response_with_headers(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> std::io::Result<()> {
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        response.push_str(name);
        response.push_str(": ");
        response.push_str(value);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    response.push_str(body);
    stream.write_all(response.as_bytes()).await
}

fn bearer_token(value: &str) -> Option<&str> {
    let mut parts = value.split_whitespace();
    let scheme = parts.next()?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some(token)
}

pub(crate) fn query_token(path: &str) -> Option<String> {
    let (_, query) = path.split_once('?')?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "token" {
            return Some(percent_decode(value));
        }
    }
    None
}

fn header_has_token(headers: &HashMap<String, String>, name: &str, token: &str) -> bool {
    headers.get(name).is_some_and(|value| {
        value
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(token))
    })
}

pub(crate) async fn handle_http_connection(
    mut stream: TcpStream,
    hub: Arc<Hub>,
    token: String,
    auth: Arc<AuthState>,
) {
    let req = match tokio::time::timeout(HTTP_IO_TIMEOUT, read_http_request(&mut stream)).await {
        Ok(Ok(req)) => req,
        _ => return,
    };
    let route = req.path.split('?').next().unwrap_or("/");
    match (req.method.as_str(), route) {
        ("GET", "/health") => {
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                r#"{"ok":true,"service":"dipi-serve"}"#,
            )
            .await;
        }
        ("POST", "/auth/login") => {
            let content_type = req.headers.get("content-type").cloned();
            let body = match tokio::time::timeout(
                HTTP_IO_TIMEOUT,
                read_http_body(&mut stream, &req, web_auth::MAX_LOGIN_BODY_BYTES),
            )
            .await
            {
                Ok(Ok(body)) => body,
                _ => {
                    let _ = write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json",
                        r#"{"error":"bad request"}"#,
                    )
                    .await;
                    return;
                }
            };
            let given =
                web_auth::parse_login_token(&body, content_type.as_deref()).unwrap_or_default();
            if given.is_empty() || !web_auth::constant_time_eq(given.as_bytes(), token.as_bytes()) {
                let _ = write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"invalid token"}"#,
                )
                .await;
                return;
            }
            let ticket = auth.issue();
            let cookie = web_auth::set_cookie_header(&ticket, web_auth::SESSION_TTL.as_secs());
            let _ = write_http_response_with_headers(
                &mut stream,
                "200 OK",
                "application/json",
                &[("Set-Cookie", cookie.as_str())],
                r#"{"ok":true}"#,
            )
            .await;
        }
        ("GET", "/auth/session") => {
            let Some(ticket) = web_auth::session_ticket(&req.headers) else {
                let _ = write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"unauthorized"}"#,
                )
                .await;
                return;
            };
            if !auth.validate(&ticket) {
                let _ = write_http_response_with_headers(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    &[("Set-Cookie", web_auth::clear_cookie_header().as_str())],
                    r#"{"error":"unauthorized"}"#,
                )
                .await;
                return;
            }
            let cookie = web_auth::set_cookie_header(&ticket, web_auth::SESSION_TTL.as_secs());
            let _ = write_http_response_with_headers(
                &mut stream,
                "200 OK",
                "application/json",
                &[("Set-Cookie", cookie.as_str())],
                r#"{"ok":true}"#,
            )
            .await;
        }
        ("POST", "/auth/logout") => {
            if let Some(ticket) = web_auth::session_ticket(&req.headers) {
                auth.revoke(&ticket);
            }
            let _ = write_http_response_with_headers(
                &mut stream,
                "200 OK",
                "application/json",
                &[("Set-Cookie", web_auth::clear_cookie_header().as_str())],
                r#"{"ok":true}"#,
            )
            .await;
        }
        ("GET", "/ws") => {
            let bearer_tok = req
                .headers
                .get("authorization")
                .and_then(|v| bearer_token(v))
                .map(str::to_string);
            let query_tok = query_token(&req.path);
            let token_ok = [bearer_tok, query_tok]
                .into_iter()
                .flatten()
                .any(|given| web_auth::constant_time_eq(given.as_bytes(), token.as_bytes()));
            let cookie_ok = web_auth::session_ticket(&req.headers)
                .map(|ticket| auth.validate(&ticket))
                .unwrap_or(false);
            if !token_ok && !cookie_ok {
                let _ = write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"invalid token"}"#,
                )
                .await;
                return;
            }
            if req.headers.get("sec-websocket-version").map(|v| v.trim()) != Some("13") {
                let _ = write_http_response_with_headers(
                    &mut stream,
                    "426 Upgrade Required",
                    "application/json",
                    &[("Sec-WebSocket-Version", "13")],
                    r#"{"error":"unsupported WebSocket version"}"#,
                )
                .await;
                return;
            }
            if !header_has_token(&req.headers, "upgrade", "websocket")
                || !header_has_token(&req.headers, "connection", "upgrade")
            {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    r#"{"error":"invalid WebSocket upgrade headers"}"#,
                )
                .await;
                return;
            }
            let Some(key) = req
                .headers
                .get("sec-websocket-key")
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())
            else {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    r#"{"error":"missing Sec-WebSocket-Key"}"#,
                )
                .await;
                return;
            };
            let accept = dipi_client::ws::ws_accept_key(&key);
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            if stream.write_all(response.as_bytes()).await.is_err() {
                return;
            }
            let _ = stream.flush().await;
            let prefix = req.body_prefix.clone();
            let (read_half, write_half) = stream.into_split();
            let prefixed = tokio::io::AsyncReadExt::chain(std::io::Cursor::new(prefix), read_half);
            run_ws_connection(prefixed, write_half, hub).await;
        }
        ("GET" | "POST", "/health" | "/auth/login" | "/auth/session" | "/auth/logout" | "/ws") => {
            let _ = write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                "application/json",
                r#"{"error":"method not allowed"}"#,
            )
            .await;
        }
        _ => {
            let _ = write_http_response(
                &mut stream,
                "404 Not Found",
                "application/json",
                r#"{"error":"not found"}"#,
            )
            .await;
        }
    }
}

#[cfg(test)]
mod eleventh_ws_prefix_tests {
    use super::*;

    #[tokio::test]
    async fn websocket_upgrade_preserves_frame_buffered_with_http_request() {
        let root = tempfile::tempdir().unwrap();
        let hub = Hub::new(dipi_hub::HubConfig {
            default_agent_dir: Some(root.path().join("agent")),
            ..Default::default()
        })
        .await
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_hub = hub.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle_http_connection(stream, server_hub, "tok".into(), Arc::new(AuthState::new()))
                .await;
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        let frame = dipi_client::ws::ws_frame_masked(0x1, br#"{"type":"ping","id":7}"#);
        let mut request = b"GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n".to_vec();
        request.extend_from_slice(&frame);
        client.write_all(&request).await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let header_end = loop {
            let n = tokio::time::timeout(std::time::Duration::from_secs(2), client.read(&mut tmp))
                .await
                .expect("handshake response")
                .unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let mut stream = tokio::io::AsyncReadExt::chain(
            std::io::Cursor::new(buf[header_end..].to_vec()),
            client,
        );
        let (_, opcode, payload) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            dipi_client::ws::read_ws_frame_with_mask(&mut stream, Some(false)),
        )
        .await
        .expect("response frame")
        .unwrap()
        .expect("frame");
        assert_eq!(opcode, 0x1);
        let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(value["id"], 7, "{value}");
        drop(stream);
        server.abort();
        let _ = server.await;
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod eleventh_request_validation_tests {
    use super::*;

    async fn request(raw: Vec<u8>) -> Result<HttpRequest, String> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_http_request(&mut stream).await
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(&raw).await.unwrap();
        client.shutdown().await.ok();
        server.await.unwrap()
    }

    #[tokio::test]
    async fn duplicate_headers_are_combined_and_content_length_rejected() {
        let raw = b"GET /ws HTTP/1.1\r\nHost: x\r\nCookie: dipi_session=abc\r\nCookie: theme=dark\r\nUpgrade: websocket\r\nConnection: keep-alive\r\nConnection: Upgrade\r\n\r\n".to_vec();
        let req = request(raw).await.unwrap();
        assert_eq!(
            req.headers.get("cookie").map(String::as_str),
            Some("dipi_session=abc; theme=dark")
        );
        assert!(header_has_token(&req.headers, "connection", "upgrade"));
        let raw = b"POST /x HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n"
            .to_vec();
        let err = request(raw).await.err().unwrap();
        assert!(err.contains("duplicate Content-Length"), "{err}");
    }

    #[tokio::test]
    async fn malformed_content_length_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut stream).await.unwrap();
            read_http_body(&mut stream, &req, 1024).await
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"POST /auth/login HTTP/1.1\r\nHost: x\r\nContent-Length: nope\r\n\r\n")
            .await
            .unwrap();
        let err = server.await.unwrap().unwrap_err();
        assert!(err.contains("Content-Length"), "{err}");
    }

    #[tokio::test]
    async fn header_block_including_terminator_obeys_exact_cap() {
        let mut raw = b"GET /ws HTTP/1.1\r\nHost: x\r\nX: ".to_vec();
        let padding = 64 * 1024 - raw.len() - 4;
        raw.extend(std::iter::repeat_n(b'a', padding));
        raw.extend_from_slice(b"\r\n\r\n");
        assert_eq!(raw.len(), 64 * 1024);
        assert!(request(raw).await.is_ok());

        let mut over = b"GET /ws HTTP/1.1\r\nHost: x\r\nX: ".to_vec();
        over.extend(std::iter::repeat_n(b'a', padding + 1));
        over.extend_from_slice(b"\r\n\r\n");
        let err = request(over).await.err().unwrap();
        assert!(err.contains("HTTP headers too large"), "{err}");
    }

    #[tokio::test]
    async fn header_block_over_limit_is_rejected_even_with_terminator() {
        let mut raw = b"GET /ws HTTP/1.1\r\nHost: x\r\nX-Long: ".to_vec();
        raw.extend(std::iter::repeat_n(b'a', 64 * 1024));
        raw.extend_from_slice(b"\r\n\r\n");
        let err = request(raw).await.err().unwrap();
        assert!(err.contains("HTTP headers too large"), "{err}");
    }

    #[tokio::test]
    async fn websocket_invalid_utf8_text_closes_with_1007() {
        let root = tempfile::tempdir().unwrap();
        let hub = Hub::new(dipi_hub::HubConfig {
            default_agent_dir: Some(root.path().join("agent")),
            ..Default::default()
        })
        .await
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_hub = hub.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle_http_connection(stream, server_hub, "tok".into(), Arc::new(AuthState::new()))
                .await;
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        let frame = dipi_client::ws::ws_frame_masked(0x1, &[0xff, 0xfe]);
        let mut req = b"GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n".to_vec();
        req.extend_from_slice(&frame);
        client.write_all(&req).await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let header_end = loop {
            let n = tokio::time::timeout(std::time::Duration::from_secs(2), client.read(&mut tmp))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let mut stream = tokio::io::AsyncReadExt::chain(
            std::io::Cursor::new(buf[header_end..].to_vec()),
            client,
        );
        let (_, opcode, payload) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            dipi_client::ws::read_ws_frame_with_mask(&mut stream, Some(false)),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(opcode, 0x8);
        assert_eq!(&payload[..2], &1007u16.to_be_bytes());
        drop(stream);
        server.abort();
        let _ = server.await;
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod ws_validation_tests {
    use super::*;

    async fn connect_ws(addr: std::net::SocketAddr) -> TcpStream {
        let mut client = TcpStream::connect(addr).await.unwrap();
        let req = b"GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
        client.write_all(req).await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = tokio::time::timeout(std::time::Duration::from_secs(2), client.read(&mut tmp))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                assert_eq!(buf.len(), pos + 4, "unexpected handshake bytes");
                break;
            }
        }
        client
    }

    fn non_fin_text(payload: &[u8]) -> Vec<u8> {
        let mut frame = dipi_client::ws::ws_frame_masked(0x1, payload);
        frame[0] &= 0x7f;
        frame
    }

    async fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let (_, opcode, payload) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            dipi_client::ws::read_ws_frame_with_mask(stream, Some(false)),
        )
        .await
        .expect("frame timeout")
        .unwrap()
        .expect("frame");
        (opcode, payload)
    }

    #[tokio::test]
    async fn ws_rejects_binary_invalid_fragments_and_reports_fragmented_json_errors() {
        let root = tempfile::tempdir().unwrap();
        let hub = Hub::new(dipi_hub::HubConfig {
            default_agent_dir: Some(root.path().join("agent")),
            ..Default::default()
        })
        .await
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_hub = hub.clone();
        let server = tokio::spawn(async move {
            for _ in 0..6 {
                let (stream, _) = listener.accept().await.unwrap();
                let hub = server_hub.clone();
                tokio::spawn(async move {
                    handle_http_connection(stream, hub, "tok".into(), Arc::new(AuthState::new()))
                        .await;
                });
            }
        });

        // Binary data frames are not part of the JSON text protocol.
        let mut client = connect_ws(addr).await;
        client
            .write_all(&dipi_client::ws::ws_frame_masked(0x2, b"{}"))
            .await
            .unwrap();
        let (opcode, payload) = read_frame(&mut client).await;
        assert_eq!(opcode, 0x8);
        assert_eq!(&payload[..2], &1002u16.to_be_bytes());
        drop(client);

        // Continuation without a started fragment.
        let mut client = connect_ws(addr).await;
        client
            .write_all(&dipi_client::ws::ws_frame_masked(0x0, b"{}"))
            .await
            .unwrap();
        let (opcode, payload) = read_frame(&mut client).await;
        assert_eq!(opcode, 0x8);
        assert_eq!(&payload[..2], &1002u16.to_be_bytes());
        drop(client);

        // New data frame while a fragmented message is open.
        let mut client = connect_ws(addr).await;
        client
            .write_all(&non_fin_text(b"{\"type\":\"p"))
            .await
            .unwrap();
        client
            .write_all(&dipi_client::ws::ws_frame_masked(0x1, b"ing}"))
            .await
            .unwrap();
        let (opcode, payload) = read_frame(&mut client).await;
        assert_eq!(opcode, 0x8);
        assert_eq!(&payload[..2], &1002u16.to_be_bytes());
        drop(client);

        // Fragmented invalid UTF-8.
        let mut client = connect_ws(addr).await;
        client.write_all(&non_fin_text(b"{")).await.unwrap();
        client
            .write_all(&dipi_client::ws::ws_frame_masked(0x0, &[0xff]))
            .await
            .unwrap();
        let (opcode, payload) = read_frame(&mut client).await;
        assert_eq!(opcode, 0x8);
        assert_eq!(&payload[..2], &1007u16.to_be_bytes());
        drop(client);

        // Fragmented invalid JSON produces a parse error response.
        let mut client = connect_ws(addr).await;
        client.write_all(&non_fin_text(b"not-json")).await.unwrap();
        client
            .write_all(&dipi_client::ws::ws_frame_masked(0x0, b""))
            .await
            .unwrap();
        let (opcode, payload) = read_frame(&mut client).await;
        assert_eq!(opcode, 0x1);
        let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(value["success"], false, "{value}");
        assert_eq!(value["command"], "parse", "{value}");
        drop(client);

        // Fragmented valid JSON still routes normally.
        let mut client = connect_ws(addr).await;
        client
            .write_all(&non_fin_text(b"{\"type\":\"p"))
            .await
            .unwrap();
        client
            .write_all(&dipi_client::ws::ws_frame_masked(0x0, b"ing\",\"id\":9}"))
            .await
            .unwrap();
        let (opcode, payload) = read_frame(&mut client).await;
        assert_eq!(opcode, 0x1);
        let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(value["id"], 9, "{value}");
        assert_eq!(value["data"]["pong"], true, "{value}");
        drop(client);

        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server).await;
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}
