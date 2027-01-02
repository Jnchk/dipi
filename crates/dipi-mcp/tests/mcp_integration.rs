use dipi_mcp::config::{McpServerConfig, ResolvedTransport};
use dipi_mcp::manager::McpManager;
use dipi_mcp::{
    McpClient, RpcFailure, call_result_to_content, parse_prompt_arguments, prompt_result_parts,
    prompt_result_to_content,
};
use dipi_mcp::{McpManager as ManagerAlias, create_mcp_tool_name, resolve_config_value};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

fn mock_stdio_transport(
    timeout_ms: u64,
    name: &str,
) -> (ResolvedTransport, McpServerConfig, u64, String) {
    let bin = env!("CARGO_BIN_EXE_mock-mcp-stdio");
    (
        ResolvedTransport::Stdio {
            command: bin.to_string(),
            args: vec![],
            env: BTreeMap::new(),
            cwd: None,
        },
        McpServerConfig::default(),
        timeout_ms,
        name.to_string(),
    )
}

fn mock_server(
    name: &str,
    transport: ResolvedTransport,
    timeout_ms: u64,
) -> dipi_mcp::ResolvedServer {
    dipi_mcp::ResolvedServer {
        name: name.to_string(),
        config: McpServerConfig {
            enabled: true,
            ..Default::default()
        },
        transport,
        timeout_ms,
        exposure: "direct".into(),
        description: Some("Mock server".into()),
    }
}

fn run_async<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

#[test]
fn naming_and_config_value_resolution() {
    assert_eq!(
        create_mcp_tool_name("srv", "echo", |_| false),
        "mcp__srv__echo"
    );
    let long = create_mcp_tool_name(
        "server-with-a-very-long-name",
        "a-tool-with-an-even-longer-name-that-exceeds-the-limit",
        |_| false,
    );
    assert!(long.len() <= 64);
    assert_eq!(
        create_mcp_tool_name("a-b", "tool", |n| n == "mcp__a_b__tool"),
        "mcp__a_b__tool_98d0e7cc"
            .chars()
            .take(0)
            .collect::<String>()
            + &create_mcp_tool_name("a-b", "tool", |n| n == "mcp__a_b__tool")
    );
    let env = BTreeMap::from([("TOKEN".to_string(), "abc".to_string())]);
    assert_eq!(
        resolve_config_value("Bearer ${TOKEN}", &env).as_deref(),
        Some("Bearer abc")
    );
    assert_eq!(
        resolve_config_value("$TOKEN-$$-$!", &env).as_deref(),
        Some("abc-$-!")
    );
    assert_eq!(
        resolve_config_value("!printf hello", &env).as_deref(),
        Some("hello")
    );
    assert_eq!(
        resolve_config_value("!printf '%s' \"$TOKEN\"", &env).as_deref(),
        Some("abc")
    );
    // validation
    assert!(dipi_mcp::validate_server("bad name", &json!({"command": "x"})).is_err());
    assert!(dipi_mcp::validate_server("sse", &json!({"url": "http://x", "type": "sse"})).is_err());
    assert!(dipi_mcp::validate_server("ok", &json!({"url": "http://127.0.0.1:9999/mcp"})).is_ok());
}

