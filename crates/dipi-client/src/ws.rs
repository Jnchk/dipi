//! Minimal WebSocket helpers shared by the serve HTTP endpoint and the TUI
//! remote-host client. Only text frames are used; the JSON protocol stays
//! newline-delimited over the WebSocket stream.

use base64::Engine;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::ConfigVerifierExt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream,
    ReadHalf, WriteHalf,
};
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::TlsConnector;
use uuid::Uuid;

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

pub fn ws_accept_key(key: &str) -> String {
    let combined = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha1(combined.as_bytes()))
}

pub fn ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(len as u8);
    } else if len <= 65535 {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

pub fn ws_frame_masked(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let uuid = Uuid::new_v4();
    let mask = &uuid.as_bytes()[0..4];
    let mut out = Vec::with_capacity(14 + payload.len());
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= 65535 {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(mask);
    for (i, b) in payload.iter().enumerate() {
        out.push(b ^ mask[i % 4]);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsReadError {
    Io,
    TooLarge,
    Protocol,
}

/// Read one complete WebSocket frame with explicit close/oversize/protocol
/// reasons. `expect_masked` enforces RFC 6455 masking for the peer role
/// (`Some(true)` for client-to-server, `Some(false)` for server-to-client).
pub async fn read_ws_frame_with_mask<R: AsyncRead + Unpin>(
    stream: &mut R,
    expect_masked: Option<bool>,
) -> Result<Option<(bool, u8, Vec<u8>)>, WsReadError> {
    let mut first = [0u8; 1];
    match stream.read_exact(&mut first).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(_) => return Err(WsReadError::Io),
    }
    let mut second = [0u8; 1];
    stream
        .read_exact(&mut second)
        .await
        .map_err(|_| WsReadError::Io)?;
    let head = [first[0], second[0]];
    if head[0] & 0x70 != 0 {
        return Err(WsReadError::Protocol);
    }
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0f;
    if !matches!(opcode, 0x0 | 0x1 | 0x2 | 0x8 | 0x9 | 0xA) {
        return Err(WsReadError::Protocol);
    }
    let masked = head[1] & 0x80 != 0;
    let mut len = (head[1] & 0x7f) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream
            .read_exact(&mut ext)
            .await
            .map_err(|_| WsReadError::Io)?;
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream
            .read_exact(&mut ext)
            .await
            .map_err(|_| WsReadError::Io)?;
        len = u64::from_be_bytes(ext);
    }
    if opcode >= 0x8 && (!fin || len > 125) {
        return Err(WsReadError::Protocol);
    }
    if let Some(expected) = expect_masked
        && masked != expected
    {
        return Err(WsReadError::Protocol);
    }
    if len > MAX_WS_FRAGMENTED_BYTES as u64 {
        return Err(WsReadError::TooLarge);
    }
    let mut mask = [0u8; 4];
    if masked {
        stream
            .read_exact(&mut mask)
            .await
            .map_err(|_| WsReadError::Io)?;
    }
    let mut payload = vec![0u8; len as usize];
    if len > 0 {
        stream
            .read_exact(&mut payload)
            .await
            .map_err(|_| WsReadError::Io)?;
    }
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Ok(Some((fin, opcode, payload)))
}

pub async fn read_ws_frame_checked<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> Result<Option<(bool, u8, Vec<u8>)>, WsReadError> {
    read_ws_frame_with_mask(stream, None).await
}

/// Read one complete WebSocket frame, returning `None` on EOF/error/oversize.
pub async fn read_ws_frame<R: AsyncRead + Unpin>(stream: &mut R) -> Option<(bool, u8, Vec<u8>)> {
    read_ws_frame_checked(stream).await.ok().flatten()
}

/// Parsed `--host` / `tui.json` `host` target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostTarget {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub path: String,
    pub host_header: String,
}

pub fn parse_host_url(raw: &str) -> Result<HostTarget, String> {
    let input = raw.trim();
    if input.is_empty() {
        return Err("host is empty".into());
    }
    if input.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("Invalid host URL: {raw:?}"));
    }
    let lower = input.to_ascii_lowercase();
    let (scheme, rest, default_port, tls, bare) = if lower.starts_with("ws://") {
        ("ws", &input[5..], 80u16, false, false)
    } else if lower.starts_with("wss://") {
        ("wss", &input[6..], 443, true, false)
    } else if lower.starts_with("http://") {
        ("http", &input[7..], 80, false, false)
    } else if lower.starts_with("https://") {
        ("https", &input[8..], 443, true, false)
    } else if input.contains("://") {
        return Err(format!(
            "Unsupported host scheme in {raw:?}; use ws://, wss://, http://, https://, or host:port"
        ));
    } else {
        ("ws", input, 8765, false, true)
    };

    let (authority, path_part) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, String::new()),
    };
    if authority.is_empty() {
        return Err(format!("Invalid host URL (missing host): {raw:?}"));
    }
    if authority.contains('@') {
        return Err("Userinfo in host URLs is not supported".into());
    }
    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some(end) = after_bracket.find(']') else {
            return Err(format!("Invalid IPv6 host in {raw:?}"));
        };
        let host = after_bracket[..end].to_string();
        let tail = &after_bracket[end + 1..];
        let port = if tail.is_empty() {
            default_port
        } else if let Some(p) = tail.strip_prefix(':') {
            p.parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| format!("Invalid port in {raw:?}"))?
        } else {
            return Err(format!("Invalid host URL: {raw:?}"));
        };
        (host, port)
    } else {
        let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
            if h.contains(':') {
                return Err(format!("IPv6 hosts must be enclosed in brackets: {raw:?}"));
            }
            let port = if bare && p.is_empty() {
                default_port
            } else {
                p.parse::<u16>()
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or_else(|| format!("Invalid port in {raw:?}"))?
            };
            (h.to_string(), port)
        } else {
            (authority.to_string(), default_port)
        };
        (host, port)
    };
    if host.is_empty() {
        return Err(format!("Invalid host URL (missing host): {raw:?}"));
    }
    let path = if path_part.is_empty() || path_part == "/" {
        "/ws".to_string()
    } else {
        path_part
    };
    let host_header = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let _ = scheme;
    Ok(HostTarget {
        host,
        port,
        tls,
        path,
        host_header,
    })
}

