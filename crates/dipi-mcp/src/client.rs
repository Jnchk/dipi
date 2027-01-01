use crate::config::ResolvedTransport;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};

pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
pub const MAX_MCP_OUTPUT_BYTES: usize = 20 * 1024;
const MAX_STDIO_LINE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpTool {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Value,
    #[serde(rename = "outputSchema", default)]
    pub output_schema: Option<Value>,
    #[serde(default)]
    pub annotations: Option<Value>,
    #[serde(default)]
    pub execution: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpPromptArgument {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpPrompt {
    #[serde(default)]
    pub server: String,
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub arguments: Vec<McpPromptArgument>,
}

#[derive(Debug, Clone)]
pub struct McpPromptMessage {
    pub role: String,
    pub content: Value,
}

#[derive(Debug, Clone)]
pub struct McpPromptResult {
    pub description: Option<String>,
    pub messages: Vec<McpPromptMessage>,
}

#[derive(Debug, Clone, Default)]
pub struct CallToolResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
    pub raw: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub title: Option<String>,
    pub protocol_version: String,
    pub capabilities: Value,
    pub instructions: Option<String>,
}

#[derive(Debug, Clone)]
pub enum RpcFailure {
    Server {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    Transport(String),
    Timeout,
    Closed(String),
    Cancelled,
}

impl std::fmt::Display for RpcFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcFailure::Server { code, message, .. } => write!(f, "MCP error {code}: {message}"),
            RpcFailure::Transport(m) => write!(f, "{m}"),
            RpcFailure::Timeout => write!(f, "MCP request timed out"),
            RpcFailure::Closed(m) => write!(f, "{m}"),
            RpcFailure::Cancelled => write!(f, "Operation aborted"),
        }
    }
}
impl std::error::Error for RpcFailure {}

type PendingMap = Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcFailure>>>>>;

struct StdioTransport {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    pid: Option<u32>,
    pending: PendingMap,
    closed: Arc<StdMutex<Option<String>>>,
    reader_task: tokio::task::JoinHandle<()>,
    reaped: std::sync::atomic::AtomicBool,
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        self.reader_task.abort();
        if !self.reaped.load(std::sync::atomic::Ordering::SeqCst)
            && let Some(pid) = self.pid
        {
            kill_process_group(pid, Signal::Kill);
        }
    }
}

struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    session_id: Arc<StdMutex<Option<String>>>,
    protocol_version: Arc<StdMutex<String>>,
}

#[allow(clippy::large_enum_variant)]
enum Transport {
    Stdio(StdioTransport),
    Http(HttpTransport),
}

pub struct McpClient {
    name: String,
    transport: Transport,
    next_id: AtomicU64,
    timeout_ms: u64,
    info: ServerInfo,
}

