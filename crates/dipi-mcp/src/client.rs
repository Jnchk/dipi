use crate::config::ResolvedTransport;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};

pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
pub const MAX_MCP_OUTPUT_BYTES: usize = 20 * 1024;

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
}

impl std::fmt::Display for RpcFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcFailure::Server { code, message, .. } => write!(f, "MCP error {code}: {message}"),
            RpcFailure::Transport(m) => write!(f, "{m}"),
            RpcFailure::Timeout => write!(f, "MCP request timed out"),
            RpcFailure::Closed(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for RpcFailure {}

type PendingMap = Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcFailure>>>>>;

struct StdioTransport {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pid: Option<u32>,
    pending: PendingMap,
    closed: Arc<StdMutex<Option<String>>>,
    stderr_tail: Arc<StdMutex<String>>,
    reader_task: tokio::task::JoinHandle<()>,
    stderr_task: tokio::task::JoinHandle<()>,
}

struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    session_id: Arc<StdMutex<Option<String>>>,
    protocol_version: Arc<StdMutex<String>>,
}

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

fn format_log_line(server: &str, level: &str, message: &str) -> String {
    let now = chrono::Utc::now().to_rfc3339();
    let message = dipi_ai::redact::redact_sensitive(message);
    format!("{now} [{server}] {level} {message}\n")
}

fn append_log(path: &Option<PathBuf>, line: &str) {
    let Some(path) = path else { return };
    let line = dipi_ai::redact::redact_sensitive(line);
    let line = line.as_str();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Rotate when the file grows past 5 MB.
    if let Ok(meta) = std::fs::metadata(path)
        && meta.len() > 5 * 1024 * 1024
    {
        let backup = path.with_extension("log.1");
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::rename(path, backup);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = file.write_all(line.as_bytes());
    }
}