const WS_IO_BUFFER_BYTES: usize = 256 * 1024;
const MAX_WS_FRAGMENTED_BYTES: usize = 32 * 1024 * 1024;

/// Newline-delimited JSON byte stream carried over WebSocket text frames.
/// `RemoteSession::from_stream` can use this exactly like a local socket/pipe.
/// Incoming socket frames are written into a bounded duplex pipe (stopping the
/// socket reader under backpressure), and outgoing bytes are framed by a task
/// reading from a bounded duplex pipe, so neither direction can grow unbounded.
pub struct WsStream {
    incoming: DuplexStream,
    outgoing: DuplexStream,
    cancel: dipi_ai::CancelToken,
}

impl WsStream {
    pub fn new<S>(stream: S) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (read_half, write_half) = tokio::io::split(stream);
        let (in_read, in_write) = tokio::io::duplex(WS_IO_BUFFER_BYTES);
        let (out_read, out_write) = tokio::io::duplex(WS_IO_BUFFER_BYTES);
        let shared_write = Arc::new(AsyncMutex::new(write_half));
        let cancel = dipi_ai::CancelToken::new();
        tokio::spawn(ws_reader_task(
            read_half,
            in_write,
            shared_write.clone(),
            cancel.clone(),
        ));
        tokio::spawn(ws_writer_task(out_read, shared_write, cancel.clone()));
        Self {
            incoming: in_read,
            outgoing: out_write,
            cancel,
        }
    }
}

impl Drop for WsStream {
    fn drop(&mut self) {
        // Stop the bridge tasks so the underlying socket halves are dropped
        // even when the reader task is blocked waiting for peer frames.
        self.cancel.cancel();
    }
}

async fn write_ws_frame<S>(
    write: &AsyncMutex<WriteHalf<S>>,
    opcode: u8,
    payload: &[u8],
) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let frame = ws_frame_masked(opcode, payload);
    let mut guard = write.lock().await;
    guard.write_all(&frame).await?;
    guard.flush().await
}