async fn read_mcp_response_text(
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

async fn wait_cancel(cancel: Option<&dipi_ai::CancelToken>) {
    match cancel {
        Some(cancel) => cancel.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

impl McpClient {
    pub async fn connect(
        name: &str,
        transport: &ResolvedTransport,
        timeout_ms: u64,
    ) -> Result<Self, RpcFailure> {
        let (transport_impl, protocol_hint) = match transport {
            ResolvedTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let stdio = spawn_stdio(name, command, args, env, cwd.as_deref())?;
                (Transport::Stdio(stdio), LATEST_PROTOCOL_VERSION.to_string())
            }
            ResolvedTransport::Http { url, headers } => {
                dipi_ai::install_crypto_provider();
                let client = reqwest::Client::builder().build().map_err(|e| {
                    RpcFailure::Transport(format!("Failed to create HTTP client: {e}"))
                })?;
                (
                    Transport::Http(HttpTransport {
                        client,
                        url: url.clone(),
                        headers: headers.clone(),
                        session_id: Arc::new(StdMutex::new(None)),
                        protocol_version: Arc::new(StdMutex::new(
                            LATEST_PROTOCOL_VERSION.to_string(),
                        )),
                    }),
                    LATEST_PROTOCOL_VERSION.to_string(),
                )
            }
        };
        let mut client = Self {
            name: name.to_string(),
            transport: transport_impl,
            next_id: AtomicU64::new(1),
            timeout_ms,
            info: ServerInfo {
                protocol_version: protocol_hint,
                ..Default::default()
            },
        };
        let result = client
            .request_value(
                "initialize",
                Some(json!({
                    "protocolVersion": LATEST_PROTOCOL_VERSION,
                    "capabilities": {"roots": {"listChanged": false}},
                    "clientInfo": {"name": "dipi", "version": env!("CARGO_PKG_VERSION")}
                })),
                timeout_ms,
                None,
            )
            .await?;
        let protocol_version = result
            .get("protocolVersion")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                RpcFailure::Transport(
                    "Invalid MCP initialize result: missing protocolVersion".into(),
                )
            })?
            .to_string();
        let server_info = result
            .get("serverInfo")
            .and_then(|v| v.as_object())
            .ok_or_else(|| {
                RpcFailure::Transport("Invalid MCP initialize result: missing serverInfo".into())
            })?;
        let info_name = server_info
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let version = server_info
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if info_name.is_empty() || version.is_empty() {
            return Err(RpcFailure::Transport(
                "Invalid MCP initialize result: serverInfo.name/version required".into(),
            ));
        }
        let capabilities = result.get("capabilities").cloned().ok_or_else(|| {
            RpcFailure::Transport("Invalid MCP initialize result: missing capabilities".into())
        })?;
        let instructions = result
            .get("instructions")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        client.info = ServerInfo {
            name: info_name,
            version,
            title: server_info
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            protocol_version,
            capabilities,
            instructions,
        };
        // notifications/initialized
        if let Err(e) = client.notify("notifications/initialized", None).await {
            let _ = client.close().await;
            return Err(e);
        }
        Ok(client)
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn info(&self) -> &ServerInfo {
        &self.info
    }
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
    pub fn is_connected(&self) -> bool {
        match &self.transport {
            Transport::Stdio(s) => s.closed.lock().unwrap().is_none(),
            Transport::Http(_) => true,
        }
    }

    async fn request_value(
        &self,
        method: &str,
        params: Option<Value>,
        timeout_ms: u64,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> Result<Value, RpcFailure> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(RpcFailure::Cancelled);
        }
        match &self.transport {
            Transport::Stdio(s) => {
                if let Some(reason) = s.closed.lock().unwrap().clone() {
                    return Err(RpcFailure::Closed(reason));
                }
                let id = self.next_id.fetch_add(1, Ordering::SeqCst);
                let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
                if let Some(p) = params {
                    message["params"] = p;
                }
                let line = format!("{}\n", message);
                let (tx, rx) = oneshot::channel();
                s.pending.lock().unwrap().insert(id, tx);
                {
                    let mut stdin = s.stdin.lock().await;
                    if let Err(e) = stdin.write_all(line.as_bytes()).await {
                        s.pending.lock().unwrap().remove(&id);
                        return Err(RpcFailure::Closed(format!("MCP stdio write failed: {e}")));
                    }
                    if let Err(e) = stdin.flush().await {
                        s.pending.lock().unwrap().remove(&id);
                        return Err(RpcFailure::Closed(format!("MCP stdio flush failed: {e}")));
                    }
                }
                let mut wait =
                    Box::pin(tokio::time::timeout(Duration::from_millis(timeout_ms), rx));
                let result = tokio::select! {
                    _ = wait_cancel(cancel) => Err(RpcFailure::Cancelled),
                    result = &mut wait => match result {
                        Ok(Ok(result)) => result,
                        Ok(Err(_)) => Err(RpcFailure::Closed("MCP connection closed".into())),
                        Err(_) => Err(RpcFailure::Timeout),
                    },
                };
                if matches!(
                    result,
                    Err(RpcFailure::Cancelled) | Err(RpcFailure::Timeout)
                ) {
                    s.pending.lock().unwrap().remove(&id);
                }
                result
            }
            Transport::Http(h) => {
                tokio::select! {
                    _ = wait_cancel(cancel) => Err(RpcFailure::Cancelled),
                    result = self.http_request(h, method, params, timeout_ms) => result,
                }
            }
        }
    }

    async fn http_request(
        &self,
        h: &HttpTransport,
        method: &str,
        params: Option<Value>,
        timeout_ms: u64,
    ) -> Result<Value, RpcFailure> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(p) = params {
            message["params"] = p;
        }
        let mut reinitialized = false;
        'request: loop {
            let mut last_error = None;
            for attempt in 0..3 {
                let mut builder = h
                    .client
                    .post(&h.url)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .header(
                        "mcp-protocol-version",
                        h.protocol_version.lock().unwrap().clone(),
                    )
                    .json(&message);
                if let Some(session) = h.session_id.lock().unwrap().clone() {
                    builder = builder.header("mcp-session-id", session);
                }
                for (k, v) in &h.headers {
                    builder = builder.header(k.as_str(), v.as_str());
                }
                let response =
                    match tokio::time::timeout(Duration::from_millis(timeout_ms), builder.send())
                        .await
                    {
                        Ok(Ok(resp)) => resp,
                        Ok(Err(e)) => {
                            let err =
                                RpcFailure::Transport(format!("MCP HTTP request failed: {e}"));
                            last_error = Some(err);
                            if attempt < 2 {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                continue;
                            }
                            break;
                        }
                        Err(_) => return Err(RpcFailure::Timeout),
                    };
                if let Some(session) = response
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                {
                    *h.session_id.lock().unwrap() = Some(session.to_string());
                }
                let status = response.status();
                if status.as_u16() == 404 && method != "initialize" && !reinitialized {
                    reinitialized = true;
                    let _ =
                        tokio::time::timeout(Duration::from_millis(timeout_ms), response.bytes())
                            .await;
                    self.http_reinitialize(h, timeout_ms).await?;
                    continue 'request;
                }
                if status.as_u16() == 408 || status.as_u16() == 429 || status.as_u16() >= 500 {
                    let text =
                        read_mcp_response_text(response, timeout_ms, "MCP HTTP error body read")
                            .await
                            .unwrap_or_default();
                    last_error = Some(RpcFailure::Transport(format!(
                        "MCP HTTP request failed with status {}: {}",
                        status.as_u16(),
                        truncate_text(&text, 500)
                    )));
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                    break;
                }
                if status.as_u16() == 202 || status.as_u16() == 204 {
                    return Ok(Value::Null);
                }
                if !status.is_success() {
                    let text =
                        read_mcp_response_text(response, timeout_ms, "MCP HTTP error body read")
                            .await
                            .unwrap_or_default();
                    // Error bodies may carry JSON-RPC error details.
                    if let Ok(v) = serde_json::from_str::<Value>(&text)
                        && let Some(err) = v.get("error")
                        && let Some(msg) = err.get("message").and_then(|m| m.as_str())
                    {
                        return Err(RpcFailure::Server {
                            code: err.get("code").and_then(|c| c.as_i64()).unwrap_or(-1),
                            message: msg.to_string(),
                            data: err.get("data").cloned(),
                        });
                    }
                    return Err(RpcFailure::Transport(format!(
                        "MCP HTTP request failed with status {}: {}",
                        status.as_u16(),
                        truncate_text(&text, 500)
                    )));
                }
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if content_type.contains("text/event-stream") {
                    let cancel = dipi_ai::CancelToken::new();
                    let mut values = Vec::new();
                    let result = dipi_ai::api::sse::consume_sse(
                        response,
                        &cancel,
                        Some(timeout_ms),
                        |event| {
                            let data = event.data.trim();
                            if !data.is_empty()
                                && data != "[DONE]"
                                && let Ok(v) = serde_json::from_str::<Value>(data)
                            {
                                values.push(v);
                            }
                            Ok(())
                        },
                    )
                    .await;
                    if let Err(e) = result {
                        last_error = Some(RpcFailure::Transport(format!(
                            "MCP SSE read failed: {}",
                            e.message
                        )));
                        if attempt < 2 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                        break;
                    }
                    let found = values.into_iter().find_map(|v| {
                        if v.get("id").and_then(|i| i.as_u64()) == Some(id) {
                            if let Some(error) = v.get("error") {
                                return Some(Err(error_from_value(error)));
                            }
                            return Some(Ok(v.get("result").cloned().unwrap_or(Value::Null)));
                        }
                        None
                    });
                    return match found {
                        Some(res) => res,
                        None => {
                            last_error = Some(RpcFailure::Transport(
                                "MCP SSE response did not contain a response for the request"
                                    .into(),
                            ));
                            if attempt < 2 {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                continue;
                            }
                            break;
                        }
                    };
                }
                let text = match read_mcp_response_text(response, timeout_ms, "MCP HTTP body read")
                    .await
                {
                    Ok(text) => text,
                    Err(e) => {
                        if matches!(e, RpcFailure::Timeout) {
                            return Err(e);
                        }
                        last_error = Some(e);
                        if attempt < 2 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                        break;
                    }
                };
                if text.trim().is_empty() {
                    return Ok(Value::Null);
                }
                let value: Value = match serde_json::from_str(&text) {
                    Ok(value) => value,
                    Err(e) => {
                        last_error = Some(RpcFailure::Transport(format!(
                            "Invalid MCP HTTP response JSON: {e}: {}",
                            truncate_text(&text, 200)
                        )));
                        if attempt < 2 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                        break;
                    }
                };
                let value = match normalize_batch_response(value, id) {
                    Ok(value) => value,
                    Err(err) => {
                        last_error = Some(err);
                        if attempt < 2 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                        break;
                    }
                };
                if let Some(error) = value.get("error") {
                    return Err(error_from_value(error));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            return Err(last_error
                .unwrap_or_else(|| RpcFailure::Transport("MCP HTTP request failed".into())));
        }
    }

    async fn http_reinitialize(
        &self,
        h: &HttpTransport,
        timeout_ms: u64,
    ) -> Result<(), RpcFailure> {
        *h.session_id.lock().unwrap() = None;
        let _ = Box::pin(self.http_request(
            h,
            "initialize",
            Some(json!({
                "protocolVersion": LATEST_PROTOCOL_VERSION,
                "capabilities": {"roots": {"listChanged": false}},
                "clientInfo": {"name": "dipi", "version": env!("CARGO_PKG_VERSION")}
            })),
            timeout_ms,
        ))
        .await?;
        self.notify_http(h, "notifications/initialized", None).await
    }

    async fn notify_http(
        &self,
        h: &HttpTransport,
        method: &str,
        params: Option<Value>,
    ) -> Result<(), RpcFailure> {
        let mut message = json!({"jsonrpc": "2.0", "method": method});
        if let Some(p) = params {
            message["params"] = p;
        }
        let mut builder = h
            .client
            .post(&h.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header(
                "mcp-protocol-version",
                h.protocol_version.lock().unwrap().clone(),
            )
            .json(&message);
        if let Some(session) = h.session_id.lock().unwrap().clone() {
            builder = builder.header("mcp-session-id", session);
        }
        for (k, v) in &h.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        match tokio::time::timeout(Duration::from_millis(self.timeout_ms), builder.send()).await {
            Ok(Ok(resp)) if resp.status().is_success() || resp.status().as_u16() == 202 => Ok(()),
            Ok(Ok(resp)) => Err(RpcFailure::Transport(format!(
                "MCP HTTP notification failed with status {}",
                resp.status().as_u16()
            ))),
            Ok(Err(e)) => Err(RpcFailure::Transport(format!(
                "MCP HTTP notification failed: {e}"
            ))),
            Err(_) => Err(RpcFailure::Timeout),
        }
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), RpcFailure> {
        match &self.transport {
            Transport::Stdio(s) => {
                let mut message = json!({"jsonrpc": "2.0", "method": method});
                if let Some(p) = params {
                    message["params"] = p;
                }
                let line = format!("{}\n", message);
                let mut stdin = s.stdin.lock().await;
                stdin
                    .write_all(line.as_bytes())
                    .await
                    .map_err(|e| RpcFailure::Closed(format!("MCP stdio write failed: {e}")))?;
                stdin
                    .flush()
                    .await
                    .map_err(|e| RpcFailure::Closed(format!("MCP stdio flush failed: {e}")))?;
                Ok(())
            }
            Transport::Http(h) => self.notify_http(h, method, params).await,
        }
    }

    pub async fn list_tools(&self) -> Result<Vec<McpTool>, RpcFailure> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let params = cursor.as_ref().map(|c| json!({"cursor": c}));
            let result = self
                .request_value("tools/list", params, self.timeout_ms, None)
                .await?;
            let items = result
                .get("tools")
                .and_then(|v| v.as_array())
                .ok_or_else(|| RpcFailure::Transport("Invalid MCP tools/list result".into()))?;
            for item in items {
                let tool: McpTool = serde_json::from_value(item.clone())
                    .map_err(|e| RpcFailure::Transport(format!("Invalid MCP tool entry: {e}")))?;
                if tool.name.is_empty() || !tool.input_schema.is_object() {
                    return Err(RpcFailure::Transport(
                        "Invalid entry in MCP tools/list result".into(),
                    ));
                }
                tools.push(tool);
            }
            let next_cursor = result
                .get("nextCursor")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            match next_cursor {
                None => return Ok(tools),
                Some(c) => {
                    if !seen.insert(c.clone()) {
                        return Err(RpcFailure::Transport(format!(
                            "MCP tools/list returned duplicate cursor: {c}"
                        )));
                    }
                    cursor = Some(c);
                }
            }
        }
        Err(RpcFailure::Transport(
            "MCP tools/list exceeded 1000 pages".into(),
        ))
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> Result<CallToolResult, RpcFailure> {
        self.call_tool_with_cancel(name, arguments, None).await
    }

    pub async fn call_tool_with_cancel(
        &self,
        name: &str,
        arguments: Value,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> Result<CallToolResult, RpcFailure> {
        let params = json!({"name": name, "arguments": if arguments.is_null() { json!({}) } else { arguments }});
        let result = self
            .request_value("tools/call", Some(params), self.timeout_ms, cancel)
            .await?;
        let content = result
            .get("content")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if result.get("content").is_some() && !result.get("content").unwrap().is_array() {
            return Err(RpcFailure::Transport(
                "Invalid MCP tools/call result".into(),
            ));
        }
        Ok(CallToolResult {
            content,
            structured_content: result.get("structuredContent").cloned(),
            is_error: result
                .get("isError")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            raw: result,
        })
    }

    pub async fn list_prompts(&self) -> Result<Vec<McpPrompt>, RpcFailure> {
        let mut prompts = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let params = cursor.as_ref().map(|c| json!({"cursor": c}));
            let result = self
                .request_value("prompts/list", params, self.timeout_ms, None)
                .await?;
            let page = result
                .get("prompts")
                .and_then(|v| v.as_array())
                .ok_or_else(|| RpcFailure::Transport("Invalid MCP prompts/list result".into()))?;
            for item in page {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .ok_or_else(|| {
                        RpcFailure::Transport("Invalid MCP prompt entry: missing name".into())
                    })?
                    .to_string();
                let mut arguments = Vec::new();
                if let Some(args) = item.get("arguments") {
                    let arr = args.as_array().ok_or_else(|| {
                        RpcFailure::Transport("Invalid MCP prompt entry: arguments".into())
                    })?;
                    for arg in arr {
                        let arg_name = arg
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|n| !n.is_empty())
                            .ok_or_else(|| {
                                RpcFailure::Transport(
                                    "Invalid MCP prompt argument: missing name".into(),
                                )
                            })?
                            .to_string();
                        arguments.push(McpPromptArgument {
                            name: arg_name,
                            description: arg
                                .get("description")
                                .and_then(|v| v.as_str())
                                .map(str::to_string),
                            required: arg
                                .get("required")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false),
                        });
                    }
                }
                prompts.push(McpPrompt {
                    server: String::new(),
                    name,
                    title: item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    description: item
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    arguments,
                });
            }
            let next_cursor = result
                .get("nextCursor")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            match next_cursor {
                None => return Ok(prompts),
                Some(c) => {
                    if !seen.insert(c.clone()) {
                        return Err(RpcFailure::Transport(format!(
                            "MCP prompts/list returned duplicate cursor: {c}"
                        )));
                    }
                    cursor = Some(c);
                }
            }
        }
        Err(RpcFailure::Transport(
            "MCP prompts/list exceeded 1000 pages".into(),
        ))
    }

    pub async fn get_prompt(
        &self,
        name: &str,
        arguments: Option<Value>,
    ) -> Result<McpPromptResult, RpcFailure> {
        self.get_prompt_with_cancel(name, arguments, None).await
    }

    pub async fn get_prompt_with_cancel(
        &self,
        name: &str,
        arguments: Option<Value>,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> Result<McpPromptResult, RpcFailure> {
        let mut params = json!({"name": name});
        if let Some(args) = arguments {
            params["arguments"] = args;
        }
        let result = self
            .request_value("prompts/get", Some(params), self.timeout_ms, cancel)
            .await?;
        let messages = result
            .get("messages")
            .and_then(|v| v.as_array())
            .ok_or_else(|| RpcFailure::Transport("Invalid MCP prompts/get result".into()))?;
        let mut parsed = Vec::new();
        for msg in messages {
            let role = msg
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("user")
                .to_string();
            let content = msg.get("content").cloned().ok_or_else(|| {
                RpcFailure::Transport("Invalid MCP prompt message: missing content".into())
            })?;
            parsed.push(McpPromptMessage { role, content });
        }
        Ok(McpPromptResult {
            description: result
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            messages: parsed,
        })
    }

    pub async fn close(&self) -> Result<(), RpcFailure> {
        match &self.transport {
            Transport::Stdio(s) => {
                *s.closed.lock().unwrap() = Some("MCP client closed".into());
                {
                    let mut stdin = s.stdin.lock().await;
                    let _ = stdin.shutdown().await;
                }
                if let Some(pid) = s.pid {
                    kill_process_group(pid, Signal::Term);
                }
                let mut child = s.child.lock().await;
                let exited = tokio::time::timeout(Duration::from_millis(500), child.wait())
                    .await
                    .ok()
                    .and_then(|res| res.ok())
                    .is_some();
                if !exited {
                    if let Some(pid) = s.pid {
                        kill_process_group(pid, Signal::Kill);
                    }
                    let _ = child.kill().await;
                    let _ = child.try_wait();
                }
                s.reaped.store(true, Ordering::SeqCst);
                s.reader_task.abort();
                Ok(())
            }
            Transport::Http(_) => Ok(()),
        }
    }
}

