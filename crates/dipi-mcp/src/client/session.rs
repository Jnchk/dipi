use super::http::*;
use super::jsonrpc::*;
use super::stdio::*;
use super::types::*;
use super::*;

#[allow(clippy::large_enum_variant)]
pub(crate) enum Transport {
    Stdio(StdioTransport),
    Http(HttpTransport),
}

fn poison_stdio_transport(s: &StdioTransport, reason: &str) {
    let mut closed = s.closed.lock().unwrap();
    if closed.is_none() {
        *closed = Some(reason.to_string());
    }
    drop(closed);
    for (_, tx) in s.pending.lock().unwrap().drain() {
        let _ = tx.send(Err(RpcFailure::Closed(reason.to_string())));
    }
    if let Some(pid) = s.pid {
        kill_process_group(pid, Signal::Kill);
    }
    s.reader_task.abort();
}

async fn write_stdio_line(
    s: &StdioTransport,
    line: &[u8],
    timeout_ms: u64,
    cancel: Option<&dipi_ai::CancelToken>,
) -> Result<(), RpcFailure> {
    let duration = Duration::from_millis(timeout_ms);
    let mut stdin = tokio::select! {
        _ = wait_cancel(cancel) => return Err(RpcFailure::Cancelled),
        result = tokio::time::timeout(duration, s.stdin.lock()) => match result {
            Ok(guard) => guard,
            Err(_) => return Err(RpcFailure::Timeout),
        },
    };
    let result = tokio::select! {
        _ = wait_cancel(cancel) => Err((RpcFailure::Cancelled, "MCP stdio write cancelled")),
        result = tokio::time::timeout(duration, async {
            stdin.write_all(line).await?;
            stdin.flush().await
        }) => match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err((
                RpcFailure::Closed(format!("MCP stdio write failed: {e}")),
                "MCP stdio write failed",
            )),
            Err(_) => Err((RpcFailure::Timeout, "MCP stdio write timed out")),
        },
    };
    if let Err((err, reason)) = result {
        // `write_all` is not cancel-safe: a partial JSON-RPC line may remain on
        // the child's stdin, so poison/close the transport instead of allowing
        // later writes to interleave into a corrupt stream.
        poison_stdio_transport(s, reason);
        return Err(err);
    }
    Ok(())
}

pub struct McpClient {
    pub(crate) name: String,
    pub(crate) transport: Transport,
    pub(crate) next_id: AtomicU64,
    pub(crate) timeout_ms: u64,
    pub(crate) info: ServerInfo,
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
                let client = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|e| {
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
                        reinit_lock: tokio::sync::Mutex::new(()),
                        reinit_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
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
        if let Transport::Http(h) = &client.transport {
            *h.protocol_version.lock().unwrap() = protocol_version.clone();
        }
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
                {
                    let mut pending = s.pending.lock().unwrap();
                    if let Some(reason) = s.closed.lock().unwrap().clone() {
                        return Err(RpcFailure::Closed(reason));
                    }
                    pending.insert(id, tx);
                }
                if let Err(err) = write_stdio_line(s, line.as_bytes(), timeout_ms, cancel).await {
                    s.pending.lock().unwrap().remove(&id);
                    return Err(err);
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
                    let epoch = h.reinit_epoch.load(std::sync::atomic::Ordering::SeqCst);
                    let _ = read_mcp_response_text(response, timeout_ms, "MCP HTTP 404 body read")
                        .await;
                    let _reinit_guard = h.reinit_lock.lock().await;
                    if h.reinit_epoch.load(std::sync::atomic::Ordering::SeqCst) == epoch {
                        self.http_reinitialize(h, timeout_ms).await?;
                        h.reinit_epoch
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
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
                    let mut found: Option<Result<Value, RpcFailure>> = None;
                    let result = tokio::time::timeout(
                        Duration::from_millis(timeout_ms),
                        dipi_ai::api::sse::consume_sse(
                            response,
                            &cancel,
                            Some(timeout_ms),
                            |event| {
                                if found.is_some() {
                                    return Ok(dipi_ai::api::sse::SseFlow::Stop);
                                }
                                let data = event.data.trim();
                                if !data.is_empty()
                                    && data != "[DONE]"
                                    && let Ok(v) = serde_json::from_str::<Value>(data)
                                    && v.get("id").and_then(|i| i.as_u64()) == Some(id)
                                {
                                    found = Some(
                                        if let Some(error) = v.get("error").filter(|e| !e.is_null())
                                        {
                                            Err(error_from_value(error))
                                        } else {
                                            Ok(v.get("result").cloned().unwrap_or(Value::Null))
                                        },
                                    );
                                    return Ok(dipi_ai::api::sse::SseFlow::Stop);
                                }
                                Ok(dipi_ai::api::sse::SseFlow::Continue)
                            },
                        ),
                    )
                    .await;
                    if let Some(res) = found {
                        return res;
                    }
                    let result = match result {
                        Ok(result) => result,
                        Err(_) => {
                            last_error = Some(RpcFailure::Timeout);
                            if attempt < 2 {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                continue;
                            }
                            break;
                        }
                    };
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
                    last_error = Some(RpcFailure::Transport(
                        "MCP SSE response did not contain a response for the request".into(),
                    ));
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                    break;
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
                if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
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
        let result = Box::pin(self.http_request(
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
        if let Some(version) = result
            .get("protocolVersion")
            .and_then(|v| v.as_str())
            .filter(|v| !v.trim().is_empty())
        {
            *h.protocol_version.lock().unwrap() = version.to_string();
        }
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
                match tokio::time::timeout(Duration::from_millis(self.timeout_ms), builder.send())
                    .await
                {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(e)) => {
                        last_error = Some(RpcFailure::Transport(format!(
                            "MCP HTTP notification failed: {e}"
                        )));
                        if attempt < 2 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                        break;
                    }
                    Err(_) => return Err(RpcFailure::Timeout),
                };
            let status = response.status();
            if status.is_success() || status.as_u16() == 202 {
                return Ok(());
            }
            let retryable =
                status.as_u16() == 408 || status.as_u16() == 429 || status.as_u16() >= 500;
            last_error = Some(RpcFailure::Transport(format!(
                "MCP HTTP notification failed with status {}",
                status.as_u16()
            )));
            if retryable && attempt < 2 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            break;
        }
        Err(last_error
            .unwrap_or_else(|| RpcFailure::Transport("MCP HTTP notification failed".into())))
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), RpcFailure> {
        match &self.transport {
            Transport::Stdio(s) => {
                let mut message = json!({"jsonrpc": "2.0", "method": method});
                if let Some(p) = params {
                    message["params"] = p;
                }
                let line = format!("{}\n", message);
                write_stdio_line(s, line.as_bytes(), self.timeout_ms, None).await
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
                for (_, tx) in s.pending.lock().unwrap().drain() {
                    let _ = tx.send(Err(RpcFailure::Closed("MCP client closed".into())));
                }
                if let Some(pid) = s.pid {
                    kill_process_group(pid, Signal::Term);
                }
                let _ = tokio::time::timeout(Duration::from_millis(100), async {
                    let mut stdin = s.stdin.lock().await;
                    let _ = stdin.shutdown().await;
                })
                .await;
                let mut child =
                    match tokio::time::timeout(Duration::from_millis(500), s.child.lock()).await {
                        Ok(child) => child,
                        Err(_) => {
                            if let Some(pid) = s.pid {
                                kill_process_group(pid, Signal::Kill);
                            }
                            s.reaped.store(true, std::sync::atomic::Ordering::SeqCst);
                            s.reader_task.abort();
                            return Ok(());
                        }
                    };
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