async fn ws_reader_task<S>(
    mut read_half: ReadHalf<S>,
    mut in_write: DuplexStream,
    out_write: Arc<AsyncMutex<WriteHalf<S>>>,
    cancel: dipi_ai::CancelToken,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut fragmented: Option<Vec<u8>> = None;
    loop {
        let frame = tokio::select! {
            _ = cancel.cancelled() => break,
            frame = read_ws_frame_with_mask(&mut read_half, Some(false)) => frame,
        };
        let Ok(Some((fin, opcode, payload))) = frame else {
            break;
        };
        match opcode {
            0x1 | 0x2 => {
                if fragmented.is_some() {
                    let _ = write_ws_frame(&out_write, 0x8, &1002u16.to_be_bytes()).await;
                    break;
                }
                if fin {
                    if payload.is_empty() {
                        continue;
                    }
                    if in_write.write_all(&payload).await.is_err()
                        || in_write.write_all(b"\n").await.is_err()
                    {
                        break;
                    }
                } else {
                    if payload.len() > MAX_WS_FRAGMENTED_BYTES {
                        break;
                    }
                    fragmented = Some(payload);
                }
            }
            0x0 => {
                let Some(buffer) = fragmented.as_mut() else {
                    let _ = write_ws_frame(&out_write, 0x8, &1002u16.to_be_bytes()).await;
                    break;
                };
                if buffer.len().saturating_add(payload.len()) > MAX_WS_FRAGMENTED_BYTES {
                    break;
                }
                buffer.extend_from_slice(&payload);
                if fin {
                    let text = fragmented.take().unwrap_or_default();
                    if !text.is_empty()
                        && (in_write.write_all(&text).await.is_err()
                            || in_write.write_all(b"\n").await.is_err())
                    {
                        break;
                    }
                }
            }
            0x8 => {
                let _ = tokio::select! {
                    _ = cancel.cancelled() => Ok::<(), io::Error>(()),
                    res = write_ws_frame(&out_write, 0x8, &[]) => res,
                };
                break;
            }
            0x9 => {
                let _ = tokio::select! {
                    _ = cancel.cancelled() => Ok::<(), io::Error>(()),
                    res = write_ws_frame(&out_write, 0xA, &payload) => res,
                };
            }
            0xA => {}
            _ => {}
        }
    }
}

async fn ws_writer_task<S>(
    out_read: DuplexStream,
    out_write: Arc<AsyncMutex<WriteHalf<S>>>,
    cancel: dipi_ai::CancelToken,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut reader = BufReader::new(out_read);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = tokio::select! {
            _ = cancel.cancelled() => break,
            read = reader.read_until(b'\n', &mut line) => read,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_WS_FRAGMENTED_BYTES {
            break;
        }
        let write = tokio::select! {
            _ = cancel.cancelled() => break,
            write = write_ws_frame(&out_write, 0x1, &line) => write,
        };
        if write.is_err() {
            break;
        }
    }
    // Mirror AsyncWrite shutdown/EOF with a close frame; ignore failures if the
    // peer already closed or the stream was dropped.
    if !cancel.is_cancelled() {
        let _ = write_ws_frame(&out_write, 0x8, &[]).await;
    }
}

impl AsyncRead for WsStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.incoming).poll_read(cx, buf)
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.outgoing).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.outgoing).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.outgoing).poll_shutdown(cx)
    }
}

struct PrefixedStream<S> {
    prefix: std::io::Cursor<Vec<u8>>,
    inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let me = self.as_mut().get_mut();
        let pos = me.prefix.position() as usize;
        let data = me.prefix.get_ref();
        if pos < data.len() {
            let take = (data.len() - pos).min(buf.remaining());
            buf.put_slice(&data[pos..pos + take]);
            me.prefix.set_position((pos + take) as u64);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut me.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.as_mut().get_mut().inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.as_mut().get_mut().inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.as_mut().get_mut().inner).poll_shutdown(cx)
    }
}

async fn websocket_handshake<S>(
    stream: &mut S,
    target: &HostTarget,
    token: Option<&str>,
) -> Result<Vec<u8>, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let uuid = Uuid::new_v4();
    let key = base64::engine::general_purpose::STANDARD.encode(uuid.as_bytes());
    let mut request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n",
        target.path, target.host_header
    );
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        if token.contains(['\r', '\n']) {
            return Err("Invalid serve token".into());
        }
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("WebSocket handshake write failed: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("WebSocket handshake flush failed: {e}"))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("WebSocket handshake read failed: {e}"))?;
        if n == 0 {
            return Err("Remote serve closed connection during WebSocket handshake".into());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            if pos + 4 > 64 * 1024 {
                return Err("Remote serve sent oversized WebSocket handshake headers".into());
            }
            break;
        }
        if buf.len() > 64 * 1024 {
            return Err("Remote serve sent oversized WebSocket handshake headers".into());
        }
    }
    let header_end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
        .unwrap_or(buf.len());
    let leftover = buf[header_end..].to_vec();
    let text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let _http = parts.next();
    let status = parts.next().unwrap_or("");
    if status == "401" {
        return Err(
            "Remote serve rejected the auth token (set --token or DIPI_SERVE_TOKEN)".into(),
        );
    }
    if status != "101" {
        return Err(format!(
            "Remote serve rejected WebSocket upgrade ({status_line})"
        ));
    }
    let mut accept = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("sec-websocket-accept")
        {
            accept = Some(value.trim().to_string());
        }
    }
    let expected = ws_accept_key(&key);
    if accept.as_deref() != Some(expected.as_str()) {
        return Err("Remote serve returned an invalid WebSocket accept key".into());
    }
    Ok(leftover)
}