#[derive(Clone, Copy)]
enum Signal {
    Term,
    Kill,
}

fn kill_process_group(pid: u32, signal: Signal) {
    #[cfg(unix)]
    {
        let raw = match signal {
            Signal::Term => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        };
        let _ = signal;
        unsafe {
            libc::kill(-(pid as i32), raw);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = signal;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output();
    }
    let _ = pid;
}

fn error_from_value(error: &Value) -> RpcFailure {
    let code = error.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
    let message = error
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap_or("Unknown MCP error")
        .to_string();
    RpcFailure::Server {
        code,
        message,
        data: error.get("data").cloned(),
    }
}

fn normalize_batch_response(value: Value, id: u64) -> Result<Value, RpcFailure> {
    if let Some(arr) = value.as_array() {
        for item in arr {
            if item.get("id").and_then(|i| i.as_u64()) == Some(id) {
                return Ok(item.clone());
            }
        }
        return Err(RpcFailure::Transport(
            "MCP response did not contain a matching id".into(),
        ));
    }
    Ok(value)
}

fn truncate_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max).collect();
        s.push_str("...");
        s
    }
}

async fn read_stdio_line<R>(reader: &mut R, line: &mut Vec<u8>) -> std::io::Result<bool>
where
    R: AsyncBufRead + Unpin,
{
    line.clear();
    let mut overflow = false;
    loop {
        let (consume, has_newline, eof) = {
            let buf = reader.fill_buf().await?;
            if buf.is_empty() {
                (0, false, true)
            } else {
                let newline = buf.iter().position(|b| *b == b'\n');
                let end = newline.map(|i| i + 1).unwrap_or(buf.len());
                let content_end = newline.unwrap_or(end);
                if !overflow {
                    let content = &buf[..content_end];
                    if line.len().saturating_add(content.len()) > MAX_STDIO_LINE_BYTES {
                        overflow = true;
                        line.clear();
                    } else {
                        line.extend_from_slice(content);
                    }
                }
                (end, newline.is_some(), false)
            }
        };
        if eof {
            return Ok(!line.is_empty());
        }
        reader.consume(consume);
        if has_newline {
            if overflow {
                line.clear();
            }
            return Ok(true);
        }
    }
}

