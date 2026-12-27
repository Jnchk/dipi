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
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;
use uuid::Uuid;

pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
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

pub(crate) fn ws_accept_key(key: &str) -> String {
    let combined = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha1(combined.as_bytes()))
}

pub(crate) fn ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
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

pub(crate) fn ws_frame_masked(opcode: u8, payload: &[u8]) -> Vec<u8> {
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

/// Read one complete WebSocket frame from any async byte stream.
pub(crate) async fn read_ws_frame<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> Option<(bool, u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await.ok()?;
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0f;
    let masked = head[1] & 0x80 != 0;
    let mut len = (head[1] & 0x7f) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await.ok()?;
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await.ok()?;
        len = u64::from_be_bytes(ext);
    }
    if len > 32 * 1024 * 1024 {
        return None;
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).await.ok()?;
    }
    let mut payload = vec![0u8; len as usize];
    if len > 0 {
        stream.read_exact(&mut payload).await.ok()?;
    }
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Some((fin, opcode, payload))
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

enum WsOutgoing {
    Text(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

/// Newline-delimited JSON byte stream carried over WebSocket text frames.
/// `RemoteSession::from_stream` can use this exactly like a local socket/pipe.
pub struct WsStream {
    incoming: mpsc::UnboundedReceiver<Vec<u8>>,
    pending: Vec<u8>,
    outgoing: mpsc::UnboundedSender<WsOutgoing>,
    write_buf: Vec<u8>,
}

impl WsStream {
    pub fn new<S>(stream: S) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (read_half, mut write_half) = tokio::io::split(stream);
        let (in_tx, in_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsOutgoing>();
        let out_for_reader = out_tx.clone();
        tokio::spawn(async move {
            ws_reader_task(read_half, in_tx, out_for_reader).await;
        });
        tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                let frame = match msg {
                    WsOutgoing::Text(payload) => ws_frame_masked(0x1, &payload),
                    WsOutgoing::Pong(payload) => ws_frame_masked(0xA, &payload),
                    WsOutgoing::Close => ws_frame_masked(0x8, &[]),
                };
                if write_half.write_all(&frame).await.is_err() {
                    break;
                }
                if write_half.flush().await.is_err() {
                    break;
                }
            }
        });
        Self {
            incoming: in_rx,
            pending: Vec::new(),
            outgoing: out_tx,
            write_buf: Vec::new(),
        }
    }
}

async fn ws_reader_task<S>(
    mut read_half: ReadHalf<S>,
    in_tx: mpsc::UnboundedSender<Vec<u8>>,
    out_tx: mpsc::UnboundedSender<WsOutgoing>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut fragmented: Vec<u8> = Vec::new();
    loop {
        let Some((fin, opcode, payload)) = read_ws_frame(&mut read_half).await else {
            break;
        };
        match opcode {
            0x1 | 0x2 => {
                if fin {
                    if opcode == 0x1 && in_tx.send(payload).is_err() {
                        break;
                    }
                } else {
                    fragmented = payload;
                }
            }
            0x0 => {
                if fragmented.len().saturating_add(payload.len()) > 32 * 1024 * 1024 {
                    break;
                }
                fragmented.extend_from_slice(&payload);
                if fin {
                    let text = std::mem::take(&mut fragmented);
                    if in_tx.send(text).is_err() {
                        break;
                    }
                }
            }
            0x8 => {
                let _ = out_tx.send(WsOutgoing::Close);
                break;
            }
            0x9 => {
                let _ = out_tx.send(WsOutgoing::Pong(payload));
            }
            0xA => {}
            _ => {}
        }
    }
}

impl AsyncRead for WsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while this.pending.is_empty() {
            match this.incoming.poll_recv(cx) {
                Poll::Ready(Some(mut data)) => {
                    if data.is_empty() {
                        continue;
                    }
                    data.push(b'\n');
                    this.pending = data;
                }
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
        let n = this.pending.len().min(buf.remaining());
        if n > 0 {
            buf.put_slice(&this.pending[..n]);
            this.pending.drain(..n);
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        this.write_buf.extend_from_slice(buf);
        while let Some(pos) = this.write_buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = this.write_buf.drain(..=pos).collect();
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                continue;
            }
            if this.outgoing.send(WsOutgoing::Text(line)).is_err() {
                return Poll::Ready(Err(io::Error::from(io::ErrorKind::BrokenPipe)));
            }
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let _ = this.outgoing.send(WsOutgoing::Close);
        Poll::Ready(Ok(()))
    }
}

async fn websocket_handshake<S>(
    stream: &mut S,
    target: &HostTarget,
    token: Option<&str>,
) -> Result<(), String>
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
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 64 * 1024 {
            return Err("Remote serve sent oversized WebSocket handshake headers".into());
        }
    }
    let text = String::from_utf8_lossy(&buf);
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
    Ok(())
}

/// Connect to a remote `dipi serve --http` endpoint via WebSocket. Bare
/// `host:port` (or host) defaults to ws:// and port 8765; http/https map to
/// ws/wss with standard ports.
pub async fn connect_ws(raw_host: &str, token: Option<&str>) -> Result<WsStream, String> {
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
        websocket_handshake(&mut tls, &target, token).await?;
        Ok(WsStream::new(tls))
    } else {
        let mut stream = stream;
        websocket_handshake(&mut stream, &target, token).await?;
        Ok(WsStream::new(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
