pub(crate) use serde_json::{Value, json};

pub(crate) use std::collections::BTreeMap;

pub(crate) use std::path::PathBuf;

pub(crate) use std::process::Stdio;

pub(crate) use std::sync::{Arc, Mutex};

pub(crate) use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub(crate) use tokio::net::TcpListener;

pub(crate) type TestLocalStream = dipi_client::backend::LocalStream;
pub(crate) fn split_local(
    stream: TestLocalStream,
) -> (
    BufReader<tokio::io::ReadHalf<TestLocalStream>>,
    tokio::io::WriteHalf<TestLocalStream>,
) {
    let (read_half, write_half) = tokio::io::split(stream);
    (BufReader::new(read_half), write_half)
}
#[derive(Debug, Clone)]
pub(crate) struct MockToolCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) args: Value,
}
#[derive(Debug, Clone)]
pub(crate) enum Scenario {
    Text {
        text: String,
        reasoning: Option<String>,
    },
    ToolCalls(Vec<MockToolCall>),
    HttpError {
        status: u16,
        message: String,
    },
    SlowHeaders {
        ms: u64,
        text: String,
    },
    SlowText {
        first: String,
        delay_ms: u64,
        rest: String,
    },
    /// Close the TCP connection without writing any HTTP response, simulating a
    /// transient network/send failure such as `error sending request for url (...)`.
    DropConnection,
}
impl Scenario {
    pub(crate) fn text(text: &str) -> Self {
        Scenario::Text {
            text: text.into(),
            reasoning: None,
        }
    }
    pub(crate) fn tool_calls(calls: Vec<MockToolCall>) -> Self {
        Scenario::ToolCalls(calls)
    }
}
pub(crate) struct MockLlmState {
    pub(crate) scenarios: Vec<Scenario>,
    pub(crate) next: usize,
    pub(crate) requests: Vec<(String, Value)>,
    pub(crate) headers: Vec<BTreeMap<String, String>>,
}
pub(crate) struct MockLlm {
    pub(crate) addr: String,
    pub(crate) state: Arc<Mutex<MockLlmState>>,
}
impl MockLlm {
    pub(crate) async fn start(scenarios: Vec<Scenario>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(MockLlmState {
            scenarios,
            next: 0,
            requests: Vec::new(),
            headers: Vec::new(),
        }));
        let state_clone = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let state = state_clone.clone();
                tokio::spawn(async move {
                    let _ = handle_llm_conn(stream, state).await;
                });
            }
        });
        Self { addr, state }
    }
    pub(crate) fn requests(&self) -> Vec<(String, Value)> {
        self.state.lock().unwrap().requests.clone()
    }
    pub(crate) fn headers(&self) -> Vec<BTreeMap<String, String>> {
        self.state.lock().unwrap().headers.clone()
    }
    #[cfg(unix)]
    pub(crate) fn set_scenarios(&self, scenarios: Vec<Scenario>) {
        let mut state = self.state.lock().unwrap();
        state.scenarios = scenarios;
        state.next = 0;
    }
}
pub(crate) async fn handle_llm_conn(
    stream: tokio::net::TcpStream,
    state: Arc<Mutex<MockLlmState>>,
) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    let mut content_length = 0usize;
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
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
            let key = k.trim().to_ascii_lowercase();
            let value = v.trim().to_string();
            if key == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
            headers.insert(key, value);
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).await?;
    }
    let value: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    {
        let mut guard = state.lock().unwrap();
        guard.requests.push((path.clone(), value.clone()));
        guard.headers.push(headers);
    }
    let scenario = {
        let mut guard = state.lock().unwrap();
        let idx = guard.next;
        guard.next += 1;
        if guard.scenarios.is_empty() {
            Scenario::text("ok")
        } else {
            guard.scenarios[idx.min(guard.scenarios.len() - 1)].clone()
        }
    };
    let kind = if path.ends_with("/chat/completions") {
        "openai"
    } else if path.ends_with("/messages") {
        "anthropic"
    } else if path.contains(":streamGenerateContent") {
        "google"
    } else if path.ends_with("/responses") {
        "responses"
    } else {
        "openai"
    };
    match scenario {
        Scenario::DropConnection => {
            drop(write_half);
            return Ok(());
        }
        Scenario::HttpError { status, message } => {
            let body = json!({"error": {"message": message}}).to_string();
            let resp = format!(
                "HTTP/1.1 {status} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = write_half.write_all(resp.as_bytes()).await;
            let _ = write_half.flush().await;
        }
        Scenario::SlowHeaders { ms, text } => {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            write_sse_stream(&mut write_half, kind, Scenario::text(&text), &value).await;
        }
        Scenario::SlowText {
            first,
            delay_ms,
            rest,
        } => {
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            let _ = write_half.write_all(head.as_bytes()).await;
            let _ = write_half.flush().await;
            send_kind_scenario(&mut write_half, kind, Scenario::text(&first), &value, false).await;
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            send_kind_scenario(&mut write_half, kind, Scenario::text(&rest), &value, true).await;
        }
        other => {
            write_sse_stream(&mut write_half, kind, other, &value).await;
        }
    }
    Ok(())
}
pub(crate) async fn write_sse_stream(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    kind: &str,
    scenario: Scenario,
    request: &Value,
) {
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n";
    if writer.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let _ = writer.flush().await;
    send_kind_scenario(writer, kind, scenario, request, true).await;
}
pub(crate) fn latest_request_id_from_body(request: &Value) -> Option<String> {
    let text = request.to_string();
    let mut latest: Option<String> = None;
    for marker in ["[dipi request ", "[dipi ask "] {
        let mut search_from = 0usize;
        while let Some(pos) = text[search_from..].find(marker) {
            let start = search_from + pos + marker.len();
            let Some(rest) = text.get(start..) else {
                break;
            };
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            if !id.is_empty() {
                latest = Some(id);
            }
            search_from = start;
        }
    }
    latest
}
pub(crate) fn materialize_scenario(scenario: Scenario, request: &Value) -> Scenario {
    match scenario {
        Scenario::ToolCalls(calls) => {
            let Some(id) = latest_request_id_from_body(request) else {
                return Scenario::ToolCalls(calls);
            };
            let calls = calls
                .into_iter()
                .map(|mut call| {
                    let raw = serde_json::to_string(&call.args).unwrap_or_default();
                    if raw.contains("{{requestId}}") {
                        let replaced = raw.replace("{{requestId}}", &id);
                        if let Ok(args) = serde_json::from_str(&replaced) {
                            call.args = args;
                        }
                    }
                    call
                })
                .collect();
            Scenario::ToolCalls(calls)
        }
        other => other,
    }
}
pub(crate) async fn send_kind_scenario(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    kind: &str,
    scenario: Scenario,
    request: &Value,
    finish: bool,
) {
    let scenario = materialize_scenario(scenario, request);
    match kind {
        "openai" => send_openai(writer, scenario, finish).await,
        "anthropic" => send_anthropic(writer, scenario, finish).await,
        "google" => send_google(writer, scenario, finish).await,
        "responses" => send_responses(writer, scenario, finish).await,
        _ => send_openai(writer, scenario, finish).await,
    }
    let _ = request;
}
pub(crate) async fn send_sse(writer: &mut tokio::net::tcp::OwnedWriteHalf, data: &Value) {
    let line = format!("data: {}\n\n", data);
    let _ = writer.write_all(line.as_bytes()).await;
    let _ = writer.flush().await;
}
pub(crate) fn openai_usage() -> Value {
    json!({"prompt_tokens": 12, "completion_tokens": 5, "total_tokens": 17, "prompt_tokens_details": {"cached_tokens": 0}})
}
pub(crate) async fn send_openai(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    scenario: Scenario,
    finish: bool,
) {
    match scenario {
        Scenario::Text { text, reasoning } => {
            if let Some(reasoning) = reasoning {
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"reasoning_content":reasoning},"finish_reason":null}]})).await;
            }
            let chunks: Vec<String> = split_into_chunks(&text, 4);
            for chunk in &chunks {
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":chunk},"finish_reason":null}]})).await;
            }
            if finish {
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})).await;
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[],"usage":openai_usage()})).await;
                let _ = writer.write_all(b"data: [DONE]\n\n").await;
                let _ = writer.flush().await;
            }
        }
        Scenario::ToolCalls(calls) => {
            for (idx, call) in calls.iter().enumerate() {
                let args_str = serde_json::to_string(&call.args).unwrap();
                let mid = args_str.len() / 2;
                let first = &args_str[..mid];
                let second = &args_str[mid..];
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":idx,"id":call.id,"type":"function","function":{"name":call.name,"arguments":""}}]},"finish_reason":null}]})).await;
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":idx,"function":{"arguments":first}}]},"finish_reason":null}]})).await;
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":idx,"function":{"arguments":second}}]},"finish_reason":null}]})).await;
            }
            if finish {
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})).await;
                send_sse(writer, &json!({"id":"cmpl_mock","object":"chat.completion.chunk","choices":[],"usage":openai_usage()})).await;
                let _ = writer.write_all(b"data: [DONE]\n\n").await;
                let _ = writer.flush().await;
            }
        }
        _ => {}
    }
}
pub(crate) fn split_into_chunks(text: &str, char_step: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let end = (i + char_step).min(chars.len());
        out.push(chars[i..end].iter().collect());
        i = end;
    }
    out
}
pub(crate) async fn send_anthropic_event(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    name: &str,
    data: Value,
) {
    let line = format!("event: {name}\ndata: {}\n\n", data);
    let _ = writer.write_all(line.as_bytes()).await;
    let _ = writer.flush().await;
}
pub(crate) async fn send_anthropic(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    scenario: Scenario,
    finish: bool,
) {
    match scenario {
        Scenario::Text { text, .. } => {
            send_anthropic_event(writer, "message_start", json!({"type":"message_start","message":{"id":"msg_mock","type":"message","role":"assistant","model":"mock-model","content":[],"usage":{"input_tokens":12,"output_tokens":0}}})).await;
            send_anthropic_event(writer, "content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})).await;
            let chunks = split_into_chunks(&text, 4);
            for chunk in chunks {
                send_anthropic_event(writer, "content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":chunk}})).await;
            }
            if finish {
                send_anthropic_event(
                    writer,
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":0}),
                )
                .await;
                send_anthropic_event(writer, "message_delta", json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}})).await;
                send_anthropic_event(writer, "message_stop", json!({"type":"message_stop"})).await;
            }
        }
        Scenario::ToolCalls(calls) => {
            send_anthropic_event(writer, "message_start", json!({"type":"message_start","message":{"id":"msg_mock","type":"message","role":"assistant","model":"mock-model","content":[],"usage":{"input_tokens":12,"output_tokens":0}}})).await;
            for (idx, call) in calls.iter().enumerate() {
                let args = serde_json::to_string(&call.args).unwrap();
                send_anthropic_event(writer, "content_block_start", json!({"type":"content_block_start","index":idx,"content_block":{"type":"tool_use","id":call.id,"name":call.name,"input":{}}})).await;
                let mid = args.len() / 2;
                send_anthropic_event(writer, "content_block_delta", json!({"type":"content_block_delta","index":idx,"delta":{"type":"input_json_delta","partial_json":&args[..mid]}})).await;
                send_anthropic_event(writer, "content_block_delta", json!({"type":"content_block_delta","index":idx,"delta":{"type":"input_json_delta","partial_json":&args[mid..]}})).await;
                send_anthropic_event(
                    writer,
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":idx}),
                )
                .await;
            }
            if finish {
                send_anthropic_event(writer, "message_delta", json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}})).await;
                send_anthropic_event(writer, "message_stop", json!({"type":"message_stop"})).await;
            }
        }
        _ => {}
    }
}
pub(crate) async fn send_google(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    scenario: Scenario,
    finish: bool,
) {
    match scenario {
        Scenario::Text { text, .. } => {
            let chunks = split_into_chunks(&text, 6);
            let count = chunks.len();
            for (i, chunk) in chunks.into_iter().enumerate() {
                let is_last = i + 1 == count && finish;
                let mut candidate =
                    json!({"content": {"role": "model", "parts": [{"text": chunk}]}});
                if is_last {
                    candidate["finishReason"] = json!("STOP");
                }
                send_sse(writer, &json!({
                    "candidates": [candidate],
                    "usageMetadata": {"promptTokenCount": 12, "candidatesTokenCount": 5, "totalTokenCount": 17},
                    "modelVersion": "mock-model",
                    "responseId": "resp_mock"
                })).await;
            }
        }
        Scenario::ToolCalls(calls) => {
            let parts: Vec<Value> = calls
                .iter()
                .map(|c| json!({"functionCall": {"name": c.name, "args": c.args}}))
                .collect();
            if finish {
                send_sse(writer, &json!({
                    "candidates": [{"content": {"role": "model", "parts": parts}, "finishReason": "STOP"}],
                    "usageMetadata": {"promptTokenCount": 12, "candidatesTokenCount": 5, "totalTokenCount": 17}
                })).await;
            }
        }
        _ => {}
    }
}
pub(crate) async fn send_responses(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    scenario: Scenario,
    finish: bool,
) {
    match scenario {
        Scenario::Text { text, .. } => {
            send_sse(writer, &json!({"type":"response.created","response":{"id":"resp_mock","model":"mock-model","status":"in_progress"}})).await;
            for chunk in split_into_chunks(&text, 4) {
                send_sse(
                    writer,
                    &json!({"type":"response.output_text.delta","delta":chunk}),
                )
                .await;
            }
            if finish {
                send_sse(writer, &json!({"type":"response.completed","response":{"id":"resp_mock","model":"mock-model","status":"completed","usage":{"input_tokens":12,"output_tokens":5,"total_tokens":17}}})).await;
                let _ = writer.write_all(b"data: [DONE]\n\n").await;
                let _ = writer.flush().await;
            }
        }
        Scenario::ToolCalls(calls) => {
            send_sse(writer, &json!({"type":"response.created","response":{"id":"resp_mock","model":"mock-model","status":"in_progress"}})).await;
            for (idx, call) in calls.iter().enumerate() {
                let args = serde_json::to_string(&call.args).unwrap();
                send_sse(writer, &json!({"type":"response.output_item.added","output_index":idx,"item":{"type":"function_call","id":format!("fc_{idx}"),"call_id":call.id,"name":call.name,"arguments":""}})).await;
                send_sse(writer, &json!({"type":"response.function_call_arguments.delta","output_index":idx,"delta":args})).await;
                send_sse(writer, &json!({"type":"response.output_item.done","output_index":idx,"item":{"type":"function_call","id":format!("fc_{idx}"),"call_id":call.id,"name":call.name,"arguments":args}})).await;
            }
            if finish {
                send_sse(writer, &json!({"type":"response.completed","response":{"id":"resp_mock","model":"mock-model","status":"completed","usage":{"input_tokens":12,"output_tokens":5,"total_tokens":17}}})).await;
            }
        }
        _ => {}
    }
}
pub(crate) struct TestEnv {
    pub(crate) root: PathBuf,
    pub(crate) home: PathBuf,
    pub(crate) agent_dir: PathBuf,
    pub(crate) cwd: PathBuf,
}
impl TestEnv {
    pub(crate) fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "dipi-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let home = root.join("home");
        let agent_dir = root.join("agent");
        let cwd = root.join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        Self {
            root,
            home,
            agent_dir,
            cwd,
        }
    }

    pub(crate) fn write_models(&self, base_url: &str, api: &str) {
        let models = json!({
            "providers": {
                "mock": {
                    "baseUrl": base_url,
                    "api": api,
                    "apiKey": "test-key",
                    "models": [{
                        "id": "mock-model",
                        "name": "Mock Model",
                        "reasoning": true,
                        "input": ["text", "image"],
                        "contextWindow": 128000,
                        "maxTokens": 8192,
                        "cost": {"input": 1.0, "output": 2.0, "cacheRead": 0.1, "cacheWrite": 0.0}
                    }]
                }
            }
        });
        std::fs::write(self.agent_dir.join("models.json"), models.to_string()).unwrap();
    }

    pub(crate) fn write_settings(&self, settings: Value) {
        std::fs::write(self.agent_dir.join("settings.json"), settings.to_string()).unwrap();
    }

    pub(crate) fn default_settings(&self) {
        let base = json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 2, "baseDelayMs": 20, "maxAgentDelayMs": 500}
        });
        #[cfg(windows)]
        let settings = {
            let mut s = base;
            if let Some(obj) = s.as_object_mut() {
                obj.insert("shellPath".into(), json!("powershell.exe"));
            }
            s
        };
        #[cfg(not(windows))]
        let settings = base;
        self.write_settings(settings);
    }

    pub(crate) fn command(&self) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"));
        cmd.current_dir(&self.cwd)
            .env("HOME", &self.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .env("NO_COLOR", "1");
        // Keep tests hermetic: never inherit real provider credentials.
        for var in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_OAUTH_TOKEN",
            "ANTHROPIC_AUTH_TOKEN",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_CLOUD_API_KEY",
            "DEEPSEEK_API_KEY",
            "OPENROUTER_API_KEY",
            "GROQ_API_KEY",
            "CEREBRAS_API_KEY",
            "XAI_API_KEY",
            "MISTRAL_API_KEY",
            "ZAI_API_KEY",
            "ZAI_CODING_CN_API_KEY",
            "OPENCODE_API_KEY",
            "NVIDIA_API_KEY",
            "META_API_KEY",
            "FIREWORKS_API_KEY",
            "TOGETHER_API_KEY",
            "MOONSHOT_API_KEY",
            "MINIMAX_API_KEY",
            "COPILOT_GITHUB_TOKEN",
            "HF_TOKEN",
            "BASETEN_API_KEY",
            "KIMI_API_KEY",
            "AI_GATEWAY_API_KEY",
            "AZURE_OPENAI_API_KEY",
        ] {
            cmd.env_remove(var);
        }
        cmd.arg("--agent-dir")
            .arg(&self.agent_dir)
            .arg("--provider")
            .arg("mock")
            .arg("--model")
            .arg("mock-model");
        cmd
    }

    pub(crate) async fn run_cli(
        &self,
        extra_args: &[&str],
        stdin: Option<&str>,
    ) -> (i32, String, String) {
        let mut cmd = self.command();
        cmd.args(extra_args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        if let Some(input) = stdin {
            use tokio::io::AsyncWriteExt;
            let mut stdin_handle = child.stdin.take().unwrap();
            stdin_handle.write_all(input.as_bytes()).await.unwrap();
            stdin_handle.shutdown().await.unwrap();
        }
        let output = child.wait_with_output().await.unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}
impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
pub(crate) fn run_async<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}
pub(crate) struct MockMcpState {
    pub(crate) methods: Vec<String>,
    pub(crate) headers: Vec<BTreeMap<String, String>>,
}
pub(crate) struct MockMcp {
    pub(crate) url: String,
    pub(crate) state: Arc<Mutex<MockMcpState>>,
}
pub(crate) async fn start_mock_mcp_http() -> MockMcp {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(Mutex::new(MockMcpState {
        methods: Vec::new(),
        headers: Vec::new(),
    }));
    let state_clone = state.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = state_clone.clone();
            tokio::spawn(async move {
                let _ = handle_mcp_conn(stream, state).await;
            });
        }
    });
    MockMcp {
        url: format!("http://{addr}/mcp"),
        state,
    }
}
pub(crate) async fn handle_mcp_conn(
    stream: tokio::net::TcpStream,
    state: Arc<Mutex<MockMcpState>>,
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
        let message: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
        let method = message
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        state.lock().unwrap().methods.push(method.clone());
        state.lock().unwrap().headers.push(headers.clone());
        if message.get("id").is_none() {
            let _ = write_half
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: keep-alive\r\n\r\n",
                )
                .await;
            continue;
        }
        if headers.get("authorization").map(|s| s.as_str()) != Some("Bearer secret-token") {
            let body = json!({"error":"unauthorized"}).to_string();
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = write_half.write_all(resp.as_bytes()).await;
            return Ok(());
        }
        let result = match method.as_str() {
            "initialize" => json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {"tools": {}, "prompts": {}},
                "serverInfo": {"name": "mock-mcp", "version": "1.0"},
                "instructions": "Mock MCP for CLI tests\nSecond instruction line"
            }),
            "tools/list" => json!({"tools": [
                {"name": "echo", "description": "Echo message", "inputSchema": {"type": "object", "properties": {"message": {"type": "string"}}}}
            ]}),
            "prompts/list" => json!({"prompts": [
                {"name": "greet", "description": "Greet someone",
                 "arguments": [{"name": "name", "description": "Who to greet", "required": true}]}
            ]}),
            "prompts/get" => {
                let name = message
                    .pointer("/params/arguments/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                json!({"messages": [{"role": "user", "content": {"type": "text", "text": format!("Hello from MCP prompt: {name}")}}]})
            }
            "tools/call" => {
                let args = message
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or(json!({}));
                let msg = args.get("message").and_then(|v| v.as_str()).unwrap_or("");
                json!({"content": [{"type": "text", "text": format!("mcp-echo:{msg}")}]})
            }
            _ => json!({}),
        };
        let response = json!({"jsonrpc": "2.0", "id": message.get("id"), "result": result});
        let body = response.to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: keep-alive\r\n\r\n{}",
            body.len(),
            body
        );
        write_half.write_all(resp.as_bytes()).await?;
        write_half.flush().await?;
    }
}
pub(crate) struct RpcClient {
    pub(crate) child: tokio::process::Child,
    pub(crate) stdin: tokio::process::ChildStdin,
    pub(crate) lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}