fn spawn_stdio(
    name: &str,
    command: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&std::path::Path>,
) -> Result<StdioTransport, RpcFailure> {
    let mut cmd = Command::new(command);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    if !env.is_empty() {
        cmd.envs(env);
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| {
        RpcFailure::Transport(format!("Failed to start MCP server \"{name}\": {e}"))
    })?;
    let pid = child.id();
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| RpcFailure::Transport("MCP stdio stdin unavailable".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RpcFailure::Transport("MCP stdio stdout unavailable".into()))?;
    let pending: PendingMap = Arc::new(StdMutex::new(HashMap::new()));
    let closed: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));

    let pending_reader = pending.clone();
    let closed_reader = closed.clone();
    let reader_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            match read_stdio_line(&mut reader, &mut buf).await {
                Ok(false) => break,
                Ok(true) => {
                    if buf.is_empty() {
                        continue;
                    }
                    let line = String::from_utf8_lossy(&buf);
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let Ok(value) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    let Some(id) = value.get("id").and_then(|v| v.as_u64()) else {
                        continue;
                    };
                    let sender = pending_reader.lock().unwrap().remove(&id);
                    if let Some(tx) = sender {
                        let outcome = if let Some(error) = value.get("error") {
                            Err(error_from_value(error))
                        } else {
                            Ok(value.get("result").cloned().unwrap_or(Value::Null))
                        };
                        let _ = tx.send(outcome);
                    }
                }
                Err(e) => {
                    *closed_reader.lock().unwrap() = Some(format!("MCP stdio read failed: {e}"));
                    break;
                }
            }
        }
        let reason = closed_reader
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "MCP connection closed".to_string());
        let mut pending = pending_reader.lock().unwrap();
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(RpcFailure::Closed(reason.clone())));
        }
        if closed_reader.lock().unwrap().is_none() {
            *closed_reader.lock().unwrap() = Some(reason);
        }
    });

    Ok(StdioTransport {
        child: Mutex::new(child),
        stdin: Arc::new(Mutex::new(stdin)),
        pid,
        pending,
        closed,
        reader_task,
        reaped: std::sync::atomic::AtomicBool::new(false),
    })
}