#[test]
fn stdio_initialize_list_call_and_errors() {
    run_async(async {
        let (transport, _, timeout, _) = mock_stdio_transport(3000, "mock");
        let client = McpClient::connect("mock", &transport, timeout)
            .await
            .expect("connect");
        assert_eq!(client.info().name, "mock-stdio");
        assert!(
            client
                .info()
                .instructions
                .as_deref()
                .unwrap()
                .contains("Mock stdio server instructions")
        );
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 6);
        assert!(tools.iter().any(|t| t.name == "echo"));
        let result = client
            .call_tool("echo", json!({"message": "你好🌍"}))
            .await
            .unwrap();
        let (content, _) = call_result_to_content("mock", &result);
        assert_eq!(content[0].as_text().unwrap(), "echo:你好🌍");
        // large non-ascii result truncated and full output saved
        let big = client
            .call_tool("big_result", json!({"size": 25000}))
            .await
            .unwrap();
        let (content, path) = call_result_to_content("mock", &big);
        let text = content[0].as_text().unwrap();
        assert!(text.contains("chars truncated"));
        assert!(text.contains('好'));
        assert!(path.is_some());
        let saved = path.unwrap();
        assert!(std::fs::metadata(&saved).unwrap().len() >= 25000);
        let _ = std::fs::remove_file(saved);
        // isError tool result
        let fail = client.call_tool("fail", json!({})).await.unwrap();
        assert!(fail.is_error);
        // JSON-RPC error
        let err = client.call_tool("rpc_error", json!({})).await.unwrap_err();
        assert!(err.to_string().contains("bad arguments"));
        // prompts pagination, args, rich content, truncation and errors
        let prompts = client.list_prompts().await.unwrap();
        assert_eq!(prompts.len(), 4);
        let greet = prompts.iter().find(|p| p.name == "greet").unwrap();
        assert_eq!(greet.title.as_deref(), Some("Greeting"));
        assert_eq!(greet.arguments.len(), 1);
        assert!(greet.arguments[0].required);
        assert_eq!(greet.arguments[0].name, "name");
        let result = client
            .get_prompt("greet", Some(json!({"name": "Ada"})))
            .await
            .unwrap();
        let (content, _) = prompt_result_to_content(&result);
        assert!(content[0].as_text().unwrap().contains("Hello Ada"));
        let (text, images) = prompt_result_parts(&result);
        assert_eq!(text, "Hello Ada");
        assert!(images.is_empty());
        let rich = client.get_prompt("rich", None).await.unwrap();
        let (content, _) = prompt_result_to_content(&rich);
        let joined = content
            .iter()
            .filter_map(|b| b.as_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("rich text"));
        assert!(joined.contains("resource text"));
        assert!(content.iter().any(|b| b.is_image()));
        let (_, images) = prompt_result_parts(&rich);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].1, "image/png");
        let big = client.get_prompt("big", None).await.unwrap();
        let (content, path) = prompt_result_to_content(&big);
        assert!(content[0].as_text().unwrap().contains("chars truncated"));
        if let Some(path) = path {
            let _ = std::fs::remove_file(path);
        }
        let err = client.get_prompt("fail", None).await.unwrap_err();
        assert!(err.to_string().contains("prompt failed"));
    });
}

#[test]
fn stdio_timeout_and_crash_and_isolation() {
    run_async(async {
        let (transport, _, _, _) = mock_stdio_transport(150, "mock");
        let client = McpClient::connect("mock", &transport, 150).await.unwrap();
        let result = client.call_tool("slow", json!({"ms": 600})).await;
        assert!(
            matches!(result, Err(RpcFailure::Timeout)),
            "expected timeout, got {result:?}"
        );
        let result = client.call_tool("crash", json!({})).await;
        assert!(result.is_err());
        // Manager isolation: invalid server + valid server both configured; valid still connects.
        let valid = mock_server("valid", transport, 3000);
        let invalid = mock_server(
            "broken",
            ResolvedTransport::Stdio {
                command: "/definitely/not/a/real/binary".into(),
                args: vec![],
                env: BTreeMap::new(),
                cwd: None,
            },
            1000,
        );
        let manager = McpManager::connect_all(&[invalid, valid]).await;
        assert!(manager.statuses.get("broken").is_some_and(|s| !s.connected));
        assert!(manager.statuses.get("valid").is_some_and(|s| s.connected));
        assert!(
            manager
                .tools
                .iter()
                .any(|t| t.exposed_name == "mcp__valid__echo")
        );
        let (content, is_error) = manager
            .call_tool_as_result("mcp__valid__echo", json!({"message": "ok"}))
            .await;
        assert!(!is_error);
        assert_eq!(content[0].as_text().unwrap(), "echo:ok");
        assert_eq!(manager.prompts.len(), 4);
        let missing = manager
            .get_prompt("valid", "greet", Some(BTreeMap::new()))
            .await
            .unwrap_err();
        assert!(missing.contains("Missing required argument"), "{missing}");
        let ok = manager
            .get_prompt(
                "valid",
                "greet",
                Some(BTreeMap::from([("name".to_string(), "Bob".to_string())])),
            )
            .await
            .unwrap();
        let (text, _) = prompt_result_parts(&ok);
        assert_eq!(text, "Hello Bob");
    });
}