const WS_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

async fn connect_ws_target(raw_host: &str, token: Option<&str>) -> Result<WsStream, String> {
    let target = parse_host_url(raw_host)?;
    let stream = TcpStream::connect((target.host.as_str(), target.port))
        .await
        .map_err(|e| {
            format!(
                "cannot connect to dipi serve at {} ({}:{}): {e}",
                raw_host, target.host, target.port
            )
        })?;
    if target.tls {
        dipi_ai::install_crypto_provider();
        let config = rustls::ClientConfig::with_platform_verifier()
            .map_err(|e| format!("TLS configuration failed: {e}"))?;
        let connector = TlsConnector::from(Arc::new(config));
        let domain = ServerName::try_from(target.host.clone())
            .map_err(|e| format!("Invalid TLS server name {}: {e}", target.host))?;
        let mut tls = connector
            .connect(domain, stream)
            .await
            .map_err(|e| format!("TLS handshake with {} failed: {e}", target.host))?;
        let leftover = websocket_handshake(&mut tls, &target, token).await?;
        Ok(WsStream::new(PrefixedStream {
            prefix: std::io::Cursor::new(leftover),
            inner: tls,
        }))
    } else {
        let mut stream = stream;
        let leftover = websocket_handshake(&mut stream, &target, token).await?;
        Ok(WsStream::new(PrefixedStream {
            prefix: std::io::Cursor::new(leftover),
            inner: stream,
        }))
    }
}

async fn connect_ws_with_timeout(
    raw_host: &str,
    token: Option<&str>,
    timeout: std::time::Duration,
) -> Result<WsStream, String> {
    match tokio::time::timeout(timeout, connect_ws_target(raw_host, token)).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "Timed out connecting to dipi serve at {raw_host} after {}s",
            timeout.as_secs_f32()
        )),
    }
}