// ============================================================================
// Model-facing result conversion
// ============================================================================

fn block_to_content(block: &Value) -> Vec<dipi_ai::ContentBlock> {
    let kind = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "text" => vec![dipi_ai::ContentBlock::text(
            block
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )],
        "image" => {
            let data = block.get("data").and_then(|v| v.as_str()).unwrap_or("");
            let mime = block
                .get("mimeType")
                .and_then(|v| v.as_str())
                .unwrap_or("image/png");
            vec![dipi_ai::ContentBlock::image(data, mime)]
        }
        "audio" => vec![dipi_ai::ContentBlock::text(format!(
            "[audio {} omitted]",
            block
                .get("mimeType")
                .and_then(|v| v.as_str())
                .unwrap_or("audio")
        ))],
        "resource_link" => {
            let uri = block.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let name = block.get("name").and_then(|v| v.as_str()).unwrap_or(uri);
            let mut text = format!("{name}: {uri}");
            if let Some(desc) = block.get("description").and_then(|v| v.as_str()) {
                text.push_str(&format!(" - {desc}"));
            }
            vec![dipi_ai::ContentBlock::text(format!(
                "[Resource {uri} \"{name}\"{}]",
                if let Some(m) = block.get("mimeType").and_then(|v| v.as_str()) {
                    format!(" ({m})")
                } else {
                    String::new()
                }
            ))]
        }
        "resource" => {
            let Some(resource) = block.get("resource") else {
                return vec![];
            };
            let uri = resource.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let mime = resource.get("mimeType").and_then(|v| v.as_str());
            if let Some(text) = resource.get("text").and_then(|v| v.as_str()) {
                return vec![dipi_ai::ContentBlock::text(text.to_string())];
            }
            if let Some(blob) = resource.get("blob").and_then(|v| v.as_str()) {
                if mime.is_some_and(|m| m.starts_with("image/")) {
                    return vec![dipi_ai::ContentBlock::image(
                        blob,
                        mime.unwrap_or("image/png"),
                    )];
                }
                if mime.is_some_and(|m| m.starts_with("text/") || m == "application/json") {
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(blob)
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_default();
                    return vec![dipi_ai::ContentBlock::text(decoded)];
                }
                return vec![dipi_ai::ContentBlock::text(format!(
                    "[binary resource {uri} ({}) omitted]",
                    mime.unwrap_or("unknown type")
                ))];
            }
            vec![]
        }
        _ => vec![dipi_ai::ContentBlock::text(format!(
            "[unsupported MCP content {kind}]"
        ))],
    }
}