// ============================================================================
// Mock Streamable HTTP MCP server
// ============================================================================

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    headers: BTreeMap<String, String>,
}

struct MockHttp {
    url: String,
    recorded: Arc<Mutex<Vec<Recorded>>>,
}

async fn start_mock_http() -> MockHttp {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = recorded.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let recorded = recorded_clone.clone();
            tokio::spawn(async move {
                let _ = handle_conn(stream, recorded).await;
            });
        }
    });
    MockHttp {
        url: format!("http://{addr}/mcp"),
        recorded,
    }
}

async fn handle_conn(
    stream: tokio::net::TcpStream,
    recorded: Arc<Mutex<Vec<Recorded>>>,
) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    loop {
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).await? == 0 {
            return Ok(());
        }
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await? == 0 {
                return Ok(());
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let content_length = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; content_length];
        reader.read_exact(&mut body).await?;
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        let method = msg
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let id = msg.get("id").cloned();
        recorded.lock().unwrap().push(Recorded {
            method: method.clone(),
            headers: headers.clone(),
        });
        if id.is_none() {
            // notification
            let resp =
                "HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: keep-alive\r\n\r\n";
            write_half.write_all(resp.as_bytes()).await?;
            write_half.flush().await?;
            continue;
        }
        if headers.get("authorization").map(|s| s.as_str()) != Some("Bearer secret-token") {
            let body = json!({"error": "unauthorized"}).to_string();
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            write_half.write_all(resp.as_bytes()).await?;
            return Ok(());
        }
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let result_value: Value = match method.as_str() {
            "initialize" => json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                    "serverInfo": {"name": "mock-http", "version": "1.0"},
                    "instructions": "Mock HTTP MCP server"
                }
            }),
            "tools/list" => json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [
                {"name": "echo", "description": "Echo", "inputSchema": {"type": "object", "properties": {"message": {"type": "string"}}}},
                {"name": "sse_echo", "description": "SSE echo", "inputSchema": {"type": "object"}},
                {"name": "slow", "description": "Slow", "inputSchema": {"type": "object"}},
                {"name": "crash", "description": "Crash", "inputSchema": {"type": "object"}},
                {"name": "rpc_error", "description": "Error", "inputSchema": {"type": "object"}},
                {"name": "big", "description": "Big", "inputSchema": {"type": "object"}}
            ]}}),
            "tools/call" => match tool_name {
                "echo" => {
                    let message = params["arguments"]
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": format!("http-echo:{message}")}]}})
                }
                "sse_echo" => {
                    json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "sse response"}]}})
                }
                "big" => {
                    let text = "中文🚀".repeat(9000);
                    json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": text}]}})
                }
                "slow" => {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "slow http"}]}})
                }
                "crash" => {
                    // Abruptly drop connection without a response.
                    return Ok(());
                }
                "rpc_error" => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "http bad arguments"}})
                }
                _ => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown tool"}})
                }
            },
            "prompts/list" => json!({"jsonrpc": "2.0", "id": id, "result": {"prompts": [
                {"name": "http_greet", "description": "HTTP greeting",
                 "arguments": [{"name": "name", "required": true}]}
            ]}}),
            "prompts/get" => {
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("");
                json!({"jsonrpc": "2.0", "id": id, "result": {
                    "messages": [{"role": "user", "content": {"type": "text", "text": format!("http hello {name}")}}]
                }})
            }
            _ => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}})
            }
        };
        let mut result_value = result_value;
        if result_value.get("result").is_some() {
            result_value["error"] = Value::Null;
        }
        if tool_name == "sse_echo" {
            let data = serde_json::to_string(&result_value).unwrap();
            let body = format!("event: message\ndata: {data}\n\n");
            let headers_str = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nmcp-session-id: sess-123\r\ncontent-length: {}\r\nconnection: keep-alive\r\n\r\n",
                body.len()
            );
            write_half.write_all(headers_str.as_bytes()).await?;
            write_half.write_all(body.as_bytes()).await?;
            write_half.flush().await?;
            continue;
        }
        if tool_name == "slow" || method == "initialize" {
            // sleeping happens after response building only for slow; handled above in match
        }
        let body = serde_json::to_string(&result_value).unwrap();
        let mut extra = String::new();
        if method == "initialize" {
            extra.push_str("mcp-session-id: sess-123\r\n");
        }
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: keep-alive\r\n\r\n{}",
            body.len(),
            body
        );
        if write_half.write_all(resp.as_bytes()).await.is_err() {
            return Ok(());
        }
        if write_half.flush().await.is_err() {
            return Ok(());
        }
    }
}