/// Connect to a remote `dipi serve --http` endpoint via WebSocket. Bare
/// `host:port` (or host) defaults to ws:// and port 8765; http/https map to
/// ws/wss with standard ports.
pub async fn connect_ws(raw_host: &str, token: Option<&str>) -> Result<WsStream, String> {
    connect_ws_with_timeout(raw_host, token, WS_CONNECT_TIMEOUT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_ws_stream_cancels_bridge_tasks_and_closes_socket() {
        let (client, mut server) = tokio::io::duplex(64);
        let ws = WsStream::new(client);
        drop(ws);
        let mut buf = [0u8; 1];
        let n = tokio::time::timeout(std::time::Duration::from_secs(1), server.read(&mut buf))
            .await
            .expect("bridge tasks should release the underlying stream")
            .unwrap();
        assert_eq!(n, 0, "peer should observe EOF after WsStream drop");
    }

    #[test]
    fn parse_host_variants() {
        let t = parse_host_url("127.0.0.1:8765").unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.tls, t.path.as_str()),
            ("127.0.0.1", 8765, false, "/ws")
        );
        let t = parse_host_url("localhost").unwrap();
        assert_eq!((t.port, t.path.as_str()), (8765, "/ws"));
        let t = parse_host_url("http://192.168.1.2:9000").unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.tls, t.path.as_str()),
            ("192.168.1.2", 9000, false, "/ws")
        );
        let t = parse_host_url("https://dipi.example.com/base/ws").unwrap();
        assert_eq!((t.port, t.tls, t.path.as_str()), (443, true, "/base/ws"));
        let t = parse_host_url("wss://[::1]:8443").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.tls), ("::1", 8443, true));
        assert!(parse_host_url("ftp://host").is_err());
        assert!(parse_host_url("host:notaport").is_err());
        assert!(parse_host_url("user@host:8765").is_err());
    }

    #[test]
    fn frame_mask_roundtrip() {
        let frame = ws_frame_masked(0x1, br#"{"type":"ping"}"#);
        assert_eq!(frame[0], 0x81);
        assert_eq!(frame[1] & 0x80, 0x80);
        let len = (frame[1] & 0x7f) as usize;
        let mask = &frame[2..6];
        let payload: Vec<u8> = frame[6..6 + len]
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask[i % 4])
            .collect();
        assert_eq!(payload, br#"{"type":"ping"}"#);
    }
    #[tokio::test]
    async fn frame_reader_enforces_masking_role() {
        let read = |bytes: Vec<u8>, expect: Option<bool>| async move {
            let (mut writer, mut reader) = tokio::io::duplex(1024);
            writer.write_all(&bytes).await.unwrap();
            writer.shutdown().await.unwrap();
            read_ws_frame_with_mask(&mut reader, expect).await
        };
        let unmasked = ws_frame(0x1, b"x");
        assert_eq!(
            read(unmasked.clone(), Some(true)).await,
            Err(WsReadError::Protocol)
        );
        assert!(matches!(
            read(unmasked, Some(false)).await,
            Ok(Some((true, 0x1, _)))
        ));
        let masked = ws_frame_masked(0x1, b"x");
        assert_eq!(
            read(masked.clone(), Some(false)).await,
            Err(WsReadError::Protocol)
        );
        assert!(matches!(
            read(masked, Some(true)).await,
            Ok(Some((true, 0x1, payload))) if payload == b"x"
        ));
    }

    #[tokio::test]
    async fn ws_stream_rejects_invalid_fragmentation_with_protocol_close() {
        let mut fragment_start = ws_frame(0x1, b"first");
        fragment_start[0] &= 0x7f;
        for (case, frames) in [
            (0, vec![ws_frame(0x0, b"orphan continuation")]),
            (
                1,
                vec![fragment_start, ws_frame(0x1, b"new data mid fragment")],
            ),
            (
                2,
                vec![
                    ws_frame(0x1, b"begin"),
                    ws_frame(0x0, b"middle"),
                    ws_frame(0x0, b"end"),
                ],
            ),
        ] {
            let (client, mut server) = tokio::io::duplex(4096);
            let ws = WsStream::new(client);
            for frame in &frames {
                server.write_all(frame).await.unwrap();
            }
            let (_, opcode, payload) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                read_ws_frame_with_mask(&mut server, Some(true)),
            )
            .await
            .unwrap_or_else(|_| panic!("close frame case {case}"))
            .unwrap()
            .expect("frame");
            assert_eq!(opcode, 0x8);
            assert_eq!(&payload[..2], &1002u16.to_be_bytes());
            drop(ws);
        }
    }

    #[tokio::test]
    async fn stalled_websocket_handshake_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });
        let started = std::time::Instant::now();
        let err = match connect_ws_with_timeout(
            &addr.to_string(),
            None,
            std::time::Duration::from_millis(120),
        )
        .await
        {
            Err(err) => err,
            Ok(_) => panic!("expected handshake timeout"),
        };
        assert!(err.contains("Timed out connecting"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}

#[cfg(test)]
mod eleventh_handshake_prefix_tests {
    use super::*;

    #[tokio::test]
    async fn handshake_rejects_oversized_headers_in_one_chunk() {
        let (mut client, mut server) = tokio::io::duplex(256 * 1024);
        let server_task = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let n = server.read(&mut buf).await.unwrap();
            let key_line = String::from_utf8_lossy(&buf[..n])
                .lines()
                .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap()
                .trim()
                .to_string();
            let accept = ws_accept_key(&key_line);
            let mut response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nX-Pad: "
            )
            .into_bytes();
            response.extend(std::iter::repeat_n(b'a', 70 * 1024));
            response.extend_from_slice(b"\r\n\r\n");
            server.write_all(&response).await.unwrap();
        });
        let target = parse_host_url("127.0.0.1:1").unwrap();
        let err = websocket_handshake(&mut client, &target, None)
            .await
            .unwrap_err();
        assert!(err.contains("oversized"), "{err}");
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn handshake_returns_bytes_after_header_terminator() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let server_task = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let n = server.read(&mut buf).await.unwrap();
            let key_line = String::from_utf8_lossy(&buf[..n])
                .lines()
                .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap()
                .trim()
                .to_string();
            let accept = ws_accept_key(&key_line);
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\nFIRST-FRAME"
            );
            server.write_all(response.as_bytes()).await.unwrap();
        });
        let target = parse_host_url("127.0.0.1:1").unwrap();
        let leftover = websocket_handshake(&mut client, &target, None)
            .await
            .unwrap();
        assert_eq!(leftover, b"FIRST-FRAME");
        server_task.await.unwrap();
    }
}
