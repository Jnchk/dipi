use super::types::*;
use super::*;

pub(crate) struct HttpTransport {
    pub(crate) client: reqwest::Client,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) session_id: Arc<StdMutex<Option<String>>>,
    pub(crate) protocol_version: Arc<StdMutex<String>>,
}

pub(crate) async fn read_mcp_response_text(
    response: reqwest::Response,
    timeout_ms: u64,
    context: &str,
) -> Result<String, RpcFailure> {
    match tokio::time::timeout(Duration::from_millis(timeout_ms), response.text()).await {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(e)) => Err(RpcFailure::Transport(format!("{context} failed: {e}"))),
        Err(_) => Err(RpcFailure::Timeout),
    }
}

pub(crate) async fn wait_cancel(cancel: Option<&dipi_ai::CancelToken>) {
    match cancel {
        Some(cancel) => cancel.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}