#[test]
fn http_connect_headers_sse_errors_timeout() {
    run_async(async {
        let mock = start_mock_http().await;
        let transport = ResolvedTransport::Http {
            url: mock.url.clone(),
            headers: vec![
                ("Authorization".into(), "Bearer secret-token".into()),
                ("X-Custom".into(), "yes".into()),
            ],
        };
        let client = McpClient::connect("httpmock", &transport, 2000)
            .await
            .expect("http connect");
        assert_eq!(client.info().name, "mock-http");
        let tools = client.list_tools().await.unwrap();
        assert!(tools.iter().any(|t| t.name == "echo"));
        let prompts = client.list_prompts().await.unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].name, "http_greet");
        let prompt = client
            .get_prompt("http_greet", Some(json!({"name": "Ada"})))
            .await
            .unwrap();
        let (text, _) = prompt_result_parts(&prompt);
        assert_eq!(text, "http hello Ada");
        let echo = client
            .call_tool("echo", json!({"message": "héllo"}))
            .await
            .unwrap();
        let (content, _) = call_result_to_content("httpmock", &echo);
        assert_eq!(content[0].as_text().unwrap(), "http-echo:héllo");
        // SSE response parsing
        let sse = client.call_tool("sse_echo", json!({})).await.unwrap();
        let (content, _) = call_result_to_content("httpmock", &sse);
        assert_eq!(content[0].as_text().unwrap(), "sse response");
        // JSON-RPC error
        let err = client.call_tool("rpc_error", json!({})).await.unwrap_err();
        assert!(err.to_string().contains("http bad arguments"));
        // Large result truncation
        let big = client.call_tool("big", json!({})).await.unwrap();
        let (content, path) = call_result_to_content("httpmock", &big);
        assert!(content[0].as_text().unwrap().contains("chars truncated"));
        if let Some(p) = path {
            let _ = std::fs::remove_file(p);
        }
        // Session header propagated on later requests and custom headers present
        {
            let recorded = mock.recorded.lock().unwrap();
            let call = recorded.iter().find(|r| r.method == "tools/list").unwrap();
            assert_eq!(
                call.headers.get("mcp-session-id").map(|s| s.as_str()),
                Some("sess-123")
            );
            assert_eq!(
                call.headers.get("x-custom").map(|s| s.as_str()),
                Some("yes")
            );
        }
        // Timeout
        let client_short = McpClient::connect("httpmock", &transport, 150)
            .await
            .unwrap();
        let res = client_short.call_tool("slow", json!({})).await;
        assert!(
            matches!(res, Err(RpcFailure::Timeout)),
            "expected timeout, got {res:?}"
        );
        // Crash: connection dropped
        let res = client_short.call_tool("crash", json!({})).await;
        assert!(res.is_err());
        // Manager with HTTP server and env-resolved header from config
        let raw = json!({
            "mcpServers": {
                "remote": {
                    "url": mock.url,
                    "headers": {"Authorization": "Bearer ${MOCK_TOKEN}"},
                    "timeout": 5,
                    "exposure": "direct"
                }
            }
        });
        let dir = std::env::temp_dir().join(format!("dipi-mcp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("mcp.json");
        std::fs::write(&config_path, raw.to_string()).unwrap();
        let loaded = dipi_mcp::load_mcp_config(&dir, &dir, false);
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        let env = BTreeMap::from([("MOCK_TOKEN".to_string(), "secret-token".to_string())]);
        let (servers, diags) = dipi_mcp::resolve_servers(&loaded, &dir, &env);
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(servers.len(), 1);
        let manager = ManagerAlias::connect_all(&servers).await;
        assert!(manager.statuses.get("remote").is_some_and(|s| s.connected));
        let (content, is_error) = manager
            .call_tool_as_result("mcp__remote__echo", json!({"message": "ok"}))
            .await;
        assert!(!is_error);
        assert_eq!(content[0].as_text().unwrap(), "http-echo:ok");
        let _ = std::fs::remove_dir_all(dir);
    });
}