fn sanitize_prompt_field(text: &str) -> String {
    let redacted = dipi_ai::redact::redact_sensitive(text);
    let mut out = String::new();
    for c in redacted.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn sanitize_prompt_content(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let mut out = obj.clone();
    if let Some(text) = out.get("text").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(text);
        out.insert("text".into(), Value::String(clean));
    }
    if let Some(resource) = out.get_mut("resource").and_then(|v| v.as_object_mut()) {
        if let Some(text) = resource.get("text").and_then(|v| v.as_str()) {
            let clean = sanitize_prompt_field(text);
            resource.insert("text".into(), Value::String(clean));
        }
        if let Some(uri) = resource.get("uri").and_then(|v| v.as_str()) {
            let clean = sanitize_prompt_field(uri);
            resource.insert("uri".into(), Value::String(clean));
        }
    }
    if let Some(uri) = out.get("uri").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(uri);
        out.insert("uri".into(), Value::String(clean));
    }
    if let Some(name) = out.get("name").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(name);
        out.insert("name".into(), Value::String(clean));
    }
    if let Some(desc) = out.get("description").and_then(|v| v.as_str()) {
        let clean = sanitize_prompt_field(desc);
        out.insert("description".into(), Value::String(clean));
    }
    Value::Object(out)
}

fn prompt_result_blocks(result: &McpPromptResult) -> Vec<(String, dipi_ai::ContentBlock)> {
    let mut blocks = Vec::new();
    for msg in &result.messages {
        let role = if msg.role.trim().is_empty() {
            "user".to_string()
        } else {
            msg.role.trim().to_string()
        };
        let content = sanitize_prompt_content(&msg.content);
        for block in block_to_content(&content) {
            blocks.push((role.clone(), block));
        }
    }
    blocks
}