impl RpcClient {
    pub(crate) async fn start(env: &TestEnv, extra: &[&str]) -> Self {
        let mut cmd = env.command();
        cmd.arg("--mode").arg("rpc").args(extra);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let lines = BufReader::new(stdout).lines();
        Self {
            child,
            stdin,
            lines,
        }
    }
    pub(crate) async fn send(&mut self, value: Value) {
        use tokio::io::AsyncWriteExt;
        let line = serde_json::to_string(&value).unwrap();
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.write_all(b"\n").await.unwrap();
        self.stdin.flush().await.unwrap();
    }
    pub(crate) async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(std::time::Duration::from_secs(30), self.lines.next_line())
            .await
            .expect("rpc read timeout")
            .unwrap()
            .expect("rpc stream closed");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad rpc line {line:?}: {e}"))
    }
    pub(crate) async fn command(&mut self, id: &str, mut value: Value) -> (Value, Vec<Value>) {
        value["id"] = json!(id);
        self.send(value).await;
        let mut events = Vec::new();
        loop {
            let msg = self.recv().await;
            if msg["type"] == "response" && msg["id"] == id {
                return (msg, events);
            }
            events.push(msg);
        }
    }
    pub(crate) async fn send_without_wait(&mut self, id: &str, value: Value) -> Vec<Value> {
        let mut msg = value;
        msg["id"] = json!(id);
        self.send(msg).await;
        Vec::new()
    }
    pub(crate) async fn wait_until_settled(&mut self) -> Vec<Value> {
        let mut events = Vec::new();
        loop {
            let msg = self.recv().await;
            let done = msg["type"] == "agent_settled";
            events.push(msg);
            if done {
                return events;
            }
        }
    }
    pub(crate) async fn close(mut self) -> i32 {
        drop(self.stdin);
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), self.child.wait())
            .await
            .expect("rpc did not exit on stdin EOF")
            .unwrap();
        status.code().unwrap_or(-1)
    }
}
pub(crate) async fn read_json_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Value {
    let mut line = String::new();
    let n = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reader.read_line(&mut line),
    )
    .await
    .expect("timed out reading frame")
    .unwrap();
    assert!(n > 0, "connection closed while reading frame");
    serde_json::from_str(line.trim()).unwrap_or(Value::Null)
}
pub(crate) fn patch_has_effect(frame: &Value, effect: &str) -> bool {
    frame.get("type").and_then(|v| v.as_str()) == Some("patch")
        && frame
            .pointer("/patch/effects")
            .and_then(|v| v.as_array())
            .is_some_and(|effects| {
                effects
                    .iter()
                    .any(|e| e.get("type").and_then(|v| v.as_str()) == Some(effect))
            })
}
pub(crate) async fn wait_for_event(
    rpc: &mut RpcClient,
    pending: &mut Vec<Value>,
    event_type: &str,
) -> Value {
    if let Some(pos) = pending
        .iter()
        .position(|event| event["type"].as_str() == Some(event_type))
    {
        return pending.remove(pos);
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(remaining, rpc.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for event {event_type}"));
        if msg["type"].as_str() == Some(event_type) {
            return msg;
        }
        pending.push(msg);
    }
}
pub(crate) async fn write_json_frame<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    value: Value,
) {
    writer
        .write_all(serde_json::to_string(&value).unwrap().as_bytes())
        .await
        .unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();
}
#[derive(Default, Clone)]
pub(crate) struct LegacyUdsState {
    pub(crate) current: Option<String>,
    pub(crate) last_options: Option<Value>,
    pub(crate) last_cwd: Option<Value>,
    pub(crate) aux_id: u64,
}
pub(crate) fn uds_state_map()
-> &'static Mutex<std::collections::HashMap<(usize, usize), LegacyUdsState>> {
    static MAP: std::sync::OnceLock<
        Mutex<std::collections::HashMap<(usize, usize), LegacyUdsState>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}