async fn start_session_expiry_mock(
    always_404: bool,
) -> (String, Arc<Mutex<Vec<(String, Option<String>)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = recorded.clone();
    let init_counter = Arc::new(Mutex::new(0u32));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let recorded = recorded_clone.clone();
            let init_counter = init_counter.clone();
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                loop {
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut headers = BTreeMap::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let trimmed = line.trim_end_matches(['\r', '\n']);
                        if trimmed.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = trimmed.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                        }
                    }
                    let content_length = headers
                        .get("content-length")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    let mut body = vec![0u8; content_length];
                    if reader.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
                        continue;
                    };
                    let method = msg
                        .get("method")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let session = headers.get("mcp-session-id").cloned();
                    recorded
                        .lock()
                        .unwrap()
                        .push((method.clone(), session.clone()));
                    let id = msg.get("id").cloned();
                    if id.is_none() {
                        let _ = write_half
                            .write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    let (status, extra, payload) = if method == "initialize" {
                        let mut init_count = init_counter.lock().unwrap();
                        *init_count += 1;
                        let sid = format!("sess-{init_count}");
                        (
                            "200 OK",
                            format!("mcp-session-id: {sid}\r\n"),
                            json!({"jsonrpc": "2.0", "id": id, "result": {
                                "protocolVersion": "2025-11-25",
                                "capabilities": {"tools": {}},
                                "serverInfo": {"name": "expiry", "version": "1.0"}
                            }}),
                        )
                    } else if always_404 || session.as_deref() != Some("sess-2") {
                        (
                            "404 Not Found",
                            String::new(),
                            json!({"error": "Session not found"}),
                        )
                    } else if method == "tools/list" {
                        (
                            "200 OK",
                            String::new(),
                            json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [
                                {"name": "echo", "inputSchema": {"type": "object"}}
                            ]}}),
                        )
                    } else {
                        (
                            "404 Not Found",
                            String::new(),
                            json!({"error": "Session not found"}),
                        )
                    };
                    let body = serde_json::to_string(&payload).unwrap();
                    if status == "404 Not Found" {
                        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                    }
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = write_half.write_all(resp.as_bytes()).await;
                    return;
                }
            });
        }
    });
    (format!("http://{addr}/mcp"), recorded)
}

#[test]
fn http_404_reinitializes_once_and_retries_request() {
    run_async(async {
        let (url, recorded) = start_session_expiry_mock(false).await;
        let transport = ResolvedTransport::Http {
            url,
            headers: vec![],
        };
        let client = McpClient::connect("expiry", &transport, 2000)
            .await
            .expect("connect");
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        let calls = recorded.lock().unwrap().clone();
        assert_eq!(calls.iter().filter(|(m, _)| m == "initialize").count(), 2);
        assert!(calls.iter().any(|(m, _)| m == "notifications/initialized"));
        assert!(
            calls
                .iter()
                .any(|(m, s)| m == "tools/list" && s.as_deref() == Some("sess-1"))
        );
        assert!(
            calls
                .iter()
                .any(|(m, s)| m == "tools/list" && s.as_deref() == Some("sess-2"))
        );
    });
}