/// Convert an MCP prompts/get result into model-facing content with 20KB middle truncation.
pub fn prompt_result_to_content(
    result: &McpPromptResult,
) -> (Vec<dipi_ai::ContentBlock>, Option<String>) {
    let mut content_values = Vec::new();
    for (role, block) in prompt_result_blocks(result) {
        match block {
            dipi_ai::ContentBlock::Text { text, .. } => {
                content_values.push(json!({"type": "text", "text": format!("[{role}] {text}")}));
            }
            dipi_ai::ContentBlock::Image { data, mime_type } => {
                content_values.push(json!({"type": "image", "data": data, "mimeType": mime_type}));
            }
            _ => {}
        }
    }
    let raw = CallToolResult {
        content: content_values,
        structured_content: None,
        is_error: false,
        raw: Value::Null,
    };
    call_result_to_content("prompt", &raw)
}

/// Render an MCP prompt result as bounded plain text plus any image attachments.
pub fn prompt_result_parts(result: &McpPromptResult) -> (String, Vec<(String, String)>) {
    let mut text_parts = Vec::new();
    let mut images = Vec::new();
    for (role, block) in prompt_result_blocks(result) {
        match block {
            dipi_ai::ContentBlock::Text { text, .. } => {
                if result.messages.len() > 1 {
                    text_parts.push(format!("[{role}] {text}"));
                } else {
                    text_parts.push(text);
                }
            }
            dipi_ai::ContentBlock::Image { data, mime_type } => {
                images.push((data, mime_type));
            }
            _ => {}
        }
    }
    let mut joined = text_parts.join("\n\n");
    if joined.len() > MAX_MCP_OUTPUT_BYTES {
        let half = MAX_MCP_OUTPUT_BYTES / 2;
        let mut head_end = half;
        while head_end > 0 && !joined.is_char_boundary(head_end) {
            head_end -= 1;
        }
        let mut tail_start = joined.len() - (MAX_MCP_OUTPUT_BYTES - half);
        while tail_start < joined.len() && !joined.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        let removed = joined[head_end..tail_start].chars().count();
        joined = format!(
            "{}…{removed} chars truncated…{}",
            &joined[..head_end],
            &joined[tail_start..]
        );
    }
    (joined, images)
}

