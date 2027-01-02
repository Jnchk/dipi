use super::types::*;
use super::*;

pub(crate) struct HttpTransport {
    pub(crate) client: reqwest::Client,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) session_id: Arc<StdMutex<Option<String>>>,
    pub(crate) protocol_version: Arc<StdMutex<String>>,
    pub(crate) reinit_lock: tokio::sync::Mutex<()>,
    pub(crate) reinit_epoch: Arc<std::sync::atomic::AtomicU64>,
}

pub(crate) const MAX_MCP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub(crate) async fn read_mcp_response_text(
    mut response: reqwest::Response,
    timeout_ms: u64,
    context: &str,
) -> Result<String, RpcFailure> {
    let work = async {
        let mut body = Vec::new();
        loop {
            let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| RpcFailure::Transport(format!("{context} failed: {e}")))?
            else {
                break;
            };
            if body.len().saturating_add(chunk.len()) > MAX_MCP_RESPONSE_BYTES {
                return Err(RpcFailure::Transport(format!(
                    "MCP HTTP response too large (> {MAX_MCP_RESPONSE_BYTES} bytes)"
                )));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), work).await {
        Ok(result) => result,
        Err(_) => Err(RpcFailure::Timeout),
    }
}

pub(crate) async fn wait_cancel(cancel: Option<&dipi_ai::CancelToken>) {
    match cancel {
        Some(cancel) => cancel.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}