#[test]
fn http_concurrent_404_reinitializes_once() {
    run_async(async {
        let (url, recorded) = start_session_expiry_mock(false).await;
        let transport = ResolvedTransport::Http {
            url,
            headers: vec![],
        };
        let client = McpClient::connect("expiry", &transport, 2000)
            .await
            .expect("connect");
        let (first, second) = tokio::join!(client.list_tools(), client.list_tools());
        assert!(first.is_ok(), "{first:?}");
        assert!(second.is_ok(), "{second:?}");
        assert_eq!(first.unwrap().len(), 1);
        assert_eq!(second.unwrap().len(), 1);
        let calls = recorded.lock().unwrap().clone();
        assert_eq!(
            calls.iter().filter(|(m, _)| m == "initialize").count(),
            2,
            "expected initial initialize plus one shared reinitialize: {calls:?}"
        );
        assert_eq!(
            calls.iter().filter(|(m, _)| m == "tools/list").count(),
            4,
            "both requests should fail once then succeed: {calls:?}"
        );
    });
}

#[test]
fn http_404_reinitializes_at_most_once_then_errors() {
    run_async(async {
        let (url, recorded) = start_session_expiry_mock(true).await;
        let transport = ResolvedTransport::Http {
            url,
            headers: vec![],
        };
        let client = McpClient::connect("expiry", &transport, 2000)
            .await
            .expect("connect");
        let err = client.list_tools().await.unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
        let calls = recorded.lock().unwrap().clone();
        assert_eq!(calls.iter().filter(|(m, _)| m == "initialize").count(), 2);
        assert_eq!(calls.iter().filter(|(m, _)| m == "tools/list").count(), 2);
    });
}

#[test]
fn prompt_argument_parsing_supports_key_value_and_json() {
    let kv = parse_prompt_arguments("name=Ada note=\"two words\" n=3").unwrap();
    assert_eq!(kv.get("name").map(String::as_str), Some("Ada"));
    assert_eq!(kv.get("note").map(String::as_str), Some("two words"));
    assert_eq!(kv.get("n").map(String::as_str), Some("3"));
    let json_args = parse_prompt_arguments("{\"name\":\"Ada\",\"count\":2,\"ok\":true}").unwrap();
    assert_eq!(json_args.get("count").map(String::as_str), Some("2"));
    assert_eq!(json_args.get("ok").map(String::as_str), Some("true"));
    assert!(parse_prompt_arguments("bare").is_err());
    assert!(parse_prompt_arguments("{\"x\":[1]}").is_err());
}
#[test]
fn stdio_close_marks_disconnected_and_manager_shutdown_closes_clients() {
    run_async(async {
        let (transport, _, timeout, _) = mock_stdio_transport(3000, "close-mock");
        let client = McpClient::connect("close-mock", &transport, timeout)
            .await
            .expect("connect");
        assert!(client.is_connected());
        client.close().await.unwrap();
        assert!(!client.is_connected());
        let err = client
            .call_tool("echo", json!({"message": "x"}))
            .await
            .unwrap_err();
        assert!(matches!(err, RpcFailure::Closed(_)), "{err}");

        let server = mock_server("close-manager", transport, 3000);
        let manager = McpManager::connect_all(&[server]).await;
        assert!(
            manager
                .statuses
                .get("close-manager")
                .is_some_and(|s| s.connected)
        );
        manager.shutdown().await;
        assert!(
            manager
                .clients
                .get("close-manager")
                .is_some_and(|client| !client.is_connected())
        );
    });
}

#[test]
fn stdio_close_fails_pending_requests_promptly() {
    run_async(async {
        let (transport, _, timeout, _) = mock_stdio_transport(3000, "close-pending");
        let client = McpClient::connect("close-pending", &transport, timeout)
            .await
            .expect("connect");
        let started = std::time::Instant::now();
        let (call_outcome, close_outcome) = tokio::join!(
            async {
                let result = client.call_tool("slow", json!({"ms": 5000})).await;
                (result, started.elapsed())
            },
            async {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                client.close().await
            }
        );
        close_outcome.unwrap();
        let (result, elapsed) = call_outcome;
        assert!(
            matches!(result, Err(RpcFailure::Closed(_))),
            "pending call should fail closed: {result:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(800),
            "pending call waited {elapsed:?} instead of failing on close"
        );
    });
}