/// Convert an MCP tools/call result into dipi-ai content with 20KB middle truncation.
pub fn call_result_to_content(
    server: &str,
    result: &CallToolResult,
) -> (Vec<dipi_ai::ContentBlock>, Option<String>) {
    let mut content: Vec<dipi_ai::ContentBlock> = Vec::new();
    if result.content.is_empty() {
        if let Some(structured) = &result.structured_content {
            let text = serde_json::to_string_pretty(structured).unwrap_or_default();
            content.push(dipi_ai::ContentBlock::text(text));
        }
    } else {
        for block in &result.content {
            content.extend(block_to_content(block));
        }
    }
    let combined = content
        .iter()
        .filter_map(|b| b.as_text())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = server;
    if combined.len() <= MAX_MCP_OUTPUT_BYTES {
        return (content, None);
    }
    let buf = combined.as_bytes();
    let half = MAX_MCP_OUTPUT_BYTES / 2;
    let mut head_end = half;
    while head_end > 0 && !combined.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = buf.len() - (MAX_MCP_OUTPUT_BYTES - half);
    while tail_start < buf.len() && !combined.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let head = &combined[..head_end];
    let tail = &combined[tail_start..];
    let removed_chars = combined[head_end..tail_start].chars().count();
    let truncated = format!("{head}…{removed_chars} chars truncated…{tail}");
    let total_lines = combined.lines().count();
    let temp_dir = std::env::temp_dir();
    dipi_ai::util::prune_temp_outputs(&temp_dir, "dipi-mcp-", 64);
    let path = temp_dir.join(format!(
        "dipi-mcp-{}-{}.txt",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let save_result = dipi_ai::util::write_private_file(&path, combined.as_bytes());
    let saved = save_result.is_ok();
    let where_msg = match &save_result {
        Ok(()) => format!(
            "\n\n[Full output: {} (read it with offset/limit)]",
            path.display()
        ),
        Err(e) => format!("\n\n[Could not save the full output: {e}]"),
    };
    let tokens = combined.len().div_ceil(4);
    let warning = format!(
        "Warning: truncated output (original token count: {tokens})\nTotal output lines: {total_lines}\n\n{truncated}{where_msg}"
    );
    let mut new_content = vec![dipi_ai::ContentBlock::text(warning)];
    for block in content {
        if block.is_image() {
            new_content.push(block);
        }
    }
    let full_path = if saved {
        Some(path.to_string_lossy().into_owned())
    } else {
        None
    };
    (new_content, full_path)
}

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