pub(crate) fn translate_legacy_frame(
    frame: &Value,
    state: &mut LegacyUdsState,
) -> (String, Value, bool) {
    let original = frame
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut obj = frame.as_object().cloned().unwrap_or_default();
    let passthrough = original.starts_with("session_")
        || matches!(original.as_str(), "ping" | "shutdown" | "init_client");
    if passthrough {
        if original == "init_client" {
            if let Some(opts) = obj.get("options").cloned() {
                state.last_options = Some(opts);
            }
            if let Some(cwd) = obj.get("cwd").cloned() {
                state.last_cwd = Some(cwd);
            }
        }
        return (original, Value::Object(obj), true);
    }
    let current = state.current.clone().unwrap_or_default();
    let inject = |obj: &mut serde_json::Map<String, Value>| {
        obj.insert("sessionId".into(), json!(current));
    };
    let new_type = match original.as_str() {
        "create_session" => {
            if let Some(opts) = obj.get("options").cloned()
                && !opts.is_null()
            {
                state.last_options = Some(opts);
            }
            if let Some(cwd) = obj.get("cwd").cloned() {
                state.last_cwd = Some(cwd);
            }
            "session_create"
        }
        "new_session" => {
            if obj.get("options").is_none()
                && let Some(opts) = state.last_options.clone()
            {
                obj.insert("options".into(), opts);
            }
            if obj.get("cwd").is_none()
                && let Some(cwd) = state.last_cwd.clone()
            {
                obj.insert("cwd".into(), cwd);
            }
            "session_create"
        }
        "attach_session" => {
            let query = obj
                .get("sessionId")
                .cloned()
                .or_else(|| obj.get("query").cloned())
                .or_else(|| obj.get("path").cloned())
                .unwrap_or(Value::Null);
            let mut next = serde_json::Map::new();
            if let Some(id) = obj.get("id").cloned() {
                next.insert("id".into(), id);
            }
            next.insert("sessionId".into(), query);
            obj = next;
            "session_open"
        }
        "switch_session" => {
            let path = obj.get("sessionPath").cloned().unwrap_or(Value::Null);
            let mut next = serde_json::Map::new();
            if let Some(id) = obj.get("id").cloned() {
                next.insert("id".into(), id);
            }
            next.insert("sessionPath".into(), path);
            obj = next;
            "session_open"
        }
        "list_live_sessions" => {
            obj.insert("liveOnly".into(), json!(true));
            obj.entry("limit".to_string()).or_insert_with(|| json!(500));
            "session_list"
        }
        "list_sessions" => {
            obj.entry("limit".to_string()).or_insert_with(|| json!(200));
            "session_list"
        }
        "resolve_session" => "session_resolve",
        "get_state" => {
            inject(&mut obj);
            "session_inspect"
        }
        "get_messages" => {
            inject(&mut obj);
            "session_messages"
        }
        "get_session_stats" => {
            inject(&mut obj);
            "session_stats"
        }
        "get_commands" => {
            inject(&mut obj);
            "session_commands"
        }
        "get_skills" => {
            inject(&mut obj);
            "session_skills"
        }
        "get_mcp" => {
            inject(&mut obj);
            "session_mcp"
        }
        "get_mcp_prompt" => {
            inject(&mut obj);
            "session_mcp_prompt"
        }
        "reload_resources" => {
            inject(&mut obj);
            "session_reload_resources"
        }
        "get_available_models" => {
            inject(&mut obj);
            "session_models"
        }
        "set_model" => {
            inject(&mut obj);
            "session_set_model"
        }
        "cycle_model" => {
            inject(&mut obj);
            "session_cycle_model"
        }
        "get_available_thinking_levels" => {
            inject(&mut obj);
            "session_thinking_levels"
        }
        "set_thinking_level" => {
            inject(&mut obj);
            "session_set_thinking"
        }
        "cycle_thinking_level" => {
            inject(&mut obj);
            "session_cycle_thinking"
        }
        "set_auto_compaction" => {
            inject(&mut obj);
            "session_set_auto_compaction"
        }
        "set_auto_retry" => {
            inject(&mut obj);
            "session_set_auto_retry"
        }
        "set_steering_mode" => {
            inject(&mut obj);
            "session_set_steering_mode"
        }
        "set_follow_up_mode" => {
            inject(&mut obj);
            "session_set_follow_up_mode"
        }
        "prompt" | "steer" | "follow_up" => {
            inject(&mut obj);
            let mode = match original.as_str() {
                "steer" => "steer",
                "follow_up" => "follow_up",
                _ => match obj.get("streamingBehavior").and_then(Value::as_str) {
                    Some("steer") => "steer",
                    Some("followUp") => "follow_up",
                    _ => "auto",
                },
            };
            obj.remove("streamingBehavior");
            obj.insert("mode".into(), json!(mode));
            "session_send"
        }
        "abort" | "abort_bash" | "abort_retry" => {
            inject(&mut obj);
            obj.insert(
                "scope".into(),
                json!(match original.as_str() {
                    "abort_bash" => "bash",
                    "abort_retry" => "retry",
                    _ => "all",
                }),
            );
            "session_abort"
        }
        "compact" => {
            inject(&mut obj);
            "session_compact"
        }
        "answer_question" => {
            inject(&mut obj);
            "session_answer_question"
        }
        "clear_queue" => {
            inject(&mut obj);
            obj.insert("action".into(), json!("clear"));
            obj.insert("kind".into(), json!("all"));
            "session_queue"
        }
        "cancel_queue_item" => {
            inject(&mut obj);
            let kind = if obj.get("kind").and_then(Value::as_str) == Some("steer") {
                "steer"
            } else {
                "follow_up"
            };
            obj.insert("action".into(), json!("cancel"));
            obj.insert("kind".into(), json!(kind));
            "session_queue"
        }
        "bash" => {
            inject(&mut obj);
            "session_bash"
        }
        "export_html" => {
            inject(&mut obj);
            "session_export_html"
        }
        "list_files" => {
            inject(&mut obj);
            "session_list_files"
        }
        "search_files" => {
            inject(&mut obj);
            "session_search_files"
        }
        "read_file" => {
            inject(&mut obj);
            "session_read_file"
        }
        "read_attachment" => {
            inject(&mut obj);
            "session_read_attachment"
        }
        "get_entries" => {
            inject(&mut obj);
            "session_entries"
        }
        "get_tree" => {
            inject(&mut obj);
            "session_tree"
        }
        "get_fork_messages" => {
            inject(&mut obj);
            "session_fork_messages"
        }
        "get_last_assistant_text" => {
            inject(&mut obj);
            "session_last_assistant_text"
        }
        "delete_session" => "session_delete",
        "rename_session" => "session_rename",
        "set_session_name" => {
            inject(&mut obj);
            "session_rename"
        }
        "set_workspace_name" => {
            inject(&mut obj);
            "session_set_workspace_name"
        }
        "set_cwd" => {
            inject(&mut obj);
            "session_set_cwd"
        }
        "request_snapshot" => {
            inject(&mut obj);
            "session_view_request_snapshot"
        }
        other => other,
    };
    obj.insert("type".into(), json!(new_type));
    (original, Value::Object(obj), false)
}
pub(crate) fn legacy_tracks_view(original: &str) -> bool {
    matches!(
        original,
        "create_session" | "new_session" | "attach_session" | "switch_session"
    )
}
pub(crate) fn legacy_extract_session_id(response: &Value) -> Option<String> {
    response
        .get("data")
        .and_then(|d| {
            d.get("sessionId")
                .or_else(|| d.get("state").and_then(|s| s.get("sessionId")))
        })
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
pub(crate) async fn uds_rpc<R, W>(
    reader: &mut R,
    writer: &mut W,
    id: u64,
    mut frame: Value,
) -> Value
where
    R: AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let key = (reader as *const R as usize, writer as *const W as usize);
    let (original, translated, passthrough) = {
        let mut map = uds_state_map().lock().unwrap();
        let state = map.entry(key).or_default();
        translate_legacy_frame(&frame, state)
    };
    frame = translated;
    if let Some(obj) = frame.as_object_mut() {
        obj.insert("id".into(), json!(id));
    }
    writer
        .write_all(serde_json::to_string(&frame).unwrap().as_bytes())
        .await
        .unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();
    let mut response = Value::Null;
    for _ in 0..200 {
        let value = read_json_line(reader).await;
        if value.get("type").and_then(|v| v.as_str()) == Some("response")
            && value.get("id").and_then(|v| v.as_u64()) == Some(id)
        {
            response = value;
            break;
        }
    }
    assert!(!response.is_null(), "no response for id {id}");
    if !passthrough
        && response.get("success").and_then(Value::as_bool) == Some(true)
        && legacy_tracks_view(&original)
        && let Some(sid) = legacy_extract_session_id(&response)
    {
        let aux_id;
        let sub;
        {
            let mut map = uds_state_map().lock().unwrap();
            let state = map.entry(key).or_default();
            state.current = Some(sid.clone());
            state.aux_id = state.aux_id.saturating_add(1).max(10_000_000);
            aux_id = state.aux_id;
            sub = json!({
                "id": aux_id,
                "type": "session_view_subscribe",
                "sessionId": sid,
            });
        }
        let _ = aux_id;
        let _ = writer
            .write_all(serde_json::to_string(&sub).unwrap().as_bytes())
            .await;
        let _ = writer.write_all(b"\n").await;
        let _ = writer.flush().await;
    }
    if let Some(obj) = response.as_object_mut() {
        obj.insert("command".into(), json!(original));
    }
    response
}
#[cfg(unix)]
pub(crate) async fn uds_rpc_raw<R, W>(
    reader: &mut R,
    writer: &mut W,
    id: u64,
    mut frame: Value,
) -> Value
where
    R: AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    if let Some(obj) = frame.as_object_mut() {
        obj.insert("id".into(), json!(id));
    }
    writer
        .write_all(serde_json::to_string(&frame).unwrap().as_bytes())
        .await
        .unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();
    for _ in 0..200 {
        let value = read_json_line(reader).await;
        if value.get("type").and_then(|v| v.as_str()) == Some("response")
            && value.get("id").and_then(|v| v.as_u64()) == Some(id)
        {
            return value;
        }
    }
    panic!("no response for id {id}");
}
#[cfg(unix)]
pub(crate) fn write_multi_mock_models(env: &TestEnv, providers: &[(&str, &str)]) {
    let mut map = serde_json::Map::new();
    for (provider, base_url) in providers {
        map.insert(
            provider.to_string(),
            json!({
                "baseUrl": base_url,
                "api": "openai-completions",
                "apiKey": "test-key",
                "models": [{
                    "id": "mock-model",
                    "name": format!("Mock {provider}"),
                    "reasoning": true,
                    "input": ["text", "image"],
                    "contextWindow": 128000,
                    "maxTokens": 8192,
                    "cost": {"input": 1.0, "output": 2.0, "cacheRead": 0.1, "cacheWrite": 0.0}
                }]
            }),
        );
    }
    std::fs::write(
        env.agent_dir.join("models.json"),
        json!({"providers": map}).to_string(),
    )
    .unwrap();
}
#[cfg(unix)]
pub(crate) async fn spawn_serve_v2(
    env: &TestEnv,
    socket: &std::path::Path,
) -> tokio::process::Child {
    let log_path = env.root.join("serve-v2.log");
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .unwrap();
    let err_file = log_file.try_clone().unwrap();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"));
    cmd.arg("serve")
        .arg("--socket")
        .arg(socket)
        .arg("--agent-dir")
        .arg(&env.agent_dir)
        .current_dir(&env.cwd)
        .env("HOME", &env.home)
        .env_remove("DIPI_AGENT_DIR")
        .env_remove("DIPI_SESSION_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(err_file));
    for var in [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_CLOUD_API_KEY",
        "DEEPSEEK_API_KEY",
        "OPENROUTER_API_KEY",
        "GROQ_API_KEY",
        "CEREBRAS_API_KEY",
        "XAI_API_KEY",
        "MISTRAL_API_KEY",
        "ZAI_API_KEY",
        "ZAI_CODING_CN_API_KEY",
        "OPENCODE_API_KEY",
        "NVIDIA_API_KEY",
    ] {
        cmd.env_remove(var);
    }
    let child = cmd.spawn().unwrap();
    for _ in 0..200 {
        if dipi_client::backend::connect_local(socket).await.is_ok() {
            return child;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    panic!(
        "serve socket did not become ready: {}\nlog:\n{log}",
        socket.display()
    );
}
pub(crate) async fn http_get(addr: &str, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        stream.read_to_end(&mut response),
    )
    .await;
    String::from_utf8_lossy(&response).into_owned()
}
pub(crate) async fn ws_ping_roundtrip(addr: &str, token: &str) -> Value {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let req = format!(
        "GET /ws?token={token} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).await.unwrap();
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf);
    assert!(head.contains("101 Switching Protocols"), "{head}");
    assert!(
        head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "bad Sec-WebSocket-Accept: {head}"
    );
    // Send masked text frame {"id":7,"type":"ping"}.
    let payload = br#"{"id":7,"type":"ping"}"#;
    let mask = [1u8, 2, 3, 4];
    let mut frame = vec![0x81, 0x80 | payload.len() as u8];
    frame.extend_from_slice(&mask);
    for (i, b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i % 4]);
    }
    stream.write_all(&frame).await.unwrap();
    let mut header = [0u8; 2];
    stream.read_exact(&mut header).await.unwrap();
    let len = (header[1] & 0x7f) as usize;
    let mut payload_out = vec![0u8; len];
    stream.read_exact(&mut payload_out).await.unwrap();
    serde_json::from_slice(&payload_out).unwrap_or(Value::Null)
}