impl McpClient {
    pub async fn connect(
        name: &str,
        transport: &ResolvedTransport,
        timeout_ms: u64,
        log_path: Option<PathBuf>,
    ) -> Result<Self, RpcFailure> {
        let (transport_impl, protocol_hint) = match transport {
            ResolvedTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let stdio = spawn_stdio(
                    name,
                    command,
                    args,
                    env,
                    cwd.as_deref(),
                    timeout_ms,
                    log_path.clone(),
                )?;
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
    pub fn stderr_tail(&self) -> String {
        match &self.transport {
            Transport::Stdio(s) => s.stderr_tail.lock().unwrap().clone(),
            _ => String::new(),
        }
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
    ) -> Result<Value, RpcFailure> {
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
                {
                    let mut stdin = s.stdin.lock().await;
                    if let Err(e) = stdin.write_all(line.as_bytes()).await {
                        return Err(RpcFailure::Closed(format!("MCP stdio write failed: {e}")));
                    }
                    if let Err(e) = stdin.flush().await {
                        return Err(RpcFailure::Closed(format!("MCP stdio flush failed: {e}")));
                    }
                }
                let (tx, rx) = oneshot::channel();
                s.pending.lock().unwrap().insert(id, tx);
                let wait = rx;
                match tokio::time::timeout(Duration::from_millis(timeout_ms), wait).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err(RpcFailure::Closed("MCP connection closed".into())),
                    Err(_) => {
                        s.pending.lock().unwrap().remove(&id);
                        Err(RpcFailure::Timeout)
                    }
                }
            }
            Transport::Http(h) => self.http_request(h, method, params, timeout_ms).await,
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
                match tokio::time::timeout(Duration::from_millis(timeout_ms), builder.send()).await
                {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(e)) => {
                        let err = RpcFailure::Transport(format!("MCP HTTP request failed: {e}"));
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
            if status.as_u16() == 408 || status.as_u16() == 429 || status.as_u16() >= 500 {
                let text = response.text().await.unwrap_or_default();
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
                let text = response.text().await.unwrap_or_default();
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
                let result =
                    dipi_ai::api::sse::consume_sse(response, &cancel, Some(timeout_ms), |event| {
                        let data = event.data.trim();
                        if !data.is_empty()
                            && data != "[DONE]"
                            && let Ok(v) = serde_json::from_str::<Value>(data)
                        {
                            values.push(v);
                        }
                        Ok(())
                    })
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
                            "MCP SSE response did not contain a response for the request".into(),
                        ));
                        if attempt < 2 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                        break;
                    }
                };
            }
            let text = match response.text().await {
                Ok(text) => text,
                Err(e) => {
                    last_error = Some(RpcFailure::Transport(format!(
                        "MCP HTTP body read failed: {e}"
                    )));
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
        Err(last_error.unwrap_or_else(|| RpcFailure::Transport("MCP HTTP request failed".into())))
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

    pub async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout_ms: Option<u64>,
    ) -> Result<Value, RpcFailure> {
        self.request_value(method, params, timeout_ms.unwrap_or(self.timeout_ms))
            .await
    }

    pub async fn list_tools(&self) -> Result<Vec<McpTool>, RpcFailure> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let params = cursor.as_ref().map(|c| json!({"cursor": c}));
            let result = self
                .request_value("tools/list", params, self.timeout_ms)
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
        let params = json!({"name": name, "arguments": if arguments.is_null() { json!({}) } else { arguments }});
        let result = self
            .request_value("tools/call", Some(params), self.timeout_ms)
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

    pub async fn list_resources(&self) -> Result<Vec<Value>, RpcFailure> {
        self.list_paginated("resources/list", "resources").await
    }

    pub async fn list_resource_templates(&self) -> Result<Vec<Value>, RpcFailure> {
        self.list_paginated("resources/templates/list", "resourceTemplates")
            .await
    }

    pub async fn read_resource(&self, uri: &str) -> Result<Value, RpcFailure> {
        let result = self
            .request_value("resources/read", Some(json!({"uri": uri})), self.timeout_ms)
            .await?;
        if result.get("contents").and_then(|v| v.as_array()).is_none() {
            return Err(RpcFailure::Transport(
                "Invalid MCP resources/read result".into(),
            ));
        }
        Ok(result)
    }

    pub async fn list_prompts(&self) -> Result<Vec<Value>, RpcFailure> {
        self.list_paginated("prompts/list", "prompts").await
    }

    pub async fn get_prompt(
        &self,
        name: &str,
        arguments: Option<Value>,
    ) -> Result<Value, RpcFailure> {
        let mut params = json!({"name": name});
        if let Some(args) = arguments {
            params["arguments"] = args;
        }
        self.request_value("prompts/get", Some(params), self.timeout_ms)
            .await
    }

    async fn list_paginated(&self, method: &str, key: &str) -> Result<Vec<Value>, RpcFailure> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let params = cursor.as_ref().map(|c| json!({"cursor": c}));
            let result = self.request_value(method, params, self.timeout_ms).await?;
            let page = result
                .get(key)
                .and_then(|v| v.as_array())
                .ok_or_else(|| RpcFailure::Transport(format!("Invalid MCP {method} result")))?;
            items.extend(page.iter().cloned());
            let next_cursor = result
                .get("nextCursor")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            match next_cursor {
                None => return Ok(items),
                Some(c) => {
                    if !seen.insert(c.clone()) {
                        return Err(RpcFailure::Transport(format!(
                            "MCP {method} returned duplicate cursor: {c}"
                        )));
                    }
                    cursor = Some(c);
                }
            }
        }
        Err(RpcFailure::Transport(format!(
            "MCP {method} exceeded 1000 pages"
        )))
    }

    pub async fn close(&mut self) -> Result<(), RpcFailure> {
        match &mut self.transport {
            Transport::Stdio(s) => {
                {
                    let mut stdin = s.stdin.lock().await;
                    let _ = stdin.shutdown().await;
                }
                if let Some(pid) = s.pid {
                    kill_process_group(pid, Signal::Term);
                }
                let _ = tokio::time::timeout(Duration::from_millis(500), s.child.wait()).await;
                if let Ok(Some(_)) = s.child.try_wait() {
                    // exited
                } else {
                    if let Some(pid) = s.pid {
                        kill_process_group(pid, Signal::Kill);
                    }
                    let _ = s.child.kill().await;
                }
                s.reader_task.abort();
                s.stderr_task.abort();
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

fn spawn_stdio(
    name: &str,
    command: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
    cwd: Option<&std::path::Path>,
    _timeout_ms: u64,
    log_path: Option<PathBuf>,
) -> Result<StdioTransport, RpcFailure> {
    let mut cmd = Command::new(command);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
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
    let stderr = child.stderr.take();
    let pending: PendingMap = Arc::new(StdMutex::new(HashMap::new()));
    let closed: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
    let stderr_tail: Arc<StdMutex<String>> = Arc::new(StdMutex::new(String::new()));

    let server_name = name.to_string();
    let pending_reader = pending.clone();
    let closed_reader = closed.clone();
    let log_path_reader = log_path.clone();
    let reader_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf).await {
                Ok(0) => break,
                Ok(_) => {
                    if buf.len() > 16 * 1024 * 1024 {
                        append_log(
                            &log_path_reader,
                            &format_log_line(&server_name, "error", "message exceeds 16MB"),
                        );
                        continue;
                    }
                    let line = String::from_utf8_lossy(&buf);
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let Ok(value) = serde_json::from_str::<Value>(line) else {
                        append_log(
                            &log_path_reader,
                            &format_log_line(
                                &server_name,
                                "warning",
                                &format!("invalid JSON-RPC line: {}", truncate_text(line, 200)),
                            ),
                        );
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

    let stderr_task = if let Some(mut err) = stderr {
        let stderr_tail_w = stderr_tail.clone();
        let name_w = name.to_string();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let mut carry = String::new();
            loop {
                match err.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        carry.push_str(&text);
                        while let Some(idx) = carry.find('\n') {
                            let line = carry[..idx].trim_end_matches('\r').to_string();
                            carry.drain(..=idx);
                            if !line.is_empty() {
                                append_log(&log_path, &format_log_line(&name_w, "info", &line));
                                let mut tail = stderr_tail_w.lock().unwrap();
                                tail.push_str(&line);
                                tail.push('\n');
                                if tail.len() > 64 * 1024 {
                                    let mut start = tail.len() - 64 * 1024;
                                    while start < tail.len() && !tail.is_char_boundary(start) {
                                        start += 1;
                                    }
                                    *tail = tail[start..].to_string();
                                }
                            }
                        }
                    }
                }
            }
            if !carry.trim().is_empty() {
                append_log(&log_path, &format_log_line(&name_w, "info", carry.trim()));
            }
        })
    } else {
        tokio::spawn(async {})
    };

    Ok(StdioTransport {
        child,
        stdin: Arc::new(Mutex::new(stdin)),
        pid,
        pending,
        closed,
        stderr_tail,
        reader_task,
        stderr_task,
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

/// Convert an MCP tools/call result into dipi-ai content with Pi's 20KB middle truncation.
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
    let path = std::env::temp_dir().join(format!(
        "dipi-mcp-{}-{}.txt",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let save_result = std::fs::write(&path, combined.as_bytes());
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
mod redaction_tests {
    use super::*;

    #[test]
    fn mcp_log_lines_redact_secrets() {
        let line = format_log_line(
            "srv",
            "info",
            "Authorization: Bearer secret-token {\"apiKey\":\"sk-1234567890abcdef\",\"data\":\"QUJDREVGR0g=\"}",
        );
        assert!(!line.contains("secret-token"), "{line}");
        assert!(!line.contains("sk-1234567890abcdef"), "{line}");
        assert!(!line.contains("QUJDREVGR0g="), "{line}");
        assert!(line.contains("<redacted>"), "{line}");
    }
}
