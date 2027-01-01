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
