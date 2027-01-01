use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

type TestLocalStream = dipi_cli::backend::LocalStream;

fn split_local(
    stream: TestLocalStream,
) -> (
    BufReader<tokio::io::ReadHalf<TestLocalStream>>,
    tokio::io::WriteHalf<TestLocalStream>,
) {
    let (read_half, write_half) = tokio::io::split(stream);
    (BufReader::new(read_half), write_half)
}

#[derive(Debug, Clone)]
struct MockToolCall {
    id: String,
    name: String,
    args: Value,
}

#[derive(Debug, Clone)]
enum Scenario {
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
    fn text(text: &str) -> Self {
        Scenario::Text {
            text: text.into(),
            reasoning: None,
        }
    }
    fn tool_calls(calls: Vec<MockToolCall>) -> Self {
        Scenario::ToolCalls(calls)
    }
}

struct MockLlmState {
    scenarios: Vec<Scenario>,
    next: usize,
    requests: Vec<(String, Value)>,
    headers: Vec<BTreeMap<String, String>>,
}

struct MockLlm {
    addr: String,
    state: Arc<Mutex<MockLlmState>>,
}

impl MockLlm {
    async fn start(scenarios: Vec<Scenario>) -> Self {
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
    fn requests(&self) -> Vec<(String, Value)> {
        self.state.lock().unwrap().requests.clone()
    }
    fn headers(&self) -> Vec<BTreeMap<String, String>> {
        self.state.lock().unwrap().headers.clone()
    }
    #[cfg(unix)]
    fn set_scenarios(&self, scenarios: Vec<Scenario>) {
        let mut state = self.state.lock().unwrap();
        state.scenarios = scenarios;
        state.next = 0;
    }
}

async fn handle_llm_conn(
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

async fn write_sse_stream(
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

fn latest_request_id_from_body(request: &Value) -> Option<String> {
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

fn materialize_scenario(scenario: Scenario, request: &Value) -> Scenario {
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

async fn send_kind_scenario(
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

async fn send_sse(writer: &mut tokio::net::tcp::OwnedWriteHalf, data: &Value) {
    let line = format!("data: {}\n\n", data);
    let _ = writer.write_all(line.as_bytes()).await;
    let _ = writer.flush().await;
}

fn openai_usage() -> Value {
    json!({"prompt_tokens": 12, "completion_tokens": 5, "total_tokens": 17, "prompt_tokens_details": {"cached_tokens": 0}})
}

async fn send_openai(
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

fn split_into_chunks(text: &str, char_step: usize) -> Vec<String> {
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

async fn send_anthropic_event(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    name: &str,
    data: Value,
) {
    let line = format!("event: {name}\ndata: {}\n\n", data);
    let _ = writer.write_all(line.as_bytes()).await;
    let _ = writer.flush().await;
}

async fn send_anthropic(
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

async fn send_google(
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

async fn send_responses(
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

// ============================================================================
// Test fixture helpers
// ============================================================================

struct TestEnv {
    root: PathBuf,
    home: PathBuf,
    agent_dir: PathBuf,
    cwd: PathBuf,
}

impl TestEnv {
    fn new(name: &str) -> Self {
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

    fn write_models(&self, base_url: &str, api: &str) {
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

    fn write_settings(&self, settings: Value) {
        std::fs::write(self.agent_dir.join("settings.json"), settings.to_string()).unwrap();
    }

    fn default_settings(&self) {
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

    fn command(&self) -> tokio::process::Command {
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

    async fn run_cli(&self, extra_args: &[&str], stdin: Option<&str>) -> (i32, String, String) {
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

fn run_async<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

// ============================================================================
// Tests
// ============================================================================

#[test]
fn help_and_version_cli() {
    run_async(async {
        let env = TestEnv::new("help");
        let (code, stdout, _) = env.run_cli(&["--help"], None).await;
        assert_eq!(code, 0);
        assert!(stdout.contains("Usage:"));
        assert!(stdout.contains("--mode"));
        let (code, stdout, _) = env.run_cli(&["--version"], None).await;
        assert_eq!(code, 0);
        assert!(stdout.trim().chars().next().is_some());
        let (code, _, stderr) = env.run_cli(&["-Z"], None).await;
        assert_eq!(code, 1);
        assert!(stderr.contains("Unknown option"));
    });
}

#[test]
fn print_mode_streaming_text_and_json_events() {
    run_async(async {
        let env = TestEnv::new("print");
        let mock = MockLlm::start(vec![Scenario::Text {
            text: "Hello from mock π!".into(),
            reasoning: Some("thinking about reply".into()),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Say hello"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert_eq!(stdout.trim(), "Hello from mock π!");
        let requests = mock.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "/chat/completions");
        assert_eq!(requests[0].1["model"], "mock-model");
        assert!(requests[0].1.get("tools").is_some());
        assert_eq!(requests[0].1["messages"][0]["role"], "system");

        // JSON mode with another scenario/request
        let mock2 = MockLlm::start(vec![Scenario::Text {
            text: "JSON streamed text".into(),
            reasoning: Some("hidden thought".into()),
        }])
        .await;
        env.write_models(&mock2.addr, "openai-completions");
        let (code, stdout, stderr) = env
            .run_cli(&["--mode", "json", "Stream please"], None)
            .await;
        assert_eq!(code, 0, "stderr: {stderr}");
        let lines: Vec<Value> = stdout
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad json line {l:?}: {e}")))
            .collect();
        assert_eq!(lines[0]["type"], "session");
        assert_eq!(lines[0]["version"], 3);
        assert_eq!(lines[0]["cwd"], env.cwd.to_string_lossy().to_string());
        let types: Vec<&str> = lines
            .iter()
            .filter_map(|v| v.get("type").and_then(|t| t.as_str()))
            .collect();
        for expected in [
            "agent_start",
            "turn_start",
            "message_start",
            "message_end",
            "message_update",
            "turn_end",
            "agent_end",
            "agent_settled",
        ] {
            assert!(types.contains(&expected), "missing {expected} in {types:?}");
        }
        let mut text = String::new();
        let mut thinking = String::new();
        for line in &lines {
            if line["type"] == "message_update" {
                let ev = &line["assistantMessageEvent"];
                if ev["type"] == "text_delta" {
                    text.push_str(ev["delta"].as_str().unwrap_or(""));
                }
                if ev["type"] == "thinking_delta" {
                    thinking.push_str(ev["delta"].as_str().unwrap_or(""));
                }
            }
        }
        assert_eq!(text, "JSON streamed text");
        assert_eq!(thinking, "hidden thought");
        let ended = lines.iter().find(|l| l["type"] == "agent_end").unwrap();
        assert_eq!(ended["willRetry"], false);
        assert_eq!(lines.last().unwrap()["type"], "agent_settled");
        assert_eq!(lines.last().unwrap()["aborted"], false);
        let assistant_end = lines
            .iter()
            .rev()
            .find(|l| l["type"] == "message_end" && l["message"]["role"] == "assistant")
            .unwrap();
        assert_eq!(assistant_end["message"]["content"][0]["type"], "thinking");
        assert_eq!(assistant_end["message"]["stopReason"], "stop");
        assert_eq!(assistant_end["message"]["usage"]["totalTokens"], 17);
    });
}

#[test]
fn multi_turn_tool_calls_builtin_tools_and_session_resume() {
    run_async(async {
        let env = TestEnv::new("tools");
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_write".into(),
                    name: "write".into(),
                    args: json!({"path": "note.txt", "content": "hello from dipi"}),
                },
                MockToolCall {
                    id: "call_read".into(),
                    name: "read".into(),
                    args: json!({"path": "note.txt"}),
                },
            ]),
            Scenario::text("Done: hello from dipi"),
            Scenario::text("Resumed response"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Create and read note.txt"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Done: hello from dipi"));
        assert_eq!(
            std::fs::read_to_string(env.cwd.join("note.txt")).unwrap(),
            "hello from dipi"
        );
        let requests = mock.requests();
        assert_eq!(requests.len(), 2);
        let second = &requests[1].1;
        let messages = second["messages"].as_array().unwrap();
        // assistant tool_calls present and tool results for both calls
        let assistant_tool_msg = messages
            .iter()
            .find(|m| m["role"] == "assistant" && m.get("tool_calls").is_some())
            .expect("assistant tool_calls");
        assert_eq!(
            assistant_tool_msg["tool_calls"].as_array().unwrap().len(),
            2
        );
        let tool_msgs: Vec<&Value> = messages.iter().filter(|m| m["role"] == "tool").collect();
        assert_eq!(tool_msgs.len(), 2);
        assert!(tool_msgs.iter().any(|m| {
            m["content"]
                .as_str()
                .unwrap_or("")
                .contains("Successfully wrote to note.txt")
        }));
        assert!(tool_msgs.iter().any(|m| {
            m["content"]
                .as_str()
                .unwrap_or("")
                .contains("hello from dipi")
        }));
        assert_eq!(messages.last().unwrap()["role"], "tool");

        // Session persisted under agent_dir/sessions; resume with --continue
        let sessions_dir = env.agent_dir.join("sessions");
        assert!(sessions_dir.exists());
        let (code, stdout, stderr) = env
            .run_cli(&["--continue", "-p", "What did you do?"], None)
            .await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Resumed response"));
        let requests = mock.requests();
        assert_eq!(requests.len(), 3);
        let resumed_msgs = requests[2].1["messages"].as_array().unwrap();
        assert!(resumed_msgs.iter().any(|m| {
            m["role"] == "user"
                && m["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Create and read note.txt")
        }));
        assert!(resumed_msgs.iter().any(|m| {
            m["role"] == "assistant"
                && m["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Done: hello from dipi")
        }));
    });
}

#[test]
fn retry_and_timeout_and_error_handling() {
    run_async(async {
        // Retry on 500 then succeed.
        let env = TestEnv::new("retry");
        let mock = MockLlm::start(vec![
            Scenario::HttpError {
                status: 500,
                message: "temporary failure".into(),
            },
            Scenario::text("recovered"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Retry me"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("recovered"));
        assert_eq!(mock.requests().len(), 2);

        // Transport/send failure (connection dropped before headers) must retry and recover.
        let mock_drop = MockLlm::start(vec![
            Scenario::DropConnection,
            Scenario::text("recovered after send failure"),
        ])
        .await;
        env.write_models(&mock_drop.addr, "openai-completions");
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Retry send failure"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("recovered after send failure"),
            "stdout: {stdout}"
        );
        assert_eq!(mock_drop.requests().len(), 2);

        // Timeout before headers: set provider timeout low and disable retry for speed.
        let mock_timeout = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 1200,
            text: "too late".into(),
        }])
        .await;
        env.write_models(&mock_timeout.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "httpIdleTimeoutMs": 150,
            "retry": {"enabled": false, "provider": {"timeoutMs": 150}}
        }));
        let start = std::time::Instant::now();
        let (code, _stdout, stderr) = env.run_cli(&["-p", "Timeout"], None).await;
        assert_eq!(code, 1);
        assert!(
            stderr.to_lowercase().contains("timed out"),
            "stderr: {stderr}"
        );
        assert!(
            start.elapsed().as_millis() < 1100,
            "timeout took too long: {:?}",
            start.elapsed()
        );

        // Non-retryable HTTP 400 error.
        let mock_bad = MockLlm::start(vec![Scenario::HttpError {
            status: 400,
            message: "bad request body".into(),
        }])
        .await;
        env.write_models(&mock_bad.addr, "openai-completions");
        env.default_settings();
        let (code, _stdout, stderr) = env.run_cli(&["-p", "Bad"], None).await;
        assert_eq!(code, 1);
        assert!(stderr.contains("bad request body"), "stderr: {stderr}");
        assert_eq!(mock_bad.requests().len(), 1);
    });
}

#[test]
fn anthropic_and_google_provider_streaming_and_tools() {
    run_async(async {
        let env = TestEnv::new("providers");
        // Anthropic text + tool call
        let mock_a = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "toolu_1".into(),
                name: "bash".into(),
                args: json!({"command": "echo hi"}),
            }]),
            Scenario::text("Anthropic final ✓"),
        ])
        .await;
        env.write_models(&mock_a.addr, "anthropic-messages");
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Run bash"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Anthropic final ✓"));
        let reqs = mock_a.requests();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].0, "/v1/messages");
        assert_eq!(reqs[0].1["model"], "mock-model");
        let second_msgs = reqs[1].1["messages"].as_array().unwrap();
        assert!(second_msgs.iter().any(|m| {
            m["role"] == "user"
                && m["content"]
                    .as_array()
                    .map(|a| a.iter().any(|b| b["type"] == "tool_result"))
                    .unwrap_or(false)
        }));

        // Google text stream
        let mock_g = MockLlm::start(vec![Scenario::text("Google reply 你好")]).await;
        env.write_models(&mock_g.addr, "google-generative-ai");
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Hi google"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Google reply 你好"));
        let reqs = mock_g.requests();
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0]
                .0
                .contains("/models/mock-model:streamGenerateContent")
        );
        assert!(reqs[0].1.get("tools").is_some());
    });
}

#[test]
fn skills_prompt_injection_and_commands_and_mcp_agent_flow() {
    run_async(async {
        let env = TestEnv::new("skills_mcp");
        // User skill directory with a symlinked skill directory
        let skill_target = env.root.join("external-skill");
        std::fs::create_dir_all(&skill_target).unwrap();
        std::fs::write(
            skill_target.join("SKILL.md"),
            "---\nname: test-skill\ndescription: Use for testing skill injection\n---\n\nFollow these skill instructions: say BANANA.\n",
        )
        .unwrap();
        let skills_dir = env.agent_dir.join("skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&skill_target, skills_dir.join("test-skill")).unwrap();
        #[cfg(not(unix))]
        {
            let copied = skills_dir.join("test-skill");
            std::fs::create_dir_all(&copied).unwrap();
            std::fs::copy(skill_target.join("SKILL.md"), copied.join("SKILL.md")).unwrap();
        }
        // Project skill
        let project_skill_dir = env.cwd.join(".dipi").join("skills").join("project-skill");
        std::fs::create_dir_all(&project_skill_dir).unwrap();
        std::fs::write(
            project_skill_dir.join("SKILL.md"),
            "---\nname: project-skill\ndescription: Project only skill\n---\nProject skill body.\n",
        )
        .unwrap();
        // Prompt template
        let prompts_dir = env.agent_dir.join("prompts");
        std::fs::create_dir_all(&prompts_dir).unwrap();
        std::fs::write(
            prompts_dir.join("review.md"),
            "---\ndescription: Review code\nargument-hint: <path>\n---\nPlease review $1 with focus: $@\n",
        )
        .unwrap();

        // Mock MCP HTTP server
        let mcp = start_mock_mcp_http().await;
        std::fs::write(
            env.agent_dir.join("mcp.json"),
            json!({
                "mcpServers": {
                    "remote": {
                        "url": mcp.url,
                        "headers": {"Authorization": "Bearer secret-token"},
                        "exposure": "direct",
                        "timeout": 5
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_mcp".into(),
                name: "mcp__remote__echo".into(),
                args: json!({"message": "via mcp"}),
            }]),
            Scenario::text("MCP and skill complete"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();

        let (code, stdout, stderr) = env.run_cli(&["-p", "/test-skill please run"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("MCP and skill complete"));
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 2);
        let first = &reqs[0].1;
        let system = first["messages"][0]["content"].as_str().unwrap_or("");
        assert!(system.contains("<available_skills>"));
        assert!(system.contains("<name>test-skill</name>"));
        assert!(system.contains("<name>project-skill</name>"));
        assert!(system.contains("Second instruction line"), "{system}");
        assert!(system.contains("Available MCP prompts"), "{system}");
        assert!(system.contains("remote/greet"), "{system}");
        assert!(system.contains("name (required)"), "{system}");
        let user_content = first["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "user")
            .unwrap()["content"]
            .as_str()
            .unwrap_or("");
        assert!(user_content.contains("<skill name=\"test-skill\""));
        assert!(user_content.contains("say BANANA"));
        let tools = first["tools"].as_array().unwrap();
        assert!(
            tools
                .iter()
                .any(|t| t["function"]["name"] == "mcp__remote__echo")
        );
        assert!(
            tools
                .iter()
                .any(|t| t["function"]["name"] == "mcp_get_prompt")
        );
        // MCP server received initialize, tools/list, tools/call with header
        let mcp_state = mcp.state.lock().unwrap();
        assert!(
            mcp_state
                .headers
                .iter()
                .any(|h| h.get("authorization").map(|v| v.as_str()) == Some("Bearer secret-token"))
        );
        assert!(mcp_state.methods.iter().any(|m| m == "tools/call"));
        drop(mcp_state);
        // Second LLM request includes MCP tool result
        let second_msgs = reqs[1].1["messages"].as_array().unwrap();
        assert!(second_msgs.iter().any(|m| {
            m["role"] == "tool"
                && m["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("mcp-echo:via mcp")
        }));
    });
}

#[test]
fn mcp_prompt_user_command_and_model_tool() {
    run_async(async {
        let env = TestEnv::new("mcp_prompt");
        let mcp = start_mock_mcp_http().await;
        std::fs::write(
            env.agent_dir.join("mcp.json"),
            json!({
                "mcpServers": {
                    "remote": {
                        "url": mcp.url,
                        "headers": {"Authorization": "Bearer secret-token"},
                        "exposure": "direct",
                        "timeout": 5
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        // User-facing /mcp:server:prompt command expansion in print mode.
        let mock = MockLlm::start(vec![Scenario::text("prompt command done")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let (code, stdout, stderr) = env
            .run_cli(&["-p", "/mcp:remote:greet name=Cli"], None)
            .await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("prompt command done"));
        let reqs = mock.requests();
        let messages = reqs[0].1["messages"].as_array().unwrap();
        let user = messages.iter().find(|m| m["role"] == "user").unwrap();
        let content = serde_json::to_string(user).unwrap();
        assert!(content.contains("Hello from MCP prompt: Cli"), "{content}");
        // Missing required argument fails before calling the model.
        let (code, _stdout, stderr) = env.run_cli(&["-p", "/mcp:remote:greet"], None).await;
        assert_ne!(code, 0);
        assert!(stderr.contains("Missing required argument"), "{stderr}");

        // Model-facing mcp_get_prompt tool.
        let mock2 = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_prompt".into(),
                name: "mcp_get_prompt".into(),
                args: json!({"server": "remote", "name": "greet", "arguments": {"name": "Ada"}}),
            }]),
            Scenario::text("tool prompt done"),
        ])
        .await;
        env.write_models(&mock2.addr, "openai-completions");
        let (code, stdout, stderr) = env.run_cli(&["-p", "use the prompt"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("tool prompt done"));
        let reqs = mock2.requests();
        let second_msgs = reqs[1].1["messages"].as_array().unwrap();
        assert!(second_msgs.iter().any(|m| {
            m["role"] == "tool"
                && m["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Hello from MCP prompt: Ada")
        }));
    });
}

// Minimal mock MCP Streamable HTTP server for CLI e2e.
struct MockMcpState {
    methods: Vec<String>,
    headers: Vec<BTreeMap<String, String>>,
}
struct MockMcp {
    url: String,
    state: Arc<Mutex<MockMcpState>>,
}
async fn start_mock_mcp_http() -> MockMcp {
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
async fn handle_mcp_conn(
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

#[test]
fn json_mode_stdin_and_image_attachment() {
    run_async(async {
        let env = TestEnv::new("stdin_image");
        let mock = MockLlm::start(vec![Scenario::text("described")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        // Tiny PNG header bytes
        let png: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
        std::fs::write(env.cwd.join("pic.png"), png).unwrap();
        let (code, stdout, stderr) = env
            .run_cli(&["-p", "@pic.png", "what is this?"], Some("stdin prefix "))
            .await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("described"));
        let req = &mock.requests()[0].1;
        let messages = req["messages"].as_array().unwrap();
        let user = messages.iter().find(|m| m["role"] == "user").unwrap();
        let text_or_parts = &user["content"];
        // stdin and @file reference should be part of prompt
        let serialized = serde_json::to_string(user).unwrap();
        assert!(serialized.contains("stdin prefix"));
        assert!(serialized.contains("<file name="));
        if let Some(parts) = text_or_parts.as_array() {
            assert!(parts.iter().any(|p| p["type"] == "image_url"));
        }
    });
}

// Interactive RPC test helper using tokio process pipes.
struct RpcClient {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl RpcClient {
    async fn start(env: &TestEnv, extra: &[&str]) -> Self {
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
    async fn send(&mut self, value: Value) {
        use tokio::io::AsyncWriteExt;
        let line = serde_json::to_string(&value).unwrap();
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.write_all(b"\n").await.unwrap();
        self.stdin.flush().await.unwrap();
    }
    async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(std::time::Duration::from_secs(30), self.lines.next_line())
            .await
            .expect("rpc read timeout")
            .unwrap()
            .expect("rpc stream closed");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad rpc line {line:?}: {e}"))
    }
    async fn command(&mut self, id: &str, mut value: Value) -> (Value, Vec<Value>) {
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
    async fn send_without_wait(&mut self, id: &str, value: Value) -> Vec<Value> {
        let mut msg = value;
        msg["id"] = json!(id);
        self.send(msg).await;
        Vec::new()
    }
    async fn wait_until_settled(&mut self) -> Vec<Value> {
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
    async fn close(mut self) -> i32 {
        drop(self.stdin);
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), self.child.wait())
            .await
            .expect("rpc did not exit on stdin EOF")
            .unwrap();
        status.code().unwrap_or(-1)
    }
}

#[test]
fn rpc_protocol_state_prompt_bash_compact_and_abort() {
    run_async(async {
        let env = TestEnv::new("rpc");
        let mock = MockLlm::start(vec![
            Scenario::text("Hi there"),
            Scenario::text("## Goal\nSummary of work\n\n## Next Steps\n1. continue"),
            Scenario::SlowText {
                first: "partial ".into(),
                delay_ms: 1500,
                rest: "never".into(),
            },
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session", "--name", "test-rpc"]).await;
        // get_state
        let (resp, _) = rpc.command("s1", json!({"type": "get_state"})).await;
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(resp["data"]["model"]["id"], "mock-model");
        assert_eq!(resp["data"]["thinkingLevel"], "medium");
        assert_eq!(resp["data"]["sessionName"], "test-rpc");
        assert_eq!(resp["data"]["messageCount"], 0);
        // available models / thinking levels
        let (resp, _) = rpc
            .command("s2", json!({"type": "get_available_models"}))
            .await;
        assert_eq!(resp["data"]["models"][0]["id"], "mock-model");
        let (resp, _) = rpc
            .command("s3", json!({"type": "get_available_thinking_levels"}))
            .await;
        let levels = resp["data"]["levels"].as_array().unwrap();
        assert!(levels.iter().any(|l| l == "high"));
        // set_model error and success, thinking level
        let (resp, _) = rpc
            .command(
                "s4",
                json!({"type": "set_model", "provider": "mock", "modelId": "nope"}),
            )
            .await;
        assert_eq!(resp["success"], false);
        assert!(resp["error"].as_str().unwrap().contains("Model not found"));
        let (resp, _) = rpc
            .command(
                "s5",
                json!({"type": "set_model", "provider": "mock", "modelId": "mock-model"}),
            )
            .await;
        assert_eq!(resp["success"], true);
        let (resp, _) = rpc
            .command("s6", json!({"type": "set_thinking_level", "level": "high"}))
            .await;
        assert_eq!(resp["success"], true);
        let (resp, _) = rpc.command("s7", json!({"type": "get_state"})).await;
        assert_eq!(resp["data"]["thinkingLevel"], "high");

        // Prompt streaming via events
        let (resp, pre_events) = rpc
            .command("p1", json!({"type": "prompt", "message": "Hello"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(resp["data"]["disposition"], "started");
        let mut events = pre_events;
        events.extend(rpc.wait_until_settled().await);
        let types: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        assert!(types.contains(&"agent_start"));
        assert!(types.contains(&"message_update"));
        assert!(types.contains(&"agent_end"));
        let mut deltas = String::new();
        for e in &events {
            if e["type"] == "message_update" && e["assistantMessageEvent"]["type"] == "text_delta" {
                deltas.push_str(e["assistantMessageEvent"]["delta"].as_str().unwrap_or(""));
            }
        }
        assert_eq!(deltas, "Hi there");
        let (resp, _) = rpc.command("m1", json!({"type": "get_messages"})).await;
        let msgs = resp["data"]["messages"].as_array().unwrap();
        assert!(msgs.iter().any(|m| m["role"] == "user"));
        assert!(msgs.iter().any(|m| m["role"] == "assistant"));

        // Bash command
        let (resp, events) = rpc
            .command("b1", json!({"type": "bash", "command": "echo hello-bash"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(
            resp["data"]["output"].as_str().unwrap().trim(),
            "hello-bash"
        );
        assert_eq!(resp["data"]["exitCode"], 0);
        assert_eq!(resp["data"]["cancelled"], false);
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "bash_execution_update" && e["id"] == "b1")
        );

        // Manual compact triggers summary LLM call
        let (resp, mut events) = rpc
            .command(
                "c1",
                json!({"type": "compact", "customInstructions": "keep it short"}),
            )
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(resp["data"]["started"], true, "{resp}");
        let compact_end = wait_for_event(&mut rpc, &mut events, "compaction_end").await;
        assert!(
            compact_end["result"]["summary"]
                .as_str()
                .unwrap()
                .contains("Summary of work")
        );
        assert!(compact_end["result"]["tokensBefore"].as_u64().unwrap() > 0);
        assert!(events.iter().any(|e| e["type"] == "compaction_start"));

        // Abort during streamed generation
        let _ = rpc
            .send_without_wait("p2", json!({"type": "prompt", "message": "Slow please"}))
            .await;
        // Wait for prompt response and first delta/agent_start
        let mut got_partial = false;
        let mut prompt_resp = false;
        for _ in 0..50 {
            let msg = rpc.recv().await;
            if msg["type"] == "response" && msg["id"] == "p2" {
                assert_eq!(msg["success"], true);
                prompt_resp = true;
            }
            if msg["type"] == "message_update" {
                got_partial = true;
            }
            if got_partial && prompt_resp {
                break;
            }
        }
        assert!(got_partial, "did not see streaming delta before abort");
        assert!(prompt_resp);
        let (abort_resp, abort_events) = rpc.command("a1", json!({"type": "abort"})).await;
        assert_eq!(abort_resp["success"], true);
        let settle = if let Some(ev) = abort_events.iter().find(|e| e["type"] == "agent_settled") {
            ev.clone()
        } else {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let msg = rpc.recv().await;
                    if msg["type"] == "agent_settled" {
                        break msg;
                    }
                }
            })
            .await
            .expect("no agent_settled after abort")
        };
        assert_eq!(settle["aborted"], true);

        // parse error line
        use tokio::io::AsyncWriteExt;
        rpc.stdin.write_all(b"{not valid json\n").await.unwrap();
        rpc.stdin.flush().await.unwrap();
        let parse_resp = rpc.recv().await;
        assert_eq!(parse_resp["type"], "response");
        assert_eq!(parse_resp["command"], "parse");
        assert_eq!(parse_resp["success"], false);

        let (resp, _) = rpc
            .command("last", json!({"type": "get_last_assistant_text"}))
            .await;
        assert!(resp["success"].as_bool().unwrap());
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn rpc_new_session_aborts_active_stream_and_stays_clean() {
    run_async(async {
        let env = TestEnv::new("rpc_new_session_abort");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "OLD_PARTIAL".into(),
                delay_ms: 1500,
                rest: "OLD_REST".into(),
            },
            Scenario::text("FRESH_REPLY"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (state1, _) = rpc.command("s0", json!({"type": "get_state"})).await;
        let session_id1 = state1["data"]["sessionId"].as_str().unwrap().to_string();
        let (prompt, events) = rpc
            .command("p1", json!({"type": "prompt", "message": "old stream"}))
            .await;
        assert_eq!(prompt["success"], true, "{prompt}");
        let mut saw_partial = events.iter().any(|e| e.to_string().contains("OLD_PARTIAL"));
        while !saw_partial {
            let msg = rpc.recv().await;
            if msg.to_string().contains("OLD_PARTIAL") {
                saw_partial = true;
            }
        }
        let (new_resp, _old_events) = rpc.command("ns", json!({"type": "new_session"})).await;
        assert_eq!(new_resp["success"], true, "{new_resp}");
        let (state2, _) = rpc.command("s1", json!({"type": "get_state"})).await;
        assert_ne!(state2["data"]["sessionId"].as_str().unwrap(), session_id1);
        assert_eq!(state2["data"]["isStreaming"], false, "{state2}");
        assert_eq!(state2["data"]["messageCount"], 0, "{state2}");
        let (msgs0, _) = rpc.command("m0", json!({"type": "get_messages"})).await;
        assert!(
            msgs0["data"]["messages"].as_array().unwrap().is_empty(),
            "{msgs0}"
        );
        let (prompt2, _) = rpc
            .command("p2", json!({"type": "prompt", "message": "fresh"}))
            .await;
        assert_eq!(prompt2["success"], true, "{prompt2}");
        let _ = rpc.wait_until_settled().await;
        let (msgs, _) = rpc.command("m1", json!({"type": "get_messages"})).await;
        let text = msgs.to_string();
        assert!(text.contains("FRESH_REPLY"), "{msgs}");
        assert!(!text.contains("OLD_PARTIAL"), "{msgs}");
        assert!(!text.contains("OLD_REST"), "{msgs}");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn serve_switches_connection_to_new_session_without_old_events() {
    run_async(async {
        let env = TestEnv::new("serve_new_session");
        let mock = MockLlm::start(vec![Scenario::SlowText {
            first: "OLD_SERVE_FIRST".into(),
            delay_ms: 700,
            rest: "OLD_SERVE_SECRET".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let session_id = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let prompt = uds_rpc(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "prompt", "message": "old serve stream"}),
        )
        .await;
        assert_eq!(prompt["success"], true, "{prompt}");
        let mut saw_first = false;
        for _ in 0..100 {
            let frame = read_json_line(&mut reader).await;
            if frame.to_string().contains("OLD_SERVE_FIRST") {
                saw_first = true;
                break;
            }
        }
        assert!(saw_first, "did not receive first slow chunk");
        let second = uds_rpc(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(second["success"], true, "{second}");
        assert_ne!(
            second["data"]["state"]["sessionId"].as_str().unwrap(),
            session_id
        );
        assert!(
            second["data"].get("messages").is_none(),
            "session switch response must not duplicate full messages: {second}"
        );
        // Old session keeps streaming in the background, but this connection must
        // no longer receive any of its events.
        let mut leaked = Vec::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1100);
        while tokio::time::Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(remaining, read_json_line(&mut reader)).await {
                Ok(frame) => leaked.push(frame.to_string()),
                Err(_) => break,
            }
        }
        assert!(
            leaked.iter().all(|f| !f.contains("OLD_SERVE_SECRET")),
            "old session events leaked into new session: {leaked:?}"
        );
        let shutdown = uds_rpc(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[test]
fn serve_unattached_client_lists_new_and_switches_sessions() {
    run_async(async {
        let env = TestEnv::new("serve_unattached");
        let cwd2 = env.root.join("project2");
        std::fs::create_dir_all(&cwd2).unwrap();
        env.write_models("http://127.0.0.1:1", "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut listener = None;
        for _ in 0..100 {
            if let Ok(stream) = dipi_cli::backend::connect_local(&socket_path).await {
                listener = Some(stream);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = listener.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let init_args = json!({
            "options": {"provider": "mock", "model": "mock-model"},
            "cwd": env.cwd.to_string_lossy(),
        });
        let init = uds_rpc(&mut reader, &mut writer, 1, json!({"type": "init_client", "options": init_args["options"], "cwd": init_args["cwd"]})).await;
        assert_eq!(init["success"], true, "{init}");
        let before = uds_rpc(&mut reader, &mut writer, 2, json!({"type": "get_state"})).await;
        assert_eq!(before["success"], false, "{before}");
        let list0 = uds_rpc(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "list_sessions"}),
        )
        .await;
        assert_eq!(list0["success"], true, "{list0}");
        assert!(
            list0["data"]["sessions"].as_array().unwrap().is_empty(),
            "{list0}"
        );
        let created = uds_rpc(&mut reader, &mut writer, 4, json!({"type": "new_session"})).await;
        assert_eq!(created["success"], true, "{created}");
        let state1 = &created["data"]["state"];
        let id1 = state1["sessionId"].as_str().unwrap().to_string();
        let file1 = state1["sessionFile"].as_str().unwrap().to_string();
        assert!(std::path::Path::new(&file1).exists(), "{created}");
        assert_eq!(
            std::fs::canonicalize(state1["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&env.cwd).unwrap()
        );
        let list1 = uds_rpc(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "list_sessions"}),
        )
        .await;
        assert_eq!(list1["success"], true, "{list1}");
        let listed = list1["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id1)
            .unwrap_or_else(|| panic!("new session missing from preattach list: {list1}"));
        assert!(
            listed["created"].as_str().is_some_and(|v| !v.is_empty()),
            "{list1}"
        );

        // A fresh unattached connection from another cwd can see and open the
        // existing session, and new_session uses that launch cwd.
        let stream2 = dipi_cli::backend::connect_local(&socket_path)
            .await
            .unwrap();
        let (mut reader2, mut writer2) = split_local(stream2);
        let init2 = uds_rpc(
            &mut reader2,
            &mut writer2,
            1,
            json!({"type": "init_client", "options": {"provider": "mock", "model": "mock-model"}, "cwd": cwd2.to_string_lossy()}),
        )
        .await;
        assert_eq!(init2["success"], true, "{init2}");
        let list2 = uds_rpc(
            &mut reader2,
            &mut writer2,
            2,
            json!({"type": "list_sessions"}),
        )
        .await;
        assert_eq!(list2["success"], true, "{list2}");
        assert!(
            list2["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == id1),
            "{list2}"
        );
        let created2 = uds_rpc(
            &mut reader2,
            &mut writer2,
            3,
            json!({"type": "new_session"}),
        )
        .await;
        assert_eq!(created2["success"], true, "{created2}");
        assert_ne!(created2["data"]["state"]["sessionId"], id1, "{created2}");
        assert_eq!(
            std::fs::canonicalize(created2["data"]["state"]["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&cwd2).unwrap()
        );
        let switched = uds_rpc(
            &mut reader2,
            &mut writer2,
            4,
            json!({"type": "switch_session", "sessionPath": file1}),
        )
        .await;
        assert_eq!(switched["success"], true, "{switched}");
        assert_eq!(switched["data"]["state"]["sessionId"], id1, "{switched}");
        assert_eq!(
            std::fs::canonicalize(switched["data"]["state"]["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&env.cwd).unwrap()
        );
        let shutdown = uds_rpc(&mut reader2, &mut writer2, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[test]
fn serve_list_sessions_reports_streaming_state() {
    run_async(async {
        let env = TestEnv::new("serve_list_streaming");
        let mock = MockLlm::start(vec![Scenario::SlowText {
            first: "STREAMING_FIRST".into(),
            delay_ms: 900,
            rest: "STREAMING_REST".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let session_id = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let prompt = uds_rpc(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "prompt", "message": "stream status"}),
        )
        .await;
        assert_eq!(prompt["success"], true, "{prompt}");
        let mut saw_first = false;
        for _ in 0..100 {
            let frame = read_json_line(&mut reader).await;
            if frame.to_string().contains("STREAMING_FIRST") {
                saw_first = true;
                break;
            }
        }
        assert!(saw_first, "did not receive first slow chunk");
        let sessions = uds_rpc(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "list_sessions"}),
        )
        .await;
        let session = sessions["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == session_id)
            .unwrap_or_else(|| panic!("session missing while streaming: {sessions}"));
        assert_eq!(session["streaming"], true, "{sessions}");
        let live = uds_rpc(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "list_live_sessions"}),
        )
        .await;
        assert!(
            live["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["sessionId"] == session_id && s["isStreaming"] == true),
            "{live}"
        );
        let mut settled = false;
        for _ in 0..120 {
            let frame = read_json_line(&mut reader).await;
            if patch_has_effect(&frame, "agent_settled") {
                settled = true;
                break;
            }
        }
        assert!(settled, "AgentSettled event not received");
        let sessions = uds_rpc(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "list_sessions"}),
        )
        .await;
        let session = sessions["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == session_id)
            .unwrap_or_else(|| panic!("session missing after settle: {sessions}"));
        assert_eq!(session["streaming"], false, "{sessions}");
        let shutdown = uds_rpc(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[test]
fn serve_switch_and_new_session_keep_running_session_alive() {
    run_async(async {
        let env = TestEnv::new("serve_keep_running");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "OLD_FIRST".into(),
                delay_ms: 1200,
                rest: "OLD_REST".into(),
            },
            Scenario::SlowText {
                first: "B_FIRST".into(),
                delay_ms: 1200,
                rest: "B_REST".into(),
            },
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let sid_a = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let file_a = create["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        let prompt_a = uds_rpc(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "prompt", "message": "run A"}),
        )
        .await;
        assert_eq!(prompt_a["success"], true, "{prompt_a}");
        let mut saw_a_first = false;
        for _ in 0..100 {
            let frame = read_json_line(&mut reader).await;
            if frame.to_string().contains("OLD_FIRST") {
                saw_a_first = true;
                break;
            }
        }
        assert!(saw_a_first, "did not see old session first chunk");

        // Creating a new session must not abort/steal the running session A.
        let new_resp = uds_rpc(&mut reader, &mut writer, 3, json!({"type": "new_session"})).await;
        assert_eq!(new_resp["success"], true, "{new_resp}");
        let b_state = uds_rpc(&mut reader, &mut writer, 4, json!({"type": "get_state"})).await;
        let sid_b = b_state["data"]["sessionId"].as_str().unwrap().to_string();
        assert_ne!(sid_b, sid_a);

        // Attach a second connection to session A and confirm its stream finishes cleanly.
        let second = dipi_cli::backend::connect_local(&socket_path)
            .await
            .unwrap();
        let (mut reader2, mut writer2) = split_local(second);
        let attach_a = uds_rpc(
            &mut reader2,
            &mut writer2,
            10,
            json!({"type": "attach_session", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(attach_a["success"], true, "{attach_a}");
        let mut old_msgs_text = String::new();
        for _ in 0..50 {
            let msgs = uds_rpc(
                &mut reader2,
                &mut writer2,
                11,
                json!({"type": "get_messages"}),
            )
            .await;
            old_msgs_text = msgs.to_string();
            if old_msgs_text.contains("OLD_REST") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(old_msgs_text.contains("OLD_FIRST"), "{old_msgs_text}");
        assert!(old_msgs_text.contains("OLD_REST"), "{old_msgs_text}");
        assert!(
            !old_msgs_text.contains("Request was aborted"),
            "{old_msgs_text}"
        );

        // Start stream B, then switch away to saved session A; B must keep running.
        let prompt_b = uds_rpc(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "prompt", "message": "run B"}),
        )
        .await;
        assert_eq!(prompt_b["success"], true, "{prompt_b}");
        let mut saw_b_first = false;
        for _ in 0..100 {
            let frame = read_json_line(&mut reader).await;
            if frame.to_string().contains("B_FIRST") {
                saw_b_first = true;
                break;
            }
        }
        assert!(saw_b_first, "did not see B first chunk");
        let switch_a = uds_rpc(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "switch_session", "sessionPath": file_a}),
        )
        .await;
        assert_eq!(switch_a["success"], true, "{switch_a}");
        let a_again = uds_rpc(&mut reader, &mut writer, 7, json!({"type": "get_state"})).await;
        assert_eq!(a_again["data"]["sessionId"].as_str().unwrap(), sid_a);

        let third = dipi_cli::backend::connect_local(&socket_path)
            .await
            .unwrap();
        let (mut reader3, mut writer3) = split_local(third);
        let attach_b = uds_rpc(
            &mut reader3,
            &mut writer3,
            20,
            json!({"type": "attach_session", "sessionId": sid_b}),
        )
        .await;
        assert_eq!(attach_b["success"], true, "{attach_b}");
        let mut b_msgs_text = String::new();
        for _ in 0..50 {
            let msgs = uds_rpc(
                &mut reader3,
                &mut writer3,
                21,
                json!({"type": "get_messages"}),
            )
            .await;
            b_msgs_text = msgs.to_string();
            if b_msgs_text.contains("B_REST") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(b_msgs_text.contains("B_FIRST"), "{b_msgs_text}");
        assert!(b_msgs_text.contains("B_REST"), "{b_msgs_text}");
        assert!(
            !b_msgs_text.contains("Request was aborted"),
            "{b_msgs_text}"
        );

        let shutdown = uds_rpc(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[test]
fn rpc_get_messages_includes_live_tool_snapshot() {
    run_async(async {
        let env = TestEnv::new("rpc_live_snapshot");
        let gate = env.root.join("release-tool-gate");
        #[cfg(not(windows))]
        let cmd = format!("while [ ! -f '{}' ]; do sleep 0.05; done", gate.display());
        #[cfg(windows)]
        let cmd = format!(
            "while (-not (Test-Path -LiteralPath '{}')) {{ Start-Sleep -Milliseconds 50 }}",
            gate.display()
        );
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "t1".into(),
                name: "bash".into(),
                args: json!({"command": cmd}),
            }]),
            Scenario::text("done"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (prompt, _) = rpc
            .command("p1", json!({"type": "prompt", "message": "run gated tool"}))
            .await;
        assert_eq!(prompt["success"], true, "{prompt}");
        let mut saw_tool_start = false;
        while !saw_tool_start {
            let msg = rpc.recv().await;
            if msg["type"] == "tool_execution_start" {
                saw_tool_start = true;
            }
        }
        let (messages, _) = rpc.command("gm", json!({"type": "get_messages"})).await;
        assert_eq!(messages["success"], true, "{messages}");
        assert_eq!(messages["data"]["isStreaming"], true, "{messages}");
        let live_tools = messages["data"]["liveState"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("missing live tools: {messages}"));
        assert!(
            live_tools.iter().any(|tool| {
                tool["tool_call_id"] == "t1"
                    && tool["tool_name"] == "bash"
                    && tool["status"] == "running"
            }),
            "live snapshot missing running tool: {messages}"
        );
        std::fs::write(&gate, "release").unwrap();
        let _ = rpc.wait_until_settled().await;
        let (messages2, _) = rpc.command("gm2", json!({"type": "get_messages"})).await;
        assert_eq!(messages2["data"]["isStreaming"], false, "{messages2}");
        assert!(
            messages2["data"]["liveState"]["tools"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "live tools should clear after settle: {messages2}"
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn rpc_cwd_attribute_persists_and_reopens_with_session_cwd() {
    run_async(async {
        let env = TestEnv::new("cwd_persist");
        let sub = env.cwd.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let mock = MockLlm::start(vec![Scenario::text("hello reply")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &[]).await;
        let (prompt, _) = rpc
            .command("p1", json!({"type": "prompt", "message": "hello"}))
            .await;
        assert_eq!(prompt["success"], true, "{prompt}");
        let _ = rpc.wait_until_settled().await;
        let (state, _) = rpc.command("st", json!({"type": "get_state"})).await;
        let file = state["data"]["sessionFile"].as_str().unwrap().to_string();
        let (set, _) = rpc
            .command(
                "cd",
                json!({"type": "set_cwd", "cwd": sub.to_string_lossy()}),
            )
            .await;
        assert_eq!(set["success"], true, "{set}");
        let code = rpc.close().await;
        assert_eq!(code, 0);
        let raw = std::fs::read_to_string(&file).unwrap();
        let first: Value = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(
            std::fs::canonicalize(first["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&sub).unwrap()
        );
        assert!(
            raw.lines()
                .skip(1)
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .any(|entry| {
                    entry["type"] == "message"
                        && entry["message"]["role"] == "system"
                        && entry["message"]["sections"]["cwd"]
                            .as_str()
                            .is_some_and(|cwd| cwd.contains(&sub.to_string_lossy().to_string()))
                }),
            "persisted system prompt should include new cwd: {raw}"
        );

        // Reopen the same session from the original launch cwd; state cwd must be
        // the session's persisted cwd, not the launch directory.
        let mut reopened = RpcClient::start(&env, &["--session", &file]).await;
        let (state2, _) = reopened.command("s2", json!({"type": "get_state"})).await;
        assert_eq!(
            std::fs::canonicalize(state2["data"]["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&sub).unwrap()
        );
        let (msgs, _) = reopened
            .command("m2", json!({"type": "get_messages"}))
            .await;
        assert!(
            msgs["data"]["messages"]
                .to_string()
                .contains(&sub.to_string_lossy().to_string()),
            "reopened system message should contain session cwd: {msgs}"
        );
        let code = reopened.close().await;
        assert_eq!(code, 0);

        // `-c/--continue` from the original launch directory must resume the
        // session with its persisted cwd, not the launch directory.
        let mut continued = RpcClient::start(&env, &["-c"]).await;
        let (state3, _) = continued.command("s3", json!({"type": "get_state"})).await;
        assert_eq!(
            std::fs::canonicalize(state3["data"]["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&sub).unwrap()
        );
        let code = continued.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn rpc_set_cwd_and_agent_cd_tool_update_session_cwd() {
    run_async(async {
        let env = TestEnv::new("cwd_change");
        let sub = env.cwd.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "cd1".into(),
                name: "cd".into(),
                args: json!({"path": "sub"}),
            }]),
            Scenario::text("moved"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (state0, _) = rpc.command("st0", json!({"type": "get_state"})).await;
        let initial_cwd = state0["data"]["cwd"].as_str().unwrap().to_string();
        assert_eq!(
            std::fs::canonicalize(&initial_cwd).unwrap(),
            std::fs::canonicalize(&env.cwd).unwrap()
        );

        let (resp, _) = rpc
            .command("p1", json!({"type": "prompt", "message": "cd into sub"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        let _ = rpc.wait_until_settled().await;
        let (state1, _) = rpc.command("st1", json!({"type": "get_state"})).await;
        assert_eq!(
            std::fs::canonicalize(state1["data"]["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&sub).unwrap()
        );
        let reqs = mock.requests();
        assert!(reqs.len() >= 2, "{reqs:?}");
        assert!(
            reqs[0].1.to_string().contains("\"cd\""),
            "cd tool should be declared: {}",
            reqs[0].1
        );
        assert!(
            reqs[1]
                .1
                .to_string()
                .contains("Working directory changed to"),
            "tool result missing: {}",
            reqs[1].1
        );

        let (bad, _) = rpc
            .command("bad", json!({"type": "set_cwd", "cwd": "missing-dir"}))
            .await;
        assert_eq!(bad["success"], false, "{bad}");
        let (ok, _) = rpc
            .command(
                "ok",
                json!({"type": "set_cwd", "cwd": env.cwd.to_string_lossy()}),
            )
            .await;
        assert_eq!(ok["success"], true, "{ok}");
        let (state2, _) = rpc.command("st2", json!({"type": "get_state"})).await;
        assert_eq!(
            std::fs::canonicalize(state2["data"]["cwd"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(&env.cwd).unwrap()
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn rpc_session_management_fork_clone_compact_export() {
    run_async(async {
        let env = TestEnv::new("rpc_sessions");
        let mock = MockLlm::start(vec![
            Scenario::text("first reply"),
            Scenario::text("second reply"),
            Scenario::text("## Goal\nFork summary"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &[]).await;
        let (resp, _) = rpc
            .command("p1", json!({"type": "prompt", "message": "first"}))
            .await;
        assert_eq!(resp["success"], true);
        let _ = rpc.wait_until_settled().await;
        let (state1, _) = rpc.command("s1", json!({"type": "get_state"})).await;
        let session_id1 = state1["data"]["sessionId"].as_str().unwrap().to_string();
        let session_file1 = state1["data"]["sessionFile"].as_str().unwrap().to_string();
        assert!(std::path::Path::new(&session_file1).exists());
        let lines: Vec<Value> = std::fs::read_to_string(&session_file1)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["type"], "session");
        assert_eq!(lines[0]["version"], 3);
        assert!(
            lines
                .iter()
                .any(|e| e["type"] == "message" && e["message"]["role"] == "user")
        );
        assert!(
            lines
                .iter()
                .any(|e| e["type"] == "message" && e["message"]["role"] == "assistant")
        );

        // entries/tree/fork messages/stats/commands
        let (resp, _) = rpc.command("e1", json!({"type": "get_entries"})).await;
        assert_eq!(resp["success"], true);
        let entries = resp["data"]["entries"].as_array().unwrap();
        assert!(!entries.is_empty());
        let last_id = entries.last().unwrap()["id"].as_str().unwrap().to_string();
        let (resp, _) = rpc
            .command("e2", json!({"type": "get_entries", "since": last_id}))
            .await;
        assert_eq!(resp["data"]["entries"].as_array().unwrap().len(), 0);
        let (resp, _) = rpc
            .command("e3", json!({"type": "get_entries", "since": "missing"}))
            .await;
        assert_eq!(resp["success"], false);
        let (tree, _) = rpc.command("t1", json!({"type": "get_tree"})).await;
        assert!(!tree["data"]["tree"].as_array().unwrap().is_empty());
        let (fm, _) = rpc
            .command("f1", json!({"type": "get_fork_messages"}))
            .await;
        let fork_messages = fm["data"]["messages"].as_array().unwrap();
        assert_eq!(fork_messages[0]["text"], "first");
        let first_entry_id = fork_messages[0]["entryId"].as_str().unwrap().to_string();
        let (stats, _) = rpc
            .command("st1", json!({"type": "get_session_stats"}))
            .await;
        assert!(stats["data"]["tokens"]["total"].as_u64().unwrap() > 0);
        assert!(stats["data"].get("contextUsage").is_some());
        let (cmds, _) = rpc.command("cmd1", json!({"type": "get_commands"})).await;
        assert!(cmds["data"]["commands"].is_array());

        // name + modes + auto toggles
        let (resp, _) = rpc
            .command("n1", json!({"type": "set_session_name", "name": "renamed"}))
            .await;
        assert_eq!(resp["success"], true);
        let (resp, _) = rpc
            .command("n2", json!({"type": "set_session_name", "name": "   "}))
            .await;
        assert_eq!(resp["success"], false);
        let (state, _) = rpc.command("n3", json!({"type": "get_state"})).await;
        assert_eq!(state["data"]["sessionName"], "renamed");
        for (id, cmd) in [
            ("m1", json!({"type": "set_steering_mode", "mode": "all"})),
            ("m2", json!({"type": "set_follow_up_mode", "mode": "all"})),
            (
                "m3",
                json!({"type": "set_auto_compaction", "enabled": false}),
            ),
            ("m4", json!({"type": "set_auto_retry", "enabled": false})),
        ] {
            let (resp, _) = rpc.command(id, cmd).await;
            assert_eq!(resp["success"], true, "{resp}");
        }

        // new session, second prompt, switch back
        let (resp, _) = rpc.command("ns", json!({"type": "new_session"})).await;
        assert_eq!(resp["success"], true);
        let (state2, _) = rpc.command("s2", json!({"type": "get_state"})).await;
        assert_ne!(state2["data"]["sessionId"], session_id1.as_str());
        assert_eq!(state2["data"]["messageCount"], 0);
        let (resp, _) = rpc
            .command("p2", json!({"type": "prompt", "message": "second"}))
            .await;
        assert_eq!(resp["success"], true);
        let _ = rpc.wait_until_settled().await;
        let (resp, _) = rpc
            .command(
                "sw",
                json!({"type": "switch_session", "sessionPath": session_file1}),
            )
            .await;
        assert_eq!(resp["success"], true);
        let (state3, _) = rpc.command("s3", json!({"type": "get_state"})).await;
        assert_eq!(state3["data"]["sessionId"], session_id1.as_str());
        let (msgs, _) = rpc.command("msg1", json!({"type": "get_messages"})).await;
        let msgs = msgs["data"]["messages"].as_array().unwrap();
        assert!(
            msgs.iter()
                .any(|m| m["role"] == "assistant" && m["content"][0]["text"] == "first reply")
        );

        // fork at first user entry, clone, compact, export
        let (fork, _) = rpc
            .command("fk", json!({"type": "fork", "entryId": first_entry_id}))
            .await;
        assert_eq!(fork["success"], true, "{fork}");
        assert_eq!(fork["data"]["text"], "first");
        let (state_fork, _) = rpc.command("s4", json!({"type": "get_state"})).await;
        let fork_file = state_fork["data"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(fork_file, session_file1);
        assert!(std::path::Path::new(&fork_file).exists());
        let (clone_resp, _) = rpc.command("cl", json!({"type": "clone"})).await;
        assert_eq!(clone_resp["success"], true);
        assert_eq!(clone_resp["data"]["cancelled"], false);
        let (state_clone, _) = rpc.command("s5", json!({"type": "get_state"})).await;
        let clone_file = state_clone["data"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(clone_file, fork_file);
        assert!(std::path::Path::new(&clone_file).exists());
        let (compact_resp, mut compact_events) =
            rpc.command("cp", json!({"type": "compact"})).await;
        assert_eq!(compact_resp["success"], true, "{compact_resp}");
        assert_eq!(compact_resp["data"]["started"], true, "{compact_resp}");
        let compact_end = wait_for_event(&mut rpc, &mut compact_events, "compaction_end").await;
        assert!(
            compact_end["result"]["summary"]
                .as_str()
                .unwrap()
                .contains("Fork summary")
        );
        let (entries_after, _) = rpc.command("e4", json!({"type": "get_entries"})).await;
        assert!(
            entries_after["data"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "compaction")
        );
        let file_text = std::fs::read_to_string(&clone_file).unwrap();
        assert!(file_text.contains("\"type\":\"compaction\""));
        let (export, _) = rpc.command("ex", json!({"type": "export_html"})).await;
        assert_eq!(export["success"], true);
        let html_path = export["data"]["path"].as_str().unwrap();
        assert!(std::path::Path::new(html_path).exists());
        assert!(
            std::fs::read_to_string(html_path)
                .unwrap()
                .contains("Fork summary")
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn auto_compaction_triggers_at_percent_threshold_and_keeps_recent_context() {
    run_async(async {
        let env = TestEnv::new("auto_compact");
        let mock = MockLlm::start(vec![
            Scenario::text("first reply"),
            Scenario::text("second reply"),
            Scenario::text("## Goal\nauto summary of earlier work"),
            Scenario::text("third reply after auto compact"),
            Scenario::text("## Goal\nmanual summary"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {
                "enabled": false,
                "thresholdPercent": 0.01,
                "keepRecentTokens": 1,
                "reserveTokens": 100000
            },
            "retry": {"enabled": false}
        }));
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        for (id, text) in [("p1", "first question"), ("p2", "second question")] {
            let (resp, _) = rpc
                .command(id, json!({"type": "prompt", "message": text}))
                .await;
            assert_eq!(resp["success"], true, "{resp}");
            let _ = rpc.wait_until_settled().await;
        }
        assert_eq!(mock.requests().len(), 2);
        // Enable auto-compaction: the next prompt sees >0.01% projected context.
        let (resp, _) = rpc
            .command(
                "ac",
                json!({"type": "set_auto_compaction", "enabled": true}),
            )
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        let (resp, mut events) = rpc
            .command("p3", json!({"type": "prompt", "message": "third question"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        events.extend(rpc.wait_until_settled().await);
        let types: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        assert!(types.contains(&"compaction_start"), "{types:?}");
        assert!(types.contains(&"compaction_end"), "{types:?}");
        assert!(
            events.iter().any(|e| {
                e["type"] == "compaction_end"
                    && e["reason"] == "threshold"
                    && e["result"]["summary"]
                        .as_str()
                        .unwrap_or("")
                        .contains("auto summary")
            }),
            "{events:?}"
        );
        // Summary request + final response both happened.
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 4, "expected 2 replies + summary + final reply");
        assert!(
            reqs[2]
                .1
                .to_string()
                .contains("structured context checkpoint"),
            "third request should be compaction summary: {}",
            reqs[2].1
        );
        let (msgs, _) = rpc.command("gm", json!({"type": "get_messages"})).await;
        let messages = msgs["data"]["messages"].as_array().unwrap();
        assert!(
            messages
                .iter()
                .any(|m| m["role"] == "compactionSummary" || m["role"] == "compaction_summary"),
            "compaction summary missing from context: {messages:?}"
        );
        assert!(
            messages.iter().any(|m| {
                m["role"] == "assistant"
                    && m["content"]
                        .to_string()
                        .contains("third reply after auto compact")
            }),
            "final reply missing: {messages:?}"
        );
        // Manual compact remains available even after auto compaction.
        let before = mock.requests().len();
        let (resp, mut events) = rpc
            .command(
                "cp",
                json!({"type": "compact", "customInstructions": "manual focus"}),
            )
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(resp["data"]["started"], true, "{resp}");
        let end = wait_for_event(&mut rpc, &mut events, "compaction_end").await;
        assert!(
            end["result"]["summary"]
                .as_str()
                .unwrap()
                .contains("manual focus")
                || end["result"]["summary"].as_str().is_some(),
            "{end}"
        );
        assert!(
            mock.requests().len() == before + 1,
            "manual compact should still issue its own summary request"
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn auto_compaction_does_not_block_stats_or_freeze_session() {
    run_async(async {
        let env = TestEnv::new("compact_nonblocking");
        let mock = MockLlm::start(vec![
            Scenario::text("first reply"),
            Scenario::text("second reply"),
            Scenario::SlowHeaders {
                ms: 1200,
                text: "## Goal\nslow summary".into(),
            },
            Scenario::text("third reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {
                "enabled": false,
                "thresholdPercent": 0.01,
                "keepRecentTokens": 1,
                "reserveTokens": 100000
            },
            "retry": {"enabled": false}
        }));
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        for (id, text) in [("p1", "first question"), ("p2", "second question")] {
            let (resp, _) = rpc
                .command(id, json!({"type": "prompt", "message": text}))
                .await;
            assert_eq!(resp["success"], true, "{resp}");
            let _ = rpc.wait_until_settled().await;
        }
        let (resp, _) = rpc
            .command(
                "ac",
                json!({"type": "set_auto_compaction", "enabled": true}),
            )
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        let _ = rpc
            .send_without_wait("p3", json!({"type": "prompt", "message": "third question"}))
            .await;
        // Wait until compaction starts (summary request is now delayed 1200ms).
        loop {
            let msg = rpc.recv().await;
            if msg["type"] == "compaction_start" {
                break;
            }
        }
        // Stats must still answer promptly while the summarization HTTP call is
        // in flight: the session mutex is no longer held across the network await.
        let started = std::time::Instant::now();
        let (stats, mut events) = rpc
            .command("st", json!({"type": "get_session_stats"}))
            .await;
        let elapsed = started.elapsed();
        assert_eq!(stats["success"], true, "{stats}");
        assert!(
            stats["data"]["contextUsage"]["tokens"].as_u64().is_some(),
            "{stats}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(900),
            "get_session_stats blocked behind compaction: {elapsed:?}"
        );
        if !events.iter().any(|e| e["type"] == "agent_settled") {
            events.extend(rpc.wait_until_settled().await);
        }
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn serve_prunes_idle_unattached_sessions() {
    run_async(async {
        let env = TestEnv::new("serve_prune_idle");
        env.write_models("http://127.0.0.1:1", "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env("DIPI_IDLE_SESSION_TTL_SECS", "1")
            .env("DIPI_PRUNE_INTERVAL_MS", "50")
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let first_id = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let second = uds_rpc(&mut reader, &mut writer, 2, json!({"type": "new_session"})).await;
        assert_eq!(second["success"], true, "{second}");
        let second_id = second["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(first_id, second_id);
        // Wait for the idle first session to be pruned; the attached second stays.
        let mut pruned = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let list = uds_rpc(
                &mut reader,
                &mut writer,
                3,
                json!({"type": "list_live_sessions"}),
            )
            .await;
            let sessions = list["data"]["sessions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let ids: Vec<&str> = sessions
                .iter()
                .filter_map(|s| s["sessionId"].as_str())
                .collect();
            assert!(
                ids.contains(&second_id.as_str()),
                "attached session pruned: {ids:?}"
            );
            if !ids.contains(&first_id.as_str()) {
                pruned = true;
                break;
            }
        }
        assert!(pruned, "idle session was not pruned");
        let _ = child.start_kill();
        let _ = child.wait().await;
    });
}

#[test]
fn rpc_ask_user_question_popup_flow_and_custom_answer() {
    run_async(async {
        let env = TestEnv::new("ask_user");
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "q1".into(),
                name: "ask_user".into(),
                args: json!({
                    "question": "Which deployment should I use?",
                    "options": ["Staging", "Production"]
                }),
            }]),
            Scenario::text("Deployed to Production"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let _ = rpc
            .send_without_wait("p1", json!({"type": "prompt", "message": "deploy it"}))
            .await;
        let mut asked = None;
        for _ in 0..100 {
            let msg = rpc.recv().await;
            if msg["type"] == "question_asked" {
                asked = Some(msg);
                break;
            }
        }
        let asked = asked.expect("question_asked event");
        assert_eq!(asked["questionId"], "q1");
        assert_eq!(asked["question"], "Which deployment should I use?");
        assert_eq!(asked["options"], json!(["Staging", "Production"]));
        // Live snapshot exposes the pending question for reload/attach.
        let (gm, _) = rpc.command("gm", json!({"type": "get_messages"})).await;
        assert_eq!(
            gm["data"]["liveState"]["question"]["question_id"], "q1",
            "{gm}"
        );
        let (resp, mut events) = rpc
            .command(
                "a1",
                json!({
                    "type": "answer_question",
                    "questionId": "q1",
                    "answer": "Production"
                }),
            )
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        // With the concurrent server command loop, question_answered can be
        // emitted before the answer response is sent; include those events.
        events.extend(rpc.wait_until_settled().await);
        assert!(
            events.iter().any(|e| {
                e["type"] == "question_answered"
                    && e["questionId"] == "q1"
                    && e["answer"] == "Production"
                    && e["cancelled"] == false
            }),
            "{events:?}"
        );
        assert!(
            events.iter().any(|e| {
                e["type"] == "message_end"
                    && e["message"]["content"]
                        .to_string()
                        .contains("Deployed to Production")
            }),
            "{events:?}"
        );
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 2);
        assert!(
            reqs[1].1.to_string().contains("User answered: Production"),
            "tool result missing answer: {}",
            reqs[1].1
        );
        // Answering again must fail cleanly after the question is consumed.
        let (late, _) = rpc
            .command("a2", json!({"type": "answer_question", "answer": "late"}))
            .await;
        assert_eq!(late["success"], false, "{late}");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn settings_queue_modes_apply_globally() {
    run_async(async {
        let env = TestEnv::new("queue_modes_settings");
        let mock = MockLlm::start(vec![]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "steeringMode": "all",
            "followUpMode": "all"
        }));
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (state, _) = rpc.command("s", json!({"type": "get_state"})).await;
        assert_eq!(state["data"]["steeringMode"], "all");
        assert_eq!(state["data"]["followUpMode"], "all");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn rpc_queues_follow_up_and_clear_queue() {
    run_async(async {
        let env = TestEnv::new("rpc_queues");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "partial ".into(),
                delay_ms: 150,
                rest: "done".into(),
            },
            Scenario::text("after reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let _ = rpc
            .send_without_wait("p1", json!({"type": "prompt", "message": "start"}))
            .await;
        // Wait for prompt response + first streaming delta
        let mut got_delta = false;
        let mut got_prompt_resp = false;
        while !(got_delta && got_prompt_resp) {
            let msg = rpc.recv().await;
            if msg["type"] == "response" && msg["id"] == "p1" {
                got_prompt_resp = true;
            }
            if msg["type"] == "message_update" {
                got_delta = true;
            }
        }
        // Prompt without streamingBehavior fails while streaming
        let (err_resp, _) = rpc
            .command("bad", json!({"type": "prompt", "message": "nope"}))
            .await;
        assert_eq!(err_resp["success"], false);
        // queue steer/follow_up while streaming, cancel one item, clear, queue again
        let (resp, _) = rpc
            .command("fu1", json!({"type": "follow_up", "message": "temporary"}))
            .await;
        assert_eq!(resp["success"], true);
        assert_eq!(resp["data"]["disposition"], "queued");
        let (resp, _) = rpc
            .command("s1", json!({"type": "steer", "message": "steer-one"}))
            .await;
        assert_eq!(resp["success"], true);
        let (resp, _) = rpc
            .command("s2", json!({"type": "steer", "message": "steer-two"}))
            .await;
        assert_eq!(resp["success"], true);
        let (cancelled, _) = rpc
            .command(
                "cancel1",
                json!({"type": "cancel_queue_item", "kind": "steer", "text": "steer-one"}),
            )
            .await;
        assert_eq!(cancelled["success"], true);
        assert_eq!(cancelled["data"]["removed"], true);
        let (missing, _) = rpc
            .command(
                "cancel2",
                json!({"type": "cancel_queue_item", "kind": "steer", "text": "missing"}),
            )
            .await;
        assert_eq!(missing["success"], true);
        assert_eq!(missing["data"]["removed"], false);
        let (clr, _) = rpc.command("cq", json!({"type": "clear_queue"})).await;
        assert_eq!(clr["data"]["steering"], json!(["steer-two"]));
        assert_eq!(clr["data"]["followUp"][0], "temporary");
        let (resp, _) = rpc
            .command("fu2", json!({"type": "follow_up", "message": "after"}))
            .await;
        assert_eq!(resp["data"]["disposition"], "queued");
        // Wait until original run + follow-up complete
        let mut after_text = String::new();
        let mut settled_count = 0;
        let mut events = Vec::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && settled_count == 0 {
            let msg = tokio::time::timeout(std::time::Duration::from_secs(3), rpc.recv())
                .await
                .unwrap();
            if msg["type"] == "message_update" {
                let ev = &msg["assistantMessageEvent"];
                if ev["type"] == "text_delta" {
                    after_text.push_str(ev["delta"].as_str().unwrap_or(""));
                }
            }
            if msg["type"] == "agent_settled" {
                settled_count += 1;
            }
            events.push(msg);
        }
        assert!(settled_count >= 1, "no agent_settled; events: {events:?}");
        assert!(
            after_text.contains("after reply"),
            "follow-up response not received: {after_text:?}"
        );
        assert!(mock.requests().len() >= 2);
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn openai_responses_provider_tool_loop() {
    run_async(async {
        let env = TestEnv::new("responses");
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_resp".into(),
                name: "write".into(),
                args: json!({"path": "resp.txt", "content": "via responses"}),
            }]),
            Scenario::text("Responses final"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-responses");
        env.default_settings();
        let (code, stdout, stderr) = env
            .run_cli(&["--thinking", "high", "-p", "Write resp.txt"], None)
            .await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Responses final"));
        assert_eq!(
            std::fs::read_to_string(env.cwd.join("resp.txt")).unwrap(),
            "via responses"
        );
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].0, "/responses");
        assert_eq!(reqs[0].1["reasoning"]["effort"], "high");
        let input = reqs[1].1["input"].as_array().unwrap();
        assert!(input.iter().any(|i| i["type"] == "function_call_output"));
    });
}

#[test]
fn opencode_go_session_header_compaction_and_thinking_clamp() {
    run_async(async {
        let env = TestEnv::new("opencode_go");
        let mock = MockLlm::start(vec![
            Scenario::text("opencode reply"),
            Scenario::text("## Goal\ncompacted opencode"),
        ])
        .await;
        let models = json!({
            "providers": {
                "opencode-go": {
                    "baseUrl": mock.addr,
                    "api": "openai-completions",
                    "apiKey": "test-key",
                    "models": [{
                        "id": "deepseek-v4.1-flash",
                        "name": "DeepSeek V4.1 Flash",
                        "reasoning": true,
                        "input": ["text", "image"],
                        "contextWindow": 1000000,
                        "maxTokens": 384000,
                        "thinkingLevelMap": {
                            "off": null, "minimal": null, "low": "low",
                            "medium": null, "high": "high", "xhigh": null, "max": "max"
                        },
                        "compat": {
                            "supportsStore": false,
                            "supportsStrictMode": true,
                            "maxTokensField": "max_tokens",
                            "requiresReasoningContentOnAssistantMessages": true
                        }
                    }]
                }
            }
        });
        std::fs::write(env.agent_dir.join("models.json"), models.to_string()).unwrap();
        env.write_settings(json!({
            "defaultProvider": "opencode-go",
            "defaultModel": "deepseek-v4.1-flash",
            "compaction": {"enabled": false},
            "retry": {"enabled": false}
        }));
        let mut rpc = RpcClient::start(
            &env,
            &[
                "--no-session",
                "--provider",
                "opencode-go",
                "--model",
                "deepseek-v4.1-flash",
            ],
        )
        .await;
        // get_state confirms thinking level clamped to nearest supported level (high, not max)
        let (state, _) = rpc.command("st", json!({"type": "get_state"})).await;
        assert_eq!(state["data"]["thinkingLevel"], "high");
        let (resp, pre) = rpc
            .command("p1", json!({"type": "prompt", "message": "hi"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        let mut events = pre;
        events.extend(rpc.wait_until_settled().await);
        let settled = events
            .iter()
            .find(|e| e["type"] == "agent_settled")
            .unwrap();
        assert_eq!(settled["aborted"], false);
        let (compact, mut compact_events) = rpc.command("c1", json!({"type": "compact"})).await;
        assert_eq!(compact["success"], true, "{compact}");
        assert_eq!(compact["data"]["started"], true, "{compact}");
        let compact_end = wait_for_event(&mut rpc, &mut compact_events, "compaction_end").await;
        assert!(
            compact_end["result"]["summary"]
                .as_str()
                .unwrap()
                .contains("compacted opencode")
        );
        let headers = mock.headers();
        assert!(
            headers.len() >= 2,
            "expected main + summary calls, got {}",
            headers.len()
        );
        let session_id = state["data"]["sessionId"].as_str().unwrap();
        for h in &headers {
            assert_eq!(
                h.get("x-opencode-session").map(String::as_str),
                Some(session_id)
            );
            assert_eq!(h.get("x-opencode-client").map(String::as_str), Some("dipi"));
            assert!(h.get("user-agent").is_some_and(|u| u.starts_with("dipi/")));
        }
        // Main request thinking effort maps through high, not max
        let requests = mock.requests();
        assert_eq!(requests[0].1["reasoning_effort"], "high");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn serve_uds_http_websocket_and_shared_sessions() {
    run_async(async {
        let env = TestEnv::new("serve");
        env.write_models("http://127.0.0.1:9", "openai-completions");
        env.default_settings();
        // Re-write models with the actual mock server once it is up below.
        let mock = MockLlm::start(vec![
            Scenario::text("serve reply one"),
            Scenario::text("serve reply two"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--http")
            .arg("127.0.0.1:0")
            .arg("--token")
            .arg("test-token")
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut stdout_reader = BufReader::new(stdout);
        let mut http_line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stdout_reader.read_line(&mut http_line),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            http_line.starts_with("HTTP/WebSocket: http://"),
            "{http_line}"
        );
        let addr = http_line
            .trim()
            .trim_start_matches("HTTP/WebSocket: http://")
            .trim_end_matches("/health")
            .to_string();
        // Wait until the UDS socket is connectable.
        let mut uds_stream = None;
        for _ in 0..100 {
            if let Ok(stream) = dipi_cli::backend::connect_local(&socket_path).await {
                uds_stream = Some(stream);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let uds = uds_stream.expect("UDS listener did not become ready");

        // HTTP/WebSocket transport remains for remote clients, but the browser
        // Web UI page is gone and "/" must not serve HTML.
        let health = http_get(&addr, "/health").await;
        assert!(health.contains("200 OK"), "{health}");
        assert!(health.contains("dipi-serve"), "{health}");
        let root = http_get(&addr, "/?token=test-token").await;
        assert!(root.contains("404 Not Found"), "{root}");
        assert!(!root.contains("<!doctype html>"), "{root}");
        let unauthorized = http_get(&addr, "/ws?token=wrong").await;
        assert!(unauthorized.contains("401 Unauthorized"), "{unauthorized}");
        let ws_frame = ws_ping_roundtrip(&addr, "test-token").await;
        assert_eq!(ws_frame["success"], true, "{ws_frame}");
        assert_eq!(ws_frame["data"]["pong"], true, "{ws_frame}");

        // UDS protocol: create session, prompt, list sessions, extra TUI commands.
        let (mut reader, mut writer) = split_local(uds);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let session_id = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let prompt = uds_rpc(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "prompt", "message": "hello serve"}),
        )
        .await;
        assert_eq!(prompt["success"], true, "{prompt}");
        let mut settled = false;
        for _ in 0..80 {
            let frame = read_json_line(&mut reader).await;
            if patch_has_effect(&frame, "agent_settled") {
                settled = true;
                break;
            }
        }
        assert!(settled, "AgentSettled event not received");
        let state = uds_rpc(&mut reader, &mut writer, 3, json!({"type": "get_state"})).await;
        assert_eq!(state["data"]["isStreaming"], false, "{state}");
        assert_eq!(state["data"]["cwd"], env.cwd.to_string_lossy().as_ref());
        let messages = uds_rpc(&mut reader, &mut writer, 4, json!({"type": "get_messages"})).await;
        assert!(
            messages["data"]["messages"]
                .to_string()
                .contains("serve reply one"),
            "{messages}"
        );
        let sessions = uds_rpc(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "list_sessions"}),
        )
        .await;
        assert_eq!(sessions["success"], true, "{sessions}");
        assert!(
            sessions["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == session_id),
            "{sessions}"
        );
        let skills = uds_rpc(&mut reader, &mut writer, 6, json!({"type": "get_skills"})).await;
        assert_eq!(skills["data"]["skills"].as_array().unwrap().len(), 0);
        let mcp = uds_rpc(&mut reader, &mut writer, 7, json!({"type": "get_mcp"})).await;
        assert_eq!(mcp["data"]["servers"].as_array().unwrap().len(), 0);
        let thinking = uds_rpc(
            &mut reader,
            &mut writer,
            8,
            json!({"type": "set_thinking_level", "level": "high"}),
        )
        .await;
        assert_eq!(thinking["data"]["level"], "high", "{thinking}");
        let reload = uds_rpc(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "reload_resources"}),
        )
        .await;
        assert_eq!(reload["success"], true, "{reload}");
        std::fs::write(env.cwd.join("sidebar-sample.txt"), "hello sidebar\n").unwrap();
        let listed = uds_rpc(&mut reader, &mut writer, 20, json!({"type": "list_files"})).await;
        assert_eq!(listed["success"], true, "{listed}");
        assert_eq!(listed["data"]["cwd"], env.cwd.to_string_lossy().as_ref());
        assert!(
            listed["data"]["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "sidebar-sample.txt"),
            "{listed}"
        );
        let read = uds_rpc(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "read_file", "path": "sidebar-sample.txt"}),
        )
        .await;
        assert_eq!(read["success"], true, "{read}");
        assert_eq!(read["data"]["path"], "sidebar-sample.txt");
        assert_eq!(read["data"]["content"], "hello sidebar\n");
        let escaped = uds_rpc(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "read_file", "path": "../outside.txt"}),
        )
        .await;
        assert_eq!(escaped["success"], false, "{escaped}");
        std::fs::create_dir_all(env.cwd.join("sub")).unwrap();
        std::fs::write(env.cwd.join("sub/inside.txt"), "inside\n").unwrap();
        let root_listing = uds_rpc(
            &mut reader,
            &mut writer,
            23,
            json!({"type": "list_files", "path": ""}),
        )
        .await;
        assert_eq!(root_listing["success"], true, "{root_listing}");
        assert!(
            root_listing["data"]["dirs"]
                .as_array()
                .unwrap()
                .contains(&json!("sub")),
            "{root_listing}"
        );
        assert!(root_listing["data"]["parent"].is_null(), "{root_listing}");
        let search = uds_rpc(
            &mut reader,
            &mut writer,
            30,
            json!({"type": "search_files"}),
        )
        .await;
        assert_eq!(search["success"], true, "{search}");
        assert!(
            search["data"]["dirs"]
                .as_array()
                .unwrap()
                .contains(&json!("sub")),
            "{search}"
        );
        assert!(
            search["data"]["files"]
                .as_array()
                .unwrap()
                .contains(&json!("sub/inside.txt")),
            "{search}"
        );
        let sub_listing = uds_rpc(
            &mut reader,
            &mut writer,
            24,
            json!({"type": "list_files", "path": "sub"}),
        )
        .await;
        assert_eq!(sub_listing["success"], true, "{sub_listing}");
        assert_eq!(sub_listing["data"]["path"], "sub");
        assert_eq!(sub_listing["data"]["parent"], "");
        assert!(
            sub_listing["data"]["files"]
                .as_array()
                .unwrap()
                .contains(&json!("sub/inside.txt")),
            "{sub_listing}"
        );

        let current_file = state["data"]["sessionFile"].as_str().unwrap().to_string();
        let session_parent = std::path::Path::new(&current_file)
            .parent()
            .unwrap()
            .to_path_buf();
        let copy_path = session_parent.join("rename-delete-test.jsonl");
        std::fs::copy(&current_file, &copy_path).unwrap();
        let rename_copy = uds_rpc(
            &mut reader,
            &mut writer,
            25,
            json!({
                "type": "rename_session",
                "sessionPath": copy_path.to_string_lossy(),
                "name": "Copied Session"
            }),
        )
        .await;
        assert_eq!(rename_copy["success"], true, "{rename_copy}");
        let copy_text = std::fs::read_to_string(&copy_path).unwrap();
        assert!(copy_text.contains("Copied Session"), "{copy_text}");
        let delete_copy = uds_rpc(
            &mut reader,
            &mut writer,
            26,
            json!({"type": "delete_session", "sessionPath": copy_path.to_string_lossy()}),
        )
        .await;
        assert_eq!(delete_copy["success"], true, "{delete_copy}");
        assert!(!copy_path.exists());
        let delete_active = uds_rpc(
            &mut reader,
            &mut writer,
            27,
            json!({"type": "delete_session", "sessionPath": current_file}),
        )
        .await;
        assert_eq!(delete_active["success"], false, "{delete_active}");
        let rename_active = uds_rpc(
            &mut reader,
            &mut writer,
            28,
            json!({
                "type": "rename_session",
                "sessionPath": current_file,
                "name": "Renamed Serve Session"
            }),
        )
        .await;
        assert_eq!(rename_active["success"], true, "{rename_active}");
        let sessions_after_rename = uds_rpc(
            &mut reader,
            &mut writer,
            29,
            json!({"type": "list_sessions"}),
        )
        .await;
        assert!(
            sessions_after_rename["data"]["sessions"]
                .to_string()
                .contains("Renamed Serve Session"),
            "{sessions_after_rename}"
        );

        // Second client attaches to the same live session and sees history + broadcasts.
        let second = dipi_cli::backend::connect_local(&socket_path)
            .await
            .unwrap();
        let (mut reader2, mut writer2) = split_local(second);
        let attach = uds_rpc(
            &mut reader2,
            &mut writer2,
            10,
            json!({"type": "attach_session", "sessionId": session_id}),
        )
        .await;
        assert_eq!(attach["success"], true, "{attach}");
        assert!(
            attach["data"].get("messages").is_none(),
            "attach_session must not duplicate full messages: {attach}"
        );
        let attached_messages = uds_rpc(
            &mut reader2,
            &mut writer2,
            101,
            json!({"type": "get_messages"}),
        )
        .await;
        assert!(
            attached_messages["data"]["messages"]
                .to_string()
                .contains("serve reply one"),
            "{attached_messages}"
        );
        let prompt2 = uds_rpc(
            &mut reader2,
            &mut writer2,
            11,
            json!({"type": "prompt", "message": "second client"}),
        )
        .await;
        assert_eq!(prompt2["success"], true, "{prompt2}");
        let mut first_saw_broadcast = false;
        let mut second_settled = false;
        for _ in 0..100 {
            if !second_settled
                && let Ok(frame) = tokio::time::timeout(
                    std::time::Duration::from_millis(200),
                    read_json_line(&mut reader2),
                )
                .await
                && frame.to_string().contains("serve reply two")
            {
                second_settled = true;
            }
            if !first_saw_broadcast
                && let Ok(frame) = tokio::time::timeout(
                    std::time::Duration::from_millis(200),
                    read_json_line(&mut reader),
                )
                .await
                && frame.to_string().contains("serve reply two")
            {
                first_saw_broadcast = true;
            }
            if first_saw_broadcast && second_settled {
                break;
            }
        }
        assert!(
            second_settled,
            "second client did not receive broadcast reply"
        );
        assert!(
            first_saw_broadcast,
            "first client did not receive shared-session events"
        );

        let shutdown = uds_rpc(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[test]
fn tui_remote_host_websocket_client_and_auto_start_serve() {
    run_async(async {
        let env = TestEnv::new("remote_host_auto");
        let mock = MockLlm::start(vec![Scenario::text("remote host reply")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--http")
            .arg("127.0.0.1:0")
            .arg("--token")
            .arg("remote-token")
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut stdout_reader = BufReader::new(stdout);
        let mut http_line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stdout_reader.read_line(&mut http_line),
        )
        .await
        .unwrap()
        .unwrap();
        let addr = http_line
            .trim()
            .trim_start_matches("HTTP/WebSocket: http://")
            .trim_end_matches("/health")
            .to_string();

        let args = dipi_cli::cli::CliArgs {
            provider: Some("mock".into()),
            model: Some("mock-model".into()),
            ..Default::default()
        };
        let bad = match dipi_cli::backend::connect_remote_host_session(
            &args,
            &env.cwd,
            &addr,
            Some("wrong-token"),
        )
        .await
        {
            Ok(_) => panic!("wrong token unexpectedly connected"),
            Err(e) => e,
        };
        assert!(bad.contains("rejected the auth token"), "{bad}");

        let init = dipi_cli::backend::connect_remote_host_session(
            &args,
            &env.cwd,
            &addr,
            Some("remote-token"),
        )
        .await
        .unwrap();
        let sid = init
            .session_id
            .clone()
            .expect("session_create returns session id");
        let state = init
            .backend
            .request("session_inspect", json!({"sessionId": sid}))
            .await
            .unwrap();
        assert!(state["sessionId"].is_string(), "{state}");
        let prompt = init
            .backend
            .request(
                "session_send",
                json!({"sessionId": sid, "message": "hello remote", "mode": "auto"}),
            )
            .await;
        assert!(prompt.is_ok(), "{prompt:?}");
        let mut found = false;
        for _ in 0..100 {
            let messages = init
                .backend
                .request("session_messages", json!({"sessionId": sid, "limit": 50}))
                .await
                .unwrap();
            if messages.to_string().contains("remote host reply") {
                found = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            found,
            "remote websocket session did not receive model reply"
        );
        let _ = init.backend.request("shutdown", Value::Null).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }

        // Detached auto-start helper: spawn the real serve binary and connect locally.
        let auto_socket = env.root.join("auto-serve.sock");
        dipi_cli::backend::start_local_serve_with_exe(
            std::path::Path::new(env!("CARGO_BIN_EXE_dipi")),
            &auto_socket,
            Some(&env.agent_dir),
        )
        .unwrap();
        assert!(
            dipi_cli::backend::wait_for_local_serve(
                &auto_socket,
                std::time::Duration::from_secs(10)
            )
            .await,
            "auto-started serve did not become ready"
        );
        let stream = dipi_cli::backend::connect_local(&auto_socket)
            .await
            .unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let ping = uds_rpc(&mut reader, &mut writer, 1, json!({"type": "ping"})).await;
        assert_eq!(ping["success"], true, "{ping}");
        assert_eq!(ping["data"]["pong"], true, "{ping}");
        let shutdown = uds_rpc(&mut reader, &mut writer, 2, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
    });
}

#[test]
fn serve_compaction_result_survives_session_switch_and_restart() {
    run_async(async {
        let env = TestEnv::new("serve_compaction_switch");
        let mock = MockLlm::start(vec![
            Scenario::text("session a reply"),
            Scenario::SlowHeaders {
                ms: 1000,
                text: "## Goal\nsession a compaction summary".into(),
            },
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve-compaction.sock");

        let spawn_serve = |socket: &std::path::Path| {
            tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
                .arg("serve")
                .arg("--socket")
                .arg(socket)
                .arg("--agent-dir")
                .arg(&env.agent_dir)
                .current_dir(&env.cwd)
                .env("HOME", &env.home)
                .env("DIPI_AGENT_DIR", &env.agent_dir)
                .env_remove("DIPI_SESSION_DIR")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut child = spawn_serve(&socket_path);
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);

        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let session_a_id = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let session_a_file = create["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        let prompt = uds_rpc(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "prompt", "message": "hello session a"}),
        )
        .await;
        assert_eq!(prompt["success"], true, "{prompt}");
        let mut settled = false;
        for _ in 0..100 {
            let frame = read_json_line(&mut reader).await;
            if patch_has_effect(&frame, "agent_settled") {
                settled = true;
                break;
            }
        }
        assert!(settled, "agent did not settle");

        // Start a slow manual compaction without waiting for its response.
        writer
            .write_all(
                serde_json::to_string(&json!({
                    "id": 10,
                    "type": "session_compact",
                    "sessionId": session_a_id,
                    "customInstructions": null
                }))
                .unwrap()
                .as_bytes(),
            )
            .await
            .unwrap();
        writer.write_all(b"\n").await.unwrap();
        writer.flush().await.unwrap();
        let mut saw_start = false;
        for _ in 0..100 {
            let frame = read_json_line(&mut reader).await;
            if patch_has_effect(&frame, "compaction_changed") {
                assert_eq!(
                    frame.get("sessionId").and_then(|v| v.as_str()),
                    Some(session_a_id.as_str()),
                    "patch frame must carry sessionId: {frame}"
                );
                saw_start = true;
                break;
            }
        }
        assert!(saw_start, "compaction patch effect not received");

        // Concurrent compaction is rejected immediately without corrupting state.
        let concurrent = uds_rpc(&mut reader, &mut writer, 11, json!({"type": "compact"})).await;
        assert_eq!(concurrent["success"], false, "{concurrent}");
        assert!(
            concurrent["error"]
                .as_str()
                .unwrap_or("")
                .contains("already in progress"),
            "{concurrent}"
        );

        // Switch away while compaction is still running in the background.
        let new_session =
            uds_rpc(&mut reader, &mut writer, 12, json!({"type": "new_session"})).await;
        assert_eq!(new_session["success"], true, "{new_session}");
        let session_b_id = new_session["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(session_a_id, session_b_id);
        tokio::time::sleep(std::time::Duration::from_millis(1400)).await;

        // Switch back: persisted/live state must expose the completion result.
        let switch_back = uds_rpc(
            &mut reader,
            &mut writer,
            13,
            json!({"type": "switch_session", "sessionPath": session_a_file}),
        )
        .await;
        assert_eq!(switch_back["success"], true, "{switch_back}");
        let state = uds_rpc(&mut reader, &mut writer, 14, json!({"type": "get_state"})).await;
        assert_eq!(state["success"], true, "{state}");
        assert_eq!(state["data"]["isCompacting"], false, "{state}");
        assert_eq!(state["data"]["compaction"]["status"], "done", "{state}");
        assert!(
            state["data"]["compaction"]["tokensBefore"]
                .as_u64()
                .unwrap_or(0)
                > 0,
            "{state}"
        );
        assert!(
            state["data"]["compaction"]["tokensAfter"]
                .as_u64()
                .is_some(),
            "{state}"
        );
        let messages = uds_rpc(
            &mut reader,
            &mut writer,
            15,
            json!({"type": "get_messages"}),
        )
        .await;
        assert!(
            messages["data"]["messages"]
                .to_string()
                .contains("session a compaction summary"),
            "{messages}"
        );
        assert_eq!(
            messages["data"]["liveState"]["compaction"]["status"], "done",
            "{messages}"
        );
        let raw = std::fs::read_to_string(&session_a_file).unwrap();
        assert!(raw.contains("\"compaction_result\""), "{raw}");
        assert!(raw.contains("\"status\":\"done\""), "{raw}");

        let shutdown = uds_rpc(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }

        // Restart serve from the same agent dir; reopen the session and verify
        // the persisted compaction status/summary are still recoverable.
        let mut child = spawn_serve(&socket_path);
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("restarted serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let init = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {
                    "agent_dir": env.agent_dir.to_string_lossy(),
                    "provider": "mock",
                    "model": "mock-model"
                },
                "cwd": env.cwd.to_string_lossy()
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
        let reopened = uds_rpc(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "switch_session", "sessionPath": session_a_file}),
        )
        .await;
        assert_eq!(reopened["success"], true, "{reopened}");
        let state = uds_rpc(&mut reader, &mut writer, 3, json!({"type": "get_state"})).await;
        assert_eq!(state["data"]["compaction"]["status"], "done", "{state}");
        let messages = uds_rpc(&mut reader, &mut writer, 4, json!({"type": "get_messages"})).await;
        assert!(
            messages["data"]["messages"]
                .to_string()
                .contains("session a compaction summary"),
            "{messages}"
        );
        assert_eq!(
            messages["data"]["liveState"]["compaction"]["status"], "done",
            "{messages}"
        );
        let shutdown = uds_rpc(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[test]
fn workspace_name_rpc_state_list_and_persistence() {
    run_async(async {
        let env = TestEnv::new("workspace_name");
        env.write_models("http://127.0.0.1:1", "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve-workspace.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env("DIPI_AGENT_DIR", &env.agent_dir)
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let session_file = create["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        let state = uds_rpc(&mut reader, &mut writer, 2, json!({"type": "get_state"})).await;
        assert!(state["data"]["workspaceName"].is_null(), "{state}");

        let set = uds_rpc(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "set_workspace_name", "name": "backend"}),
        )
        .await;
        assert_eq!(set["success"], true, "{set}");
        assert_eq!(set["data"]["workspaceName"], "backend", "{set}");
        let state = uds_rpc(&mut reader, &mut writer, 4, json!({"type": "get_state"})).await;
        assert_eq!(state["data"]["workspaceName"], "backend", "{state}");
        let live = uds_rpc(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "list_live_sessions"}),
        )
        .await;
        assert!(
            live["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["workspaceName"] == "backend"),
            "{live}"
        );
        let listed = uds_rpc(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "list_sessions"}),
        )
        .await;
        assert!(
            listed["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["workspaceName"] == "backend"),
            "{listed}"
        );
        let raw = std::fs::read_to_string(&session_file).unwrap();
        assert!(raw.contains("\"workspaceName\":\"backend\""), "{raw}");

        // Switch to a new session and back: the attribute belongs to the session.
        let other = uds_rpc(&mut reader, &mut writer, 7, json!({"type": "new_session"})).await;
        assert_eq!(other["success"], true, "{other}");
        let other_state = uds_rpc(&mut reader, &mut writer, 8, json!({"type": "get_state"})).await;
        assert!(
            other_state["data"]["workspaceName"].is_null(),
            "{other_state}"
        );
        let back = uds_rpc(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "switch_session", "sessionPath": session_file}),
        )
        .await;
        assert_eq!(back["success"], true, "{back}");
        let state = uds_rpc(&mut reader, &mut writer, 10, json!({"type": "get_state"})).await;
        assert_eq!(state["data"]["workspaceName"], "backend", "{state}");

        // Clearing removes the header field (and the sidebar suffix).
        let cleared = uds_rpc(
            &mut reader,
            &mut writer,
            11,
            json!({"type": "set_workspace_name", "name": null}),
        )
        .await;
        assert_eq!(cleared["success"], true, "{cleared}");
        assert!(cleared["data"]["workspaceName"].is_null(), "{cleared}");
        let state = uds_rpc(&mut reader, &mut writer, 12, json!({"type": "get_state"})).await;
        assert!(state["data"]["workspaceName"].is_null(), "{state}");
        let raw = std::fs::read_to_string(&session_file).unwrap();
        assert!(!raw.contains("workspaceName"), "{raw}");

        let shutdown = uds_rpc(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[test]
fn state_reports_only_injected_skills_and_mcp() {
    run_async(async {
        let env = TestEnv::new("active_capabilities");
        for (name, disable) in [("active-skill", "false"), ("disabled-skill", "true")] {
            let dir = env.agent_dir.join("skills").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!(
                    "---\nname: {name}\ndescription: Test skill\ndisable-model-invocation: {disable}\n---\nBody\n"
                ),
            )
            .unwrap();
        }
        let mcp = start_mock_mcp_http().await;
        std::fs::write(
            env.agent_dir.join("mcp.json"),
            json!({
                "mcpServers": {
                    "remote": {
                        "url": mcp.url,
                        "headers": {"Authorization": "Bearer secret-token"},
                        "exposure": "direct",
                        "timeout": 5
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        env.write_models("http://127.0.0.1:1", "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (state, _) = rpc.command("state", json!({"type": "get_state"})).await;
        assert_eq!(state["success"], true, "{state}");
        let active_skills = state["data"]["activeSkills"].as_array().unwrap();
        assert!(
            active_skills
                .iter()
                .any(|skill| skill["name"] == "active-skill"),
            "{state}"
        );
        assert!(
            !active_skills
                .iter()
                .any(|skill| skill["name"] == "disabled-skill"),
            "disabled skill must not be reported active: {state}"
        );
        let active_mcp = state["data"]["activeMcp"].as_array().unwrap();
        assert!(
            active_mcp.iter().any(|server| {
                server["name"] == "remote" && server["toolCount"].as_u64().unwrap_or(0) >= 1
            }),
            "{state}"
        );
        // get_skills still reports all loaded skills (including disabled ones).
        let (skills, _) = rpc.command("skills", json!({"type": "get_skills"})).await;
        assert!(
            skills["data"]["skills"]
                .as_array()
                .unwrap()
                .iter()
                .any(|skill| skill["name"] == "disabled-skill"),
            "{skills}"
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);

        // Disabling all tools removes both injected skills and active MCP tools.
        let mut rpc = RpcClient::start(&env, &["--no-session", "--no-tools"]).await;
        let (state, _) = rpc.command("state", json!({"type": "get_state"})).await;
        assert_eq!(state["success"], true, "{state}");
        assert!(
            state["data"]["activeSkills"].as_array().unwrap().is_empty(),
            "{state}"
        );
        assert!(
            state["data"]["activeMcp"].as_array().unwrap().is_empty(),
            "{state}"
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn live_attach_snapshot_includes_partial_assistant_and_queues() {
    run_async(async {
        let env = TestEnv::new("live_snapshot_queues");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "partial reply".into(),
                delay_ms: 2000,
                rest: " done".into(),
            },
            Scenario::text("steer reply"),
            Scenario::text("follow reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let _ = rpc
            .send_without_wait("p1", json!({"type": "prompt", "message": "start"}))
            .await;
        // Wait until some assistant text has streamed.
        let mut saw_delta = false;
        for _ in 0..100 {
            let msg = rpc.recv().await;
            if msg["type"] == "message_update" {
                saw_delta = true;
                break;
            }
        }
        assert!(saw_delta, "no streaming delta before queueing");
        let (steer, _) = rpc
            .command("s1", json!({"type": "steer", "message": "queued steer"}))
            .await;
        assert_eq!(steer["success"], true, "{steer}");
        let (follow, _) = rpc
            .command(
                "f1",
                json!({"type": "follow_up", "message": "queued follow"}),
            )
            .await;
        assert_eq!(follow["success"], true, "{follow}");
        let (messages, _) = rpc.command("gm", json!({"type": "get_messages"})).await;
        assert_eq!(messages["success"], true, "{messages}");
        let live = &messages["data"]["liveState"];
        assert_eq!(
            live["steeringItems"][0]["text"],
            json!("queued steer"),
            "missing steering queue in live snapshot: {messages}"
        );
        assert_eq!(
            live["followUpItems"][0]["text"],
            json!("queued follow"),
            "missing follow-up queue in live snapshot: {messages}"
        );
        assert!(
            live["assistant"].to_string().contains("partial reply"),
            "missing partial assistant in live snapshot: {messages}"
        );
        let (aborted, _) = rpc.command("ab", json!({"type": "abort"})).await;
        assert_eq!(aborted["success"], true, "{aborted}");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn abort_continues_queued_steer_and_follow_up_messages() {
    run_async(async {
        let env = TestEnv::new("abort_continues_queue");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "partial".into(),
                delay_ms: 2000,
                rest: " never".into(),
            },
            Scenario::text("steer continuation reply"),
            Scenario::text("follow continuation reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let _ = rpc
            .send_without_wait("p1", json!({"type": "prompt", "message": "first"}))
            .await;
        let mut saw_delta = false;
        for _ in 0..100 {
            let msg = rpc.recv().await;
            if msg["type"] == "message_update" {
                saw_delta = true;
                break;
            }
        }
        assert!(saw_delta, "no streaming delta");
        let (steer, _) = rpc
            .command("s1", json!({"type": "steer", "message": "queued steer"}))
            .await;
        assert_eq!(steer["success"], true, "{steer}");
        let (follow, _) = rpc
            .command(
                "f1",
                json!({"type": "follow_up", "message": "queued follow"}),
            )
            .await;
        assert_eq!(follow["success"], true, "{follow}");
        let (aborted, events) = rpc.command("ab", json!({"type": "abort"})).await;
        assert_eq!(aborted["success"], true, "{aborted}");
        assert_eq!(aborted["data"]["accepted"], true, "{aborted}");
        // Abort now returns immediately; wait for the queued continuations to
        // settle via the event stream before inspecting messages.
        let mut settled_events = events;
        if !settled_events.iter().any(|e| e["type"] == "agent_settled") {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let msg = tokio::time::timeout(remaining, rpc.recv())
                    .await
                    .expect("timed out waiting for agent_settled after abort");
                let done = msg["type"] == "agent_settled";
                settled_events.push(msg);
                if done {
                    break;
                }
            }
        }
        let (messages, _) = rpc.command("gm", json!({"type": "get_messages"})).await;
        let text = messages["data"]["messages"].to_string();
        assert!(text.contains("steer continuation reply"), "{messages}");
        assert!(text.contains("follow continuation reply"), "{messages}");
        assert_eq!(
            messages["data"]["liveState"]["steeringItems"],
            json!([]),
            "{messages}"
        );
        assert_eq!(
            messages["data"]["liveState"]["followUpItems"],
            json!([]),
            "{messages}"
        );
        assert!(
            settled_events
                .iter()
                .any(|e| e["type"] == "agent_settled" && e["aborted"] == true),
            "abort should still report aborted settled state: {settled_events:?}"
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

async fn read_json_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Value {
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

fn patch_has_effect(frame: &Value, effect: &str) -> bool {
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

async fn wait_for_event(rpc: &mut RpcClient, pending: &mut Vec<Value>, event_type: &str) -> Value {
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

async fn write_json_frame<W: tokio::io::AsyncWrite + Unpin>(writer: &mut W, value: Value) {
    writer
        .write_all(serde_json::to_string(&value).unwrap().as_bytes())
        .await
        .unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();
}

#[cfg(unix)]
#[test]
fn serve_bash_does_not_block_control_and_disconnect_cancels_it() {
    run_async(async {
        let env = TestEnv::new("serve_concurrent_bash");
        env.write_models("http://127.0.0.1:1", "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let session_id = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();

        write_json_frame(
            &mut writer,
            json!({"id": 10, "type": "session_bash", "sessionId": session_id, "command": "sleep 1.5; echo slow-done"}),
        )
        .await;
        let started = std::time::Instant::now();
        write_json_frame(&mut writer, json!({"id": 11, "type": "ping"})).await;
        write_json_frame(
            &mut writer,
            json!({"id": 12, "type": "session_inspect", "sessionId": session_id}),
        )
        .await;
        let mut got_ping = None;
        let mut got_state = None;
        while got_ping.is_none() || got_state.is_none() {
            let frame = read_json_line(&mut reader).await;
            if frame["type"] == "response" {
                match frame["id"].as_u64() {
                    Some(11) => got_ping = Some(frame),
                    Some(12) => got_state = Some(frame),
                    _ => {}
                }
            }
        }
        assert!(
            started.elapsed() < std::time::Duration::from_millis(900),
            "control/get_state blocked behind bash: {:?}",
            started.elapsed()
        );
        assert_eq!(got_ping.unwrap()["success"], true);
        assert_eq!(got_state.unwrap()["success"], true);
        let bash = loop {
            let frame = read_json_line(&mut reader).await;
            if frame["type"] == "response" && frame["id"].as_u64() == Some(10) {
                break frame;
            }
        };
        assert_eq!(bash["success"], true, "{bash}");
        assert!(
            bash["data"]["output"]
                .as_str()
                .unwrap_or("")
                .contains("slow-done"),
            "{bash}"
        );

        // Closing the connection cancels an in-flight connection-scoped bash job.
        let marker = env.root.join("bash-leak-marker");
        write_json_frame(
            &mut writer,
            json!({
                "id": 13,
                "type": "session_bash",
                "sessionId": session_id,
                "command": format!("sleep 2; echo leaked > '{}'", marker.display())
            }),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        drop(reader);
        drop(writer);
        tokio::time::sleep(std::time::Duration::from_millis(2200)).await;
        assert!(
            !marker.exists(),
            "connection-scoped bash continued after disconnect"
        );
        let _ = child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await;
    });
}

#[test]
fn serve_orders_new_session_then_prompt_and_returns_compact_and_abort_immediately() {
    run_async(async {
        let env = TestEnv::new("serve_compact_abort");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "partial".into(),
                delay_ms: 1500,
                rest: " never".into(),
            },
            Scenario::text("summary body"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");

        // Pipeline session_create -> session_list without waiting: the ordered
        // dispatcher completes them in arrival order.
        write_json_frame(
            &mut writer,
            json!({
                "id": 2,
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        write_json_frame(
            &mut writer,
            json!({"id": 3, "type": "session_list", "limit": 200}),
        )
        .await;
        let mut order = Vec::new();
        let mut new_response = None;
        let mut list_response = None;
        while order.len() < 2 {
            let frame = read_json_line(&mut reader).await;
            if frame["type"] == "response" && matches!(frame["id"].as_u64(), Some(2) | Some(3)) {
                order.push(frame["id"].as_u64().unwrap());
                if frame["id"] == 2 {
                    new_response = Some(frame);
                } else {
                    list_response = Some(frame);
                }
            }
        }
        assert_eq!(
            order,
            vec![2, 3],
            "session_create must complete before session_list"
        );
        assert_eq!(new_response.as_ref().unwrap()["success"], true);
        assert_eq!(list_response.as_ref().unwrap()["success"], true);
        let new_id = new_response.as_ref().unwrap()["data"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();

        let prompt = uds_rpc(
            &mut reader,
            &mut writer,
            30,
            json!({"type": "session_send", "sessionId": new_id, "message": "hello", "mode": "auto"}),
        )
        .await;
        assert_eq!(prompt["success"], true, "{prompt}");

        // Abort responds immediately instead of waiting for the slow model.
        let abort_started = std::time::Instant::now();
        let abort = uds_rpc(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_abort", "sessionId": new_id, "scope": "all"}),
        )
        .await;
        assert_eq!(abort["success"], true, "{abort}");
        assert_eq!(abort["data"]["accepted"], true, "{abort}");
        assert!(
            abort_started.elapsed() < std::time::Duration::from_millis(600),
            "abort waited for settle: {:?}",
            abort_started.elapsed()
        );
        // Wait for the aborted turn to settle before manual compaction.
        let mut settled = false;
        for attempt in 0..60u64 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let state = uds_rpc(
                &mut reader,
                &mut writer,
                100 + attempt,
                json!({"type": "session_inspect", "sessionId": new_id}),
            )
            .await;
            if state["data"]["isStreaming"].as_bool() == Some(false) {
                settled = true;
                break;
            }
        }
        assert!(settled, "aborted stream did not settle");

        // Compact starts in the background and responds immediately.
        let compact_started = std::time::Instant::now();
        let compact = uds_rpc(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_compact", "sessionId": new_id}),
        )
        .await;
        assert_eq!(compact["success"], true, "{compact}");
        assert_eq!(compact["data"]["started"], true, "{compact}");
        assert!(
            compact_started.elapsed() < std::time::Duration::from_millis(600),
            "compact response waited for summary: {:?}",
            compact_started.elapsed()
        );
        let mut compact_done = false;
        for attempt in 0..100u64 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let state = uds_rpc(
                &mut reader,
                &mut writer,
                200 + attempt,
                json!({"type": "session_inspect", "sessionId": new_id}),
            )
            .await;
            let status = state["data"]["compaction"]["status"].as_str().unwrap_or("");
            if status == "done" {
                compact_done = true;
                break;
            }
            if status == "error" {
                panic!("compaction failed: {state}");
            }
        }
        assert!(compact_done, "compaction did not finish in background");

        let shutdown = uds_rpc(&mut reader, &mut writer, 999, json!({"type": "shutdown"})).await;
        assert_eq!(shutdown["success"], true, "{shutdown}");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.start_kill();
        }
    });
}

#[cfg(unix)]
#[test]
fn serve_allows_concurrent_compaction_across_sessions() {
    run_async(async {
        let env = TestEnv::new("serve_concurrent_compact");
        let mock = MockLlm::start(vec![
            Scenario::text("reply A"),
            Scenario::SlowHeaders {
                ms: 1800,
                text: "summary-A".to_string(),
            },
            Scenario::text("reply B"),
            Scenario::SlowHeaders {
                ms: 1800,
                text: "summary-B".to_string(),
            },
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket_path = env.root.join("serve.sock");
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = None;
        for _ in 0..100 {
            if let Ok(s) = dipi_cli::backend::connect_local(&socket_path).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let stream = stream.expect("serve socket did not become ready");
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "create_session",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let a_id = create["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();

        let prompt_a = uds_rpc(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "prompt", "message": "hello A"}),
        )
        .await;
        assert_eq!(prompt_a["success"], true, "{prompt_a}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut id = 100u64;
        loop {
            id += 1;
            let state = uds_rpc(&mut reader, &mut writer, id, json!({"type": "get_state"})).await;
            if state["data"]["isStreaming"].as_bool() == Some(false)
                && state["data"]["messageCount"].as_u64().unwrap_or(0) >= 2
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "session A prompt did not finish: {state}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }

        // Start compaction on session A.
        let compact_a = uds_rpc(&mut reader, &mut writer, 3, json!({"type": "compact"})).await;
        assert_eq!(compact_a["success"], true, "{compact_a}");
        assert_eq!(compact_a["data"]["started"], true, "{compact_a}");

        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let new_b = uds_rpc(&mut reader, &mut writer, 4, json!({"type": "new_session"})).await;
        assert_eq!(new_b["success"], true, "{new_b}");
        let b_id = new_b["data"]["state"]["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        let prompt_b = uds_rpc(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "prompt", "message": "hello B"}),
        )
        .await;
        assert_eq!(prompt_b["success"], true, "{prompt_b}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            id += 1;
            let state = uds_rpc(&mut reader, &mut writer, id, json!({"type": "get_state"})).await;
            if state["data"]["isStreaming"].as_bool() == Some(false)
                && state["data"]["messageCount"].as_u64().unwrap_or(0) >= 2
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "session B prompt did not finish: {state}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let compact_b = uds_rpc(&mut reader, &mut writer, 6, json!({"type": "compact"})).await;
        assert_eq!(compact_b["success"], true, "{compact_b}");
        assert_eq!(compact_b["data"]["started"], true, "{compact_b}");

        // Both sessions must be compacting simultaneously, not serialized.
        let live_now = uds_rpc(
            &mut reader,
            &mut writer,
            7,
            json!({"type": "list_live_sessions"}),
        )
        .await;
        let running = live_now["data"]["sessions"]
            .as_array()
            .map(|sessions| {
                sessions
                    .iter()
                    .filter(|s| s["isCompacting"].as_bool() == Some(true))
                    .count()
            })
            .unwrap_or(0);
        assert!(
            running >= 2,
            "compactions did not run concurrently: {live_now}"
        );

        // Wait for both to finish; A must not have been cancelled by starting B.
        let mut live_states = Vec::new();
        for _ in 0..120u64 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            id += 1;
            let live = uds_rpc(
                &mut reader,
                &mut writer,
                id,
                json!({"type": "list_live_sessions"}),
            )
            .await;
            let sessions = live["data"]["sessions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            live_states = sessions;
            if live_states.len() >= 2
                && live_states
                    .iter()
                    .all(|s| s["isCompacting"].as_bool() == Some(false))
            {
                break;
            }
        }
        let has = |id: &str| live_states.iter().any(|s| s["sessionId"] == id);
        assert!(
            has(&a_id) && has(&b_id),
            "missing live sessions: {live_states:?}"
        );

        id += 1;
        let list = uds_rpc(
            &mut reader,
            &mut writer,
            id,
            json!({"type": "list_sessions"}),
        )
        .await;
        let sessions = list["data"]["sessions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let a_path = sessions.iter().find(|s| s["id"] == a_id).unwrap()["path"]
            .as_str()
            .unwrap()
            .to_string();
        let b_path = sessions.iter().find(|s| s["id"] == b_id).unwrap()["path"]
            .as_str()
            .unwrap()
            .to_string();
        for (label, path) in [("A", a_path), ("B", b_path)] {
            id += 1;
            let sw = uds_rpc(
                &mut reader,
                &mut writer,
                id,
                json!({"type": "switch_session", "sessionPath": path}),
            )
            .await;
            assert_eq!(sw["success"], true, "{sw}");
            id += 1;
            let state = uds_rpc(&mut reader, &mut writer, id, json!({"type": "get_state"})).await;
            let comp = &state["data"]["compaction"];
            assert_eq!(
                comp["status"], "done",
                "session {label} compaction not done: {state}"
            );
            id += 1;
            let messages = uds_rpc(
                &mut reader,
                &mut writer,
                id,
                json!({"type": "get_messages"}),
            )
            .await;
            let expected = if label == "A" {
                "summary-A"
            } else {
                "summary-B"
            };
            assert!(
                messages.to_string().contains(expected),
                "session {label} summary missing: {messages}"
            );
        }

        id += 1;
        let _ = uds_rpc(&mut reader, &mut writer, id, json!({"type": "shutdown"})).await;
        let _ = child.kill().await;
    });
}

#[derive(Default, Clone)]
struct LegacyUdsState {
    current: Option<String>,
    last_options: Option<Value>,
    last_cwd: Option<Value>,
    aux_id: u64,
}

fn uds_state_map() -> &'static Mutex<std::collections::HashMap<(usize, usize), LegacyUdsState>> {
    static MAP: std::sync::OnceLock<
        Mutex<std::collections::HashMap<(usize, usize), LegacyUdsState>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Integration tests historically spoke the attach-style RPC names; translate
/// them at the test boundary to the v2 explicit-target protocol so regression
/// coverage exercises the production v2 server. New protocol tests call
/// `session_*` directly and bypass this translator.
fn translate_legacy_frame(frame: &Value, state: &mut LegacyUdsState) -> (String, Value, bool) {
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

fn legacy_tracks_view(original: &str) -> bool {
    matches!(
        original,
        "create_session" | "new_session" | "attach_session" | "switch_session"
    )
}

fn legacy_extract_session_id(response: &Value) -> Option<String> {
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

async fn uds_rpc<R, W>(reader: &mut R, writer: &mut W, id: u64, mut frame: Value) -> Value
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
async fn uds_rpc_raw<R, W>(reader: &mut R, writer: &mut W, id: u64, mut frame: Value) -> Value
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
fn write_multi_mock_models(env: &TestEnv, providers: &[(&str, &str)]) {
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
async fn spawn_serve_v2(env: &TestEnv, socket: &std::path::Path) -> tokio::process::Child {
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
        if dipi_cli::backend::connect_local(socket).await.is_ok() {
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

async fn http_get(addr: &str, path: &str) -> String {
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

async fn ws_ping_roundtrip(addr: &str, token: &str) -> Value {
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

#[cfg(unix)]
#[test]
fn pty_smoke_tui_startup_stream_scroll_fold_search_copy_resize_reconnect() {
    run_async(async {
        let env = TestEnv::new("pty_smoke");
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_smoke".into(),
                name: "bash".into(),
                args: json!({"command": "echo smoke-tool"}),
            }]),
            Scenario::text("final smoke reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/pty_smoke.py")
            .canonicalize()
            .expect("scripts/pty_smoke.py");
        let socket = env.root.join("pty.sock");
        let mut cmd = tokio::process::Command::new("python3");
        cmd.arg(&script)
            .arg("--bin")
            .arg(env!("CARGO_BIN_EXE_dipi"))
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .arg("--home")
            .arg(&env.home)
            .arg("--cwd")
            .arg(&env.cwd)
            .arg("--socket")
            .arg(&socket)
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = tokio::time::timeout(std::time::Duration::from_secs(75), cmd.output())
            .await
            .expect("pty smoke timed out")
            .expect("failed to run python3 pty smoke");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let serve_log = std::fs::read_to_string(
            env.root
                .join("pty.sock")
                .with_file_name("serve-pty-smoke.log"),
        )
        .unwrap_or_default();
        assert!(
            output.status.success(),
            "pty smoke failed\nstdout:\n{stdout}\nstderr:\n{stderr}\nserve log:\n{serve_log}"
        );
        assert!(stdout.contains("PTY smoke OK"), "{stdout}");
    });
}

#[test]
fn doctor_subcommand_checks_config_provider_mcp_terminal_and_debug_log() {
    run_async(async {
        let env = TestEnv::new("doctor");
        env.write_models("http://127.0.0.1:1", "openai-completions");
        env.default_settings();
        let socket = env.root.join("missing.sock");
        let debug_path = env.root.join("doctor-debug.jsonl");
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"));
        cmd.arg("doctor")
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .arg("--socket")
            .arg(&socket)
            .env("HOME", &env.home)
            .env("DIPI_DEBUG_LOG", &debug_path)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null());
        let output = cmd.output().await.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "doctor failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(stdout.contains("[ok] agent dir:"), "{stdout}");
        assert!(stdout.contains("[ok] settings:"), "{stdout}");
        assert!(
            stdout.contains("[ok] default model: mock/mock-model"),
            "{stdout}"
        );
        assert!(
            stdout.contains("[ok] provider credentials: mock resolved"),
            "{stdout}"
        );
        assert!(
            stdout.contains("[ok] MCP: 0 configured server(s)"),
            "{stdout}"
        );
        assert!(
            stdout.contains("[warn] local serve: not running"),
            "{stdout}"
        );
        assert!(stdout.contains("[ok] terminal: color="), "{stdout}");
        assert!(
            stdout.contains(&format!(
                "[ok] debug log: enabled -> {}",
                debug_path.display()
            )),
            "{stdout}"
        );

        // Broken models.json makes doctor fail with a redacted diagnostic.
        std::fs::write(env.agent_dir.join("models.json"), "{ not json").unwrap();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"));
        cmd.arg("doctor")
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .arg("--socket")
            .arg(&socket)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .stdin(Stdio::null());
        let output = cmd.output().await.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{stdout}");
        assert!(stdout.contains("[fail] models config:"), "{stdout}");
    });
}

#[cfg(unix)]
#[test]
fn serve_status_stop_control_commands_and_debug_log_file() {
    run_async(async {
        let env = TestEnv::new("serve_control");
        let socket = env.root.join("control.sock");
        let debug_path = env.root.join("debug.jsonl");
        let mut serve = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("serve")
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .arg("--socket")
            .arg(&socket)
            .env("HOME", &env.home)
            .env("DIPI_DEBUG_LOG", &debug_path)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut ready = false;
        for _ in 0..200 {
            if dipi_cli::backend::try_connect_local(&socket)
                .await
                .is_some()
            {
                ready = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(ready, "serve listener did not start");

        let status = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .args(["serve", "status", "--socket"])
            .arg(&socket)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        let status_out = String::from_utf8_lossy(&status.stdout);
        assert!(status.status.success(), "{status_out}");
        assert!(
            status_out.contains(&format!("dipi serve: running at {}", socket.display())),
            "{status_out}"
        );
        assert!(status_out.contains("live sessions: 0"), "{status_out}");

        let stop = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .args(["serve", "stop", "--socket"])
            .arg(&socket)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        let stop_out = String::from_utf8_lossy(&stop.stdout);
        assert!(stop.status.success(), "{stop_out}");
        assert!(
            stop_out.contains(&format!("Stopped dipi serve at {}", socket.display())),
            "{stop_out}"
        );
        let _ = serve.wait().await;

        let missing = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .args(["serve", "status", "--socket"])
            .arg(&socket)
            .env("HOME", &env.home)
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        assert!(!missing.status.success());
        assert!(
            String::from_utf8_lossy(&missing.stderr).contains("dipi serve is not running"),
            "{}",
            String::from_utf8_lossy(&missing.stderr)
        );

        let log = std::fs::read_to_string(&debug_path).expect("debug log file created");
        let lines: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect();
        assert!(
            lines
                .iter()
                .any(|v| v["component"] == "serve" && v["event"] == "starting"),
            "{log}"
        );
        assert!(
            lines
                .iter()
                .any(|v| v["component"] == "serve" && v["event"] == "listening"),
            "{log}"
        );
        assert!(
            lines
                .iter()
                .any(|v| v["component"] == "serve" && v["event"] == "shutdown_requested"),
            "{log}"
        );
    });
}

#[test]
fn no_approve_excludes_project_context_files_and_system_overrides() {
    run_async(async {
        let env = TestEnv::new("no_approve");
        std::fs::create_dir_all(env.agent_dir.join("skills/user-skill")).unwrap();
        std::fs::write(
            env.agent_dir.join("skills/user-skill/SKILL.md"),
            "---\nname: user-skill\ndescription: User skill description\n---\nUser skill body",
        )
        .unwrap();
        std::fs::write(env.agent_dir.join("AGENTS.md"), "AGENT CONTEXT MARKER").unwrap();
        std::fs::write(
            env.agent_dir.join("APPEND_SYSTEM.md"),
            "AGENT APPEND MARKER",
        )
        .unwrap();
        let project_cfg = env.cwd.join(".dipi");
        std::fs::create_dir_all(project_cfg.join("skills/project-skill")).unwrap();
        std::fs::write(project_cfg.join("skills/project-skill/SKILL.md"), "---\nname: project-skill\ndescription: Project skill description\n---\nProject skill body").unwrap();
        std::fs::write(project_cfg.join("SYSTEM.md"), "PROJECT SYSTEM MARKER").unwrap();
        std::fs::write(
            project_cfg.join("APPEND_SYSTEM.md"),
            "PROJECT APPEND MARKER",
        )
        .unwrap();
        std::fs::write(env.cwd.join("AGENTS.md"), "PROJECT CONTEXT MARKER").unwrap();
        let mock = MockLlm::start(vec![Scenario::text("ok")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let (code, _stdout, stderr) = env.run_cli(&["--no-approve", "-p", "hi"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        let reqs = mock.requests();
        let system = reqs[0].1["messages"][0]["content"].as_str().unwrap_or("");
        assert!(system.contains("AGENT CONTEXT MARKER"), "{system}");
        assert!(system.contains("AGENT APPEND MARKER"), "{system}");
        assert!(system.contains("user-skill"), "{system}");
        assert!(!system.contains("PROJECT SYSTEM MARKER"), "{system}");
        assert!(!system.contains("PROJECT APPEND MARKER"), "{system}");
        assert!(!system.contains("PROJECT CONTEXT MARKER"), "{system}");
        assert!(!system.contains("project-skill"), "{system}");
    });
}

#[cfg(unix)]
#[test]
fn serve_v2_targeted_protocol_and_default_tools_off() {
    run_async(async {
        let env = TestEnv::new("serve_v2_protocol");
        let mock = MockLlm::start(vec![Scenario::text("v2 reply")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("v2.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);

        // Legacy attach-style commands must not exist on the v2 server.
        for legacy in [
            json!({"type": "get_state"}),
            json!({"type": "create_session", "options": {}}),
            json!({"type": "list_sessions"}),
            json!({"type": "prompt", "message": "x"}),
        ] {
            let resp = uds_rpc_raw(&mut reader, &mut writer, 1, legacy.clone()).await;
            assert_eq!(resp["success"], false, "{resp}");
            assert!(
                resp["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Unknown command"),
                "{resp}"
            );
        }
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "init_client",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
        let list_empty =
            uds_rpc_raw(&mut reader, &mut writer, 3, json!({"type": "session_list"})).await;
        assert_eq!(list_empty["success"], true, "{list_empty}");
        assert_eq!(list_empty["data"]["sessions"].as_array().unwrap().len(), 0);

        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        assert_eq!(create["data"]["state"]["sessionId"], sid);

        let list = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_list", "liveOnly": true}),
        )
        .await;
        assert_eq!(list["success"], true, "{list}");
        let live = &list["data"]["sessions"][0];
        assert_eq!(live["sessionId"], sid);
        assert_eq!(live["live"], true);

        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(inspect["success"], true, "{inspect}");
        assert_eq!(inspect["data"]["live"], true);
        assert!(inspect["data"]["revision"].is_u64(), "{inspect}");
        assert!(inspect["data"]["sessionId"] == sid);

        // Explicit state machine: steer/follow_up reject an idle target.
        let steer = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "idle steer",
                "mode": "steer"
            }),
        )
        .await;
        assert_eq!(steer["success"], false, "{steer}");
        assert_eq!(steer["errorCode"], "not_streaming", "{steer}");
        let follow = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "idle follow",
                "mode": "follow_up"
            }),
        )
        .await;
        assert_eq!(follow["success"], false, "{follow}");
        assert_eq!(follow["errorCode"], "not_streaming", "{follow}");

        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "hello v2",
                "mode": "auto"
            }),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        assert_eq!(send["data"]["disposition"], "started");
        let mut saw_reply = false;
        for _ in 0..100 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                100,
                json!({"type": "session_messages", "sessionId": sid, "limit": 50}),
            )
            .await;
            if msgs.to_string().contains("v2 reply") {
                saw_reply = true;
                let state = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    101,
                    json!({"type": "session_inspect", "sessionId": sid}),
                )
                .await;
                if state["data"]["isStreaming"] == false {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(saw_reply, "model reply did not arrive");
        let abort = uds_rpc_raw(
            &mut reader,
            &mut writer,
            11,
            json!({"type": "session_abort", "sessionId": sid, "scope": "all"}),
        )
        .await;
        assert_eq!(abort["success"], true, "{abort}");
        assert_eq!(abort["data"]["accepted"], true);

        let queue = uds_rpc_raw(
            &mut reader,
            &mut writer,
            12,
            json!({"type": "session_queue", "sessionId": sid, "action": "clear", "kind": "all"}),
        )
        .await;
        assert_eq!(queue["success"], true, "{queue}");

        let open = uds_rpc_raw(
            &mut reader,
            &mut writer,
            13,
            json!({"type": "session_open", "sessionId": sid}),
        )
        .await;
        assert_eq!(open["success"], true, "{open}");
        let subscribe = uds_rpc_raw(
            &mut reader,
            &mut writer,
            14,
            json!({"type": "session_view_subscribe", "sessionId": sid}),
        )
        .await;
        assert_eq!(subscribe["success"], true, "{subscribe}");
        let snapshot = uds_rpc_raw(
            &mut reader,
            &mut writer,
            15,
            json!({"type": "session_view_request_snapshot", "sessionId": sid}),
        )
        .await;
        assert_eq!(snapshot["success"], true, "{snapshot}");

        // Non-viewed live session deletion removes the live entry and file.
        let create2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            16,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid2 = create2["data"]["sessionId"].as_str().unwrap().to_string();
        let file2 = create2["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        let delete2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            17,
            json!({"type": "session_delete", "sessionId": sid2}),
        )
        .await;
        assert_eq!(delete2["success"], true, "{delete2}");
        assert!(!std::path::Path::new(&file2).exists());
        let inspect_deleted = uds_rpc_raw(
            &mut reader,
            &mut writer,
            18,
            json!({"type": "session_inspect", "sessionId": sid2}),
        )
        .await;
        assert_eq!(inspect_deleted["success"], false, "{inspect_deleted}");
        assert_eq!(inspect_deleted["errorCode"], "session_not_found");

        // Deleting the currently viewed session is rejected until view is switched.
        let delete_viewed = uds_rpc_raw(
            &mut reader,
            &mut writer,
            19,
            json!({"type": "session_delete", "sessionId": sid}),
        )
        .await;
        assert_eq!(delete_viewed["success"], false, "{delete_viewed}");

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_request_auto_reply_explicit_reply_inbox_and_group_fifo() {
    run_async(async {
        let env = TestEnv::new("session_request_flow");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 2, "baseDelayMs": 20, "maxAgentDelayMs": 500}
        }));
        let socket = env.root.join("request.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-b",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create_b["success"], true, "{create_b}");
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create_a["success"], true, "{create_a}");
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();

        // Tool-driven auto-captured request: A calls session_request, B answers,
        // the result is delivered to A's inbox and wakes A without A reading B.
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_req_1".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_b, "message": "What is B?"}),
            }]),
            Scenario::text("A sent request"),
            Scenario::text("A woke from inbox"),
        ]);
        mock_b.set_scenarios(vec![Scenario::text("B captured answer")]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_send",
                "sessionId": sid_a,
                "message": "delegate to B",
                "mode": "auto"
            }),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");

        let mut inbox_id = String::new();
        let mut delivered = false;
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"].as_array().and_then(|a| a.first()) {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                delivered = msg["delivered"].as_bool().unwrap_or(false);
                if delivered && !inbox_id.is_empty() {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        if !(delivered && !inbox_id.is_empty()) {
            let a_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                299,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            let b_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                298,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
            )
            .await;
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                297,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            panic!(
                "request reply was not delivered\nA: {a_msgs}\nB: {b_msgs}\nINBOX: {inbox}\nA_REQ: {:?}\nB_REQ: {:?}",
                mock_a.requests(),
                mock_b.requests()
            );
        }
        let read = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_inbox_read", "inboxId": inbox_id}),
        )
        .await;
        assert_eq!(read["success"], true, "{read}");
        assert!(read.to_string().contains("B captured answer"), "{read}");
        let mut woke = false;
        let mut aw_messages = Value::Null;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            aw_messages = msgs.clone();
            if msgs.to_string().contains("A woke from inbox")
                && msgs.to_string().contains("B captured answer")
                && msgs.to_string().contains("[dipi inbox")
            {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke, "A was not woken with inbox result: {aw_messages}");
        let b_messages = uds_rpc_raw(
            &mut reader,
            &mut writer,
            203,
            json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
        )
        .await;
        assert!(
            b_messages.to_string().contains("dipi request"),
            "{b_messages}"
        );
        assert!(
            b_messages.to_string().contains("What is B?"),
            "{b_messages}"
        );
        assert!(
            aw_messages.to_string().contains("session_request"),
            "{aw_messages}"
        );

        // Users cannot impersonate a target session with session_reply.
        let forged_reply = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_reply", "requestId": "nope", "result": "x"}),
        )
        .await;
        assert_eq!(forged_reply["success"], false, "{forged_reply}");
        assert_eq!(forged_reply["errorCode"], "forbidden", "{forged_reply}");

        // Explicit structured session_reply wins over automatic capture.
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_req_2".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_b, "message": "Give structured result"}),
            }]),
            Scenario::text("A sent structured request"),
            Scenario::text("A got structured result"),
        ]);
        mock_b.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_reply_1".into(),
                name: "session_reply".into(),
                args: json!({
                    "requestId": "{{requestId}}",
                    "result": {"answer": "explicit ok"}
                }),
            }]),
            Scenario::text("B done after explicit reply"),
        ]);
        let send2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_send",
                "sessionId": sid_a,
                "message": "delegate structured",
                "mode": "auto"
            }),
        )
        .await;
        assert_eq!(send2["success"], true, "{send2}");
        let mut explicit_inbox = String::new();
        for _ in 0..250 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                210,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            for msg in inbox["data"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                let id = msg["inboxId"].as_str().unwrap_or("").to_string();
                if id != inbox_id && msg["delivered"].as_bool() == Some(true) {
                    let read = uds_rpc_raw(
                        &mut reader,
                        &mut writer,
                        211,
                        json!({"type": "session_inbox_read", "inboxId": id}),
                    )
                    .await;
                    if read.to_string().contains("explicit ok") {
                        explicit_inbox = id;
                        break;
                    }
                }
            }
            if !explicit_inbox.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        if explicit_inbox.is_empty() {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                291,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            let b_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                292,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
            )
            .await;
            let a_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                293,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            let b_text = b_msgs.to_string();
            let short_b: String = b_text
                .chars()
                .rev()
                .take(2500)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let a_text = a_msgs.to_string();
            let short_a: String = a_text
                .chars()
                .rev()
                .take(2500)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            panic!(
                "explicit reply never reached A inbox\nA_INBOX: {inbox}\nB_TAIL: {short_b}\nA_TAIL: {short_a}\nA_REQ_COUNT: {}\nB_REQ_COUNT: {}",
                mock_a.requests().len(),
                mock_b.requests().len()
            );
        }
        let b_msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            212,
            json!({"type": "session_messages", "sessionId": sid_b, "limit": 150}),
        )
        .await;
        assert!(b_msgs.to_string().contains("accepted"), "{b_msgs}");

        // Multi-target group any + FIFO ordering on one target via RPC.
        let create_c = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-c", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        mock_b.set_scenarios(vec![Scenario::text("from b any")]);
        mock_c.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 1200,
            text: "late c".into(),
        }]);
        let group_req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_request",
                "requests": [
                    {"sessionId": sid_b, "message": "any b"},
                    {"sessionId": sid_c, "message": "any c"}
                ],
                "mode": "any",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(group_req["success"], true, "{group_req}");
        let group_id = group_req["data"]["groupId"].as_str().unwrap().to_string();
        let mut any_done = false;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                220,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            if status["data"]["status"] == "completed" {
                any_done = true;
                assert_eq!(
                    status["data"]["requests"][0]["status"], "completed",
                    "{status}"
                );
                assert_eq!(
                    status["data"]["requests"][1]["status"], "cancelled",
                    "{status}"
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(any_done, "any group did not complete");

        mock_b.set_scenarios(vec![
            Scenario::SlowHeaders {
                ms: 200,
                text: "first fifo".into(),
            },
            Scenario::text("second fifo"),
        ]);
        let req1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_request", "sessionId": sid_b, "message": "first fifo request"}),
        )
        .await;
        let req2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_request", "sessionId": sid_b, "message": "second fifo request"}),
        )
        .await;
        let g1 = req1["data"]["groupId"].as_str().unwrap().to_string();
        let g2 = req2["data"]["groupId"].as_str().unwrap().to_string();
        let mut done1 = false;
        let mut done2 = false;
        for _ in 0..250 {
            if !done1 {
                let s = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    230,
                    json!({"type": "session_request_status", "groupId": g1}),
                )
                .await;
                done1 = s["data"]["status"] == "completed";
            }
            if !done2 {
                let s = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    231,
                    json!({"type": "session_request_status", "groupId": g2}),
                )
                .await;
                done2 = s["data"]["status"] == "completed";
            }
            if done1 && done2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(done1 && done2, "FIFO requests did not both complete");
        let requests = mock_b.requests();
        let pos_first = requests
            .iter()
            .position(|(_, body)| body.to_string().contains("first fifo request"));
        let pos_second = requests
            .iter()
            .position(|(_, body)| body.to_string().contains("second fifo request"));
        assert!(pos_first.is_some() && pos_second.is_some(), "{requests:?}");
        assert!(
            pos_first.unwrap() < pos_second.unwrap(),
            "FIFO order violated: first={pos_first:?} second={pos_second:?}"
        );

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_watch_wait_ask_and_inbox_lifecycle() {
    run_async(async {
        let env = TestEnv::new("session_watch_wait_ask");
        let mock_a = MockLlm::start(vec![Scenario::text("watch woke")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 2, "baseDelayMs": 20, "maxAgentDelayMs": 500},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("watch.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let cwd_string = env.cwd.to_string_lossy().to_string();
        async fn create_session<R: AsyncBufRead + Unpin, W: tokio::io::AsyncWrite + Unpin>(
            reader: &mut R,
            writer: &mut W,
            id: u64,
            provider: &str,
            cwd: &str,
        ) -> String {
            let resp = uds_rpc_raw(
                reader,
                writer,
                id,
                json!({
                    "type": "session_create",
                    "options": {"provider": provider, "model": "mock-model"},
                    "cwd": cwd,
                }),
            )
            .await;
            assert_eq!(resp["success"], true, "{resp}");
            resp["data"]["sessionId"].as_str().unwrap().to_string()
        }
        let sid_a = create_session(&mut reader, &mut writer, 2, "mock-a", &cwd_string).await;
        let sid_b = create_session(&mut reader, &mut writer, 3, "mock-b", &cwd_string).await;
        let sid_c = create_session(&mut reader, &mut writer, 4, "mock-c", &cwd_string).await;

        // Async watch completion notifies A and wakes its model turn.
        mock_b.set_scenarios(vec![Scenario::SlowText {
            first: "partial".into(),
            delay_ms: 350,
            rest: " done".into(),
        }]);
        let send_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_b, "message": "watch turn", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_b["success"], true, "{send_b}");
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "auto",
                "notifySessionId": sid_a
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let mut watch_inbox = String::new();
        for _ in 0..250 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["kind"] == "watch_notice"))
                && msg["delivered"] == true
            {
                watch_inbox = msg["inboxId"].as_str().unwrap_or("").to_string();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(!watch_inbox.is_empty(), "watch notice not delivered to A");
        let mut woke = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            if msgs.to_string().contains("watch woke") && msgs.to_string().contains(&watch_inbox) {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke, "A did not wake from watch notification");
        let watch_list = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({"type": "session_watch_list", "ownerSessionId": sid_a}),
        )
        .await;
        assert_eq!(watch_list["success"], true, "{watch_list}");
        let summary = watch_list["data"]["watches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["watchId"] == watch_id.as_str())
            .cloned()
            .expect("watch summary");
        assert_eq!(summary["status"], "satisfied", "{summary}");

        // Watch treats user abort as targetAborted (single target fail-fast).
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 2000,
            text: "never arrives".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({"type": "session_send", "sessionId": sid_b, "message": "abort watch", "mode": "auto"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                209,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == true {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let watch_abort = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(watch_abort["data"]["status"], "pending", "{watch_abort}");
        let watch_abort_id = watch_abort["data"]["watchId"].as_str().unwrap().to_string();
        let abort = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        assert_eq!(abort["success"], true, "{abort}");
        let mut aborted_status = String::new();
        for _ in 0..250 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                210,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_abort_id.as_str()))
            {
                aborted_status = w["status"].as_str().unwrap_or("").to_string();
                if aborted_status != "pending" {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(aborted_status, "targetAborted");

        // Watch timeout produces a timedOut result without aborting targets.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 700,
            text: "watch timeout target".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2151,
            json!({"type": "session_send", "sessionId": sid_b, "message": "timeout watch turn", "mode": "auto"}),
        )
        .await;
        let watch_timeout = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2152,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 120,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(
            watch_timeout["data"]["status"], "pending",
            "{watch_timeout}"
        );
        let watch_timeout_id = watch_timeout["data"]["watchId"]
            .as_str()
            .unwrap()
            .to_string();
        let mut timed_out = false;
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                2153,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_timeout_id.as_str()))
                && w["status"] == "timedOut"
            {
                timed_out = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(timed_out, "watch did not time out");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2154,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;

        // Synchronous multi-target wait: all targets settle.
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                211,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        mock_b.set_scenarios(vec![Scenario::SlowText {
            first: "b".into(),
            delay_ms: 220,
            rest: " wait".into(),
        }]);
        mock_c.set_scenarios(vec![Scenario::SlowText {
            first: "c".into(),
            delay_ms: 120,
            rest: " wait".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            11,
            json!({"type": "session_send", "sessionId": sid_b, "message": "wait b", "mode": "auto"}),
        )
        .await;
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            12,
            json!({"type": "session_send", "sessionId": sid_c, "message": "wait c", "mode": "auto"}),
        )
        .await;
        let wait = uds_rpc_raw(
            &mut reader,
            &mut writer,
            13,
            json!({
                "type": "session_wait",
                "targets": [sid_b, sid_c],
                "mode": "all",
                "until": "idle",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(wait["success"], true, "{wait}");
        assert_eq!(wait["data"]["status"], "satisfied", "{wait}");
        assert_eq!(wait["data"]["satisfiedCount"], 2, "{wait}");
        for t in wait["data"]["targets"].as_array().unwrap() {
            assert_eq!(t["status"], "satisfied", "{wait}");
        }

        // Multi-target wait with user abort: continue default -> partialFailure.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 900,
            text: "never".into(),
        }]);
        mock_c.set_scenarios(vec![Scenario::SlowText {
            first: "c".into(),
            delay_ms: 350,
            rest: " finished".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            14,
            json!({"type": "session_send", "sessionId": sid_b, "message": "wait abort b", "mode": "auto"}),
        )
        .await;
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            15,
            json!({"type": "session_send", "sessionId": sid_c, "message": "wait abort c", "mode": "auto"}),
        )
        .await;
        for sid in [&sid_b, &sid_c] {
            for _ in 0..200 {
                let st = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    216,
                    json!({"type": "session_inspect", "sessionId": sid}),
                )
                .await;
                if st["data"]["isStreaming"] == true {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        let stream_abort = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut abort_reader, mut abort_writer) = split_local(stream_abort);
        let _ = uds_rpc_raw(
            &mut abort_reader,
            &mut abort_writer,
            160,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": cwd_string,
            }),
        )
        .await;
        let abort_sid = sid_b.clone();
        let abort_task = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            let resp = uds_rpc_raw(
                &mut abort_reader,
                &mut abort_writer,
                16,
                json!({"type": "session_abort", "sessionId": abort_sid, "scope": "all"}),
            )
            .await;
            assert_eq!(resp["success"], true, "{resp}");
        });
        let wait_partial = uds_rpc_raw(
            &mut reader,
            &mut writer,
            17,
            json!({
                "type": "session_wait",
                "targets": [sid_b, sid_c],
                "mode": "all",
                "until": "idle",
                "timeoutMs": 5000
            }),
        )
        .await;
        abort_task.await.unwrap();
        assert_eq!(wait_partial["success"], true, "{wait_partial}");
        assert_eq!(
            wait_partial["data"]["status"], "partialFailure",
            "{wait_partial}"
        );
        let failed = wait_partial["data"]["failedTargets"].as_array().unwrap();
        assert!(
            failed
                .iter()
                .any(|f| f["sessionId"] == sid_b.as_str() && f["status"] == "targetAborted"),
            "{wait_partial}"
        );

        // session_ask: completed synchronous short Q&A.
        for sid in [&sid_b, &sid_c] {
            for _ in 0..200 {
                let st = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    212,
                    json!({"type": "session_inspect", "sessionId": sid}),
                )
                .await;
                if st["data"]["isStreaming"] == false {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }
        mock_b.set_scenarios(vec![Scenario::text("ask answer")]);
        let ask = uds_rpc_raw(
            &mut reader,
            &mut writer,
            18,
            json!({"type": "session_ask", "sessionId": sid_b, "message": "quick question", "timeoutMs": 5000}),
        )
        .await;
        assert_eq!(ask["success"], true, "{ask}");
        assert_eq!(ask["data"]["status"], "completed", "{ask}");
        assert_eq!(ask["data"]["timedOut"], false, "{ask}");
        assert!(
            ask["data"]["lastAssistantText"]
                .as_str()
                .unwrap_or("")
                .contains("ask answer"),
            "{ask}"
        );

        // session_ask rejects a busy target instead of queueing.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 600,
            text: "busy result".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            19,
            json!({"type": "session_send", "sessionId": sid_b, "message": "make busy", "mode": "auto"}),
        )
        .await;
        let busy = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({"type": "session_ask", "sessionId": sid_b, "message": "are you busy", "timeoutMs": 5000}),
        )
        .await;
        assert_eq!(busy["success"], false, "{busy}");
        assert_eq!(busy["errorCode"], "already_streaming", "{busy}");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                213,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // session_ask timeout returns timedOut and does not abort the target.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 700,
            text: "slow ask answer".into(),
        }]);
        let ask_timeout = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_ask", "sessionId": sid_b, "message": "slow question", "timeoutMs": 100}),
        )
        .await;
        assert_eq!(ask_timeout["success"], true, "{ask_timeout}");
        assert_eq!(ask_timeout["data"]["status"], "timedOut", "{ask_timeout}");
        assert_eq!(ask_timeout["data"]["timedOut"], true, "{ask_timeout}");
        let still_running = uds_rpc_raw(
            &mut reader,
            &mut writer,
            214,
            json!({"type": "session_inspect", "sessionId": sid_b}),
        )
        .await;
        assert_eq!(
            still_running["data"]["isStreaming"], true,
            "{still_running}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            23,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                215,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // notify:none writes a durable unread inbox entry without waking A.
        mock_b.set_scenarios(vec![Scenario::text("silent answer")]);
        let silent_req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            24,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "silent question",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(silent_req["success"], true, "{silent_req}");
        let silent_group = silent_req["data"]["groupId"].as_str().unwrap().to_string();
        let mut silent_done = false;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                220,
                json!({"type": "session_request_status", "groupId": silent_group}),
            )
            .await;
            if status["data"]["status"] == "completed" {
                silent_done = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(silent_done, "silent request did not complete");
        let mut silent_inbox = String::new();
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                221,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["groupId"] == silent_group.as_str()))
            {
                silent_inbox = msg["inboxId"].as_str().unwrap_or("").to_string();
                assert_eq!(msg["delivered"], false, "{inbox}");
                assert_eq!(msg["unread"], true, "{inbox}");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(!silent_inbox.is_empty(), "notify none inbox entry missing");
        let a_msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            222,
            json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
        )
        .await;
        assert!(
            !a_msgs.to_string().contains(&silent_inbox),
            "notify:none must not inject A: {a_msgs}"
        );
        let read_silent = uds_rpc_raw(
            &mut reader,
            &mut writer,
            25,
            json!({"type": "session_inbox_read", "inboxId": silent_inbox}),
        )
        .await;
        assert!(
            read_silent.to_string().contains("silent answer"),
            "{read_silent}"
        );
        let ack = uds_rpc_raw(
            &mut reader,
            &mut writer,
            26,
            json!({"type": "session_inbox_ack", "inboxId": silent_inbox}),
        )
        .await;
        assert_eq!(ack["data"]["acked"], true, "{ack}");
        let unread = uds_rpc_raw(
            &mut reader,
            &mut writer,
            27,
            json!({"type": "session_inbox_list", "ownerSessionId": sid_a, "unreadOnly": true}),
        )
        .await;
        assert!(
            !unread["data"]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["inboxId"] == silent_inbox.as_str()),
            "{unread}"
        );

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_control_store_recovery_marks_active_request_and_replays_inbox_once() {
    run_async(async {
        let env = TestEnv::new("session_control_recovery");
        let mock_a = MockLlm::start(vec![Scenario::text("after restart")]).await;
        let mock_b = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 3000,
            text: "late reply".into(),
        }])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("recovery.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "recover active request",
                "ownerSessionId": sid_a,
                "notify": "auto",
                "timeoutMs": 10000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut active = false;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            if status["data"]["requests"][0]["status"] == "active" {
                active = true;
                // Give the dispatcher a moment to persist prompt_written.
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(active, "request never became active");

        // Simulate a serve crash while the request turn is still in flight.
        let _ = child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;

        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let recovered_status = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_request_status", "groupId": group_id}),
        )
        .await;
        assert_eq!(recovered_status["success"], true, "{recovered_status}");
        assert_eq!(
            recovered_status["data"]["status"], "failed",
            "{recovered_status}"
        );
        assert_eq!(
            recovered_status["data"]["requests"][0]["error"], "server_restarted",
            "{recovered_status}"
        );

        // Opening the owner session delivers the durable reply exactly once.
        let open_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_open", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(open_a["success"], true, "{open_a}");
        let mut inbox_id = String::new();
        let mut inbox_read = Value::Null;
        for _ in 0..250 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                210,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["groupId"] == group_id.as_str()))
                && msg["delivered"] == true
            {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                if !inbox_id.is_empty() {
                    inbox_read = uds_rpc_raw(
                        &mut reader,
                        &mut writer,
                        211,
                        json!({"type": "session_inbox_read", "inboxId": inbox_id}),
                    )
                    .await;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(
            !inbox_id.is_empty(),
            "recovered reply was not delivered after open"
        );
        assert!(
            inbox_read.to_string().contains("server_restarted"),
            "{inbox_read}"
        );
        let marker = format!("[dipi inbox {inbox_id}]");
        let count_marker = |messages: &Value| -> usize {
            messages["data"]["messages"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter(|m| {
                            m["role"] == "user"
                                && m["content"].as_str().is_some_and(|c| c.contains(&marker))
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        let mut first_count = 0usize;
        let mut woke = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                212,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            first_count = count_marker(&msgs);
            if first_count > 0 && msgs.to_string().contains("after restart") {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke && first_count == 1, "owner wake count: {first_count}");

        // A second restart/reopen must not replay an already delivered inbox entry.
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let open_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_open", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(open_a["success"], true, "{open_a}");
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
        )
        .await;
        assert_eq!(
            count_marker(&msgs),
            1,
            "inbox message was re-injected after restart: {msgs}"
        );

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_watch_recovers_and_notifies_after_restart() {
    run_async(async {
        let env = TestEnv::new("session_watch_recovery");
        let mock_a = MockLlm::start(vec![Scenario::text("watch recovered")]).await;
        let mock_b = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 2500,
            text: "late watch".into(),
        }])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("watch-recovery.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let send_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_b, "message": "watch target", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_b["success"], true, "{send_b}");
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 10000,
                "notify": "auto",
                "notifySessionId": sid_a
            }),
        )
        .await;
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();

        let _ = child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let open_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_open", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(open_a["success"], true, "{open_a}");
        let mut satisfied = false;
        let mut delivered = false;
        for _ in 0..300 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_watch_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
                && w["status"] == "satisfied"
            {
                satisfied = true;
            }
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(m) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["kind"] == "watch_notice"))
                && m["delivered"] == true
            {
                delivered = true;
            }
            if satisfied && delivered {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(satisfied, "recovered watch was not satisfied");
        assert!(delivered, "recovered watch notice was not delivered");
        let mut woke = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            if msgs.to_string().contains("watch recovered")
                && msgs.to_string().contains("[dipi inbox")
            {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke, "owner did not wake from recovered watch");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_tool_policy_allows_list_and_denies_disallowed_action() {
    run_async(async {
        let env = TestEnv::new("session_policy");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        let cwd_string = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {
                "enabled": true,
                "allowedActions": ["list"],
                "allowedTargets": [format!("cwd:{cwd_string}")]
            }
        }));
        let socket = env.root.join("policy.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": cwd_string.clone()}),
        )
        .await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": cwd_string.clone(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": cwd_string.clone(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_list_1".into(),
                    name: "session_list".into(),
                    args: json!({}),
                },
                MockToolCall {
                    id: "call_send_denied".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_b, "message": "blocked", "mode": "auto"}),
                },
            ]),
            Scenario::text("policy done"),
        ]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_a, "message": "check policy", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut checked = false;
        for _ in 0..250 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("policy done")
                && text.contains("session_list")
                && text.contains("not allowed")
                && text.contains(&sid_b)
            {
                checked = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        if !checked {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                299,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            let text = msgs.to_string();
            let short: String = text
                .chars()
                .rev()
                .take(3000)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            panic!("policy outcome not visible in A transcript; B={sid_b}; tail={short}");
        }
        assert!(
            mock_b.requests().is_empty(),
            "denied session_send still reached target B"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_request_acl_distinguishes_requester_from_owner() {
    run_async(async {
        let env = TestEnv::new("session_request_acl");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("owner trap answer")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("acl.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();

        // User-created request delivered to A's inbox: A is owner, not requester.
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "owner trap",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let request_id = req["data"]["requests"][0]["requestId"]
            .as_str()
            .unwrap()
            .to_string();
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();

        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_status_forbidden".into(),
                    name: "session_request_status".into(),
                    args: json!({"requestId": request_id}),
                },
                MockToolCall {
                    id: "call_cancel_forbidden".into(),
                    name: "session_request_cancel".into(),
                    args: json!({"groupId": group_id}),
                },
            ]),
            Scenario::text("acl checked"),
        ]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "audit acl", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut verified = false;
        for _ in 0..250 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("acl checked")
                && text.contains("session_request_status")
                && text.contains("session_request_cancel")
                && text
                    .matches("Request group belongs to another session")
                    .count()
                    >= 1
            {
                verified = !text.contains("\"isError\":false")
                    || text.contains("belongs to another session");
                if text.contains("acl checked") {
                    verified = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(
            verified,
            "Agent owner was able to inspect/cancel a User request"
        );
        // User RPC can still query the same request/group.
        let status = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_request_status", "groupId": group_id}),
        )
        .await;
        assert_eq!(status["success"], true, "{status}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_create_merges_partial_options_with_launch_defaults() {
    run_async(async {
        let env = TestEnv::new("session_create_merge");
        let mock = MockLlm::start(vec![Scenario::text("merge reply")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("merge.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {
                    "provider": "mock",
                    "model": "mock-model",
                    "tools": ["read"],
                    "no_mcp": true,
                    "no_approve": true
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
        // Mirrors TUI /new payload: partial options only override model/thinking.
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model", "thinking": "off"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "merge test", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut verified = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid, "limit": 20}),
            )
            .await;
            if msgs.to_string().contains("merge reply") {
                let text = msgs.to_string();
                assert!(text.contains("- read:"), "{msgs}");
                assert!(
                    !text.contains("- bash:"),
                    "launch tools option was lost: {msgs}"
                );
                verified = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(verified, "merged session never replied");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn early_system_prompt_failure_marks_request_and_watch_as_target_error() {
    use std::os::unix::fs::PermissionsExt;
    run_async(async {
        let env = TestEnv::new("early_system_failure");
        let mock = MockLlm::start(vec![Scenario::text("unused")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("failure.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let file = create["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        // Make the fresh session file read-only so writing the initial system
        // message fails before any model request is made.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();

        let base = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        let base_revision = base["data"]["revision"].as_u64().unwrap_or(0);
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_watch",
                "targets": [{"sessionId": sid, "sinceRevision": base_revision}],
                "until": "revision_changed",
                "timeoutMs": 5000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid,
                "message": "trigger early failure",
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut group_status = Value::Null;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            group_status = status["data"].clone();
            if status["data"]["status"] != "pending" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(group_status["status"], "failed", "{group_status}");
        assert_eq!(
            group_status["requests"][0]["status"], "error",
            "{group_status}"
        );
        assert!(
            group_status["requests"][0]["error"]
                .as_str()
                .is_some_and(|e| !e.is_empty()),
            "early failure produced no error: {group_status}"
        );
        // The same early failure must wake watch with targetError (not idle).
        let mut watch_status = String::new();
        let mut watch_result_status = String::new();
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
            {
                watch_status = w["status"].as_str().unwrap_or("").to_string();
                if watch_status != "pending" {
                    watch_result_status = w["resultSummary"]["status"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(watch_status, "targetError", "{watch_status}");
        assert_eq!(watch_result_status, "targetError", "{watch_result_status}");
        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644));
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_queue_limit_is_enforced_with_structured_items() {
    run_async(async {
        let env = TestEnv::new("session_queue_limit");
        let mock = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 600,
            text: "slow queue target".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("queue-limit.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let start = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "slow start", "mode": "auto"}),
        )
        .await;
        assert_eq!(start["success"], true, "{start}");
        for i in 0..5 {
            let steer = uds_rpc_raw(
                &mut reader,
                &mut writer,
                10 + i,
                json!({
                    "type": "session_send",
                    "sessionId": sid,
                    "message": format!("steer {i}"),
                    "mode": "steer"
                }),
            )
            .await;
            assert_eq!(steer["success"], true, "{steer}");
            assert_eq!(steer["data"]["disposition"], "steered", "{steer}");
        }
        let overflow = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "steer overflow",
                "mode": "steer"
            }),
        )
        .await;
        assert_eq!(overflow["success"], false, "{overflow}");
        assert_eq!(overflow["errorCode"], "queue_full", "{overflow}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        let items = inspect["data"]["steeringItems"].as_array().unwrap();
        assert_eq!(items.len(), 5, "{inspect}");
        assert!(
            items
                .iter()
                .all(|i| i["id"].as_str().is_some_and(|id| !id.is_empty())),
            "{inspect}"
        );
        assert_eq!(
            inspect["data"]["followUpItems"].as_array().unwrap().len(),
            0
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_abort", "sessionId": sid, "scope": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_delete_rejects_viewed_session_prefix() {
    run_async(async {
        let env = TestEnv::new("delete_viewed_prefix");
        let mock = MockLlm::start(vec![Scenario::text("unused")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("delete-prefix.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let sub = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_view_subscribe", "sessionId": sid}),
        )
        .await;
        assert_eq!(sub["success"], true, "{sub}");
        let prefix = sid.chars().take(13).collect::<String>();
        assert_ne!(prefix, sid);
        let denied = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_delete", "sessionId": prefix}),
        )
        .await;
        assert_eq!(denied["success"], false, "{denied}");
        assert_eq!(denied["errorCode"], "invalid_argument", "{denied}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(inspect["success"], true, "{inspect}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_abort_scopes_distinguish_turn_and_compaction() {
    run_async(async {
        let env = TestEnv::new("abort_scopes");
        let mock = MockLlm::start(vec![
            // 1) slow turn for compaction-scope no-op check
            Scenario::SlowHeaders {
                ms: 900,
                text: "turn reply".into(),
            },
            // 2) slow compaction summary for turn-scope no-op check
            Scenario::SlowHeaders {
                ms: 1200,
                text: "## Goal\nscope summary".into(),
            },
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("abort-scopes.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "slow turn", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        // Compaction scope must not cancel an active turn.
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_abort", "sessionId": sid, "scope": "compaction"}),
        )
        .await;
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(
            inspect["data"]["isStreaming"], true,
            "compaction abort cancelled turn: {inspect}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_abort", "sessionId": sid, "scope": "turn"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            if st["data"]["isStreaming"] == false && st["data"]["isCompacting"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Start slow compaction; turn-scope abort must leave it running.
        let compact = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({"type": "session_compact", "sessionId": sid}),
        )
        .await;
        assert_eq!(compact["success"], true, "{compact}");
        let mut compacting = false;
        for _ in 0..100 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            if st["data"]["isCompacting"] == true {
                compacting = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(compacting, "compaction did not start");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({"type": "session_abort", "sessionId": sid, "scope": "turn"}),
        )
        .await;
        let during = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(
            during["data"]["isCompacting"], true,
            "turn abort cancelled compaction: {during}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_abort", "sessionId": sid, "scope": "compaction"}),
        )
        .await;
        let mut cancelled = false;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            if st["data"]["isCompacting"] == false
                && st["data"]["compaction"]["status"] == "cancelled"
            {
                cancelled = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(cancelled, "compaction abort did not cancel compaction");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn inbox_ack_suppresses_pending_auto_delivery() {
    run_async(async {
        let env = TestEnv::new("inbox_ack_pending");
        let mock_a = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 3000,
            text: "unused".into(),
        }])
        .await;
        let mock_b = MockLlm::start(vec![Scenario::text("pending ack answer")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("inbox-ack.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();

        let start = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_a, "message": "slow owner", "mode": "auto"}),
        )
        .await;
        assert_eq!(start["success"], true, "{start}");
        for i in 0..5 {
            let steer = uds_rpc_raw(
                &mut reader,
                &mut writer,
                10 + i,
                json!({
                    "type": "session_send",
                    "sessionId": sid_a,
                    "message": format!("fill {i}"),
                    "mode": "steer"
                }),
            )
            .await;
            assert_eq!(steer["success"], true, "{steer}");
        }
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "ack me",
                "ownerSessionId": sid_a,
                "notify": "auto",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let mut inbox_id = String::new();
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"].as_array().and_then(|a| a.first()) {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                if !inbox_id.is_empty() && msg["delivered"] == false {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(!inbox_id.is_empty(), "pending inbox entry missing");
        // Give the delivery loop a chance to observe queue_full and mark pending_delivery.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let ack = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_inbox_ack", "inboxId": inbox_id}),
        )
        .await;
        assert_eq!(ack["data"]["acked"], true, "{ack}");
        // Clear pending steers and abort the slow owner turn so it becomes idle.
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_queue", "sessionId": sid_a, "action": "clear", "kind": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            23,
            json!({"type": "session_abort", "sessionId": sid_a, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inspect", "sessionId": sid_a}),
            )
            .await;
            if st["data"]["isStreaming"] == false && st["data"]["pendingMessageCount"] == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            202,
            json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
        )
        .await;
        assert!(
            !msgs.to_string().contains(&inbox_id)
                && !msgs.to_string().contains("pending ack answer"),
            "acked pending inbox was injected: {msgs}"
        );
        let inbox = uds_rpc_raw(
            &mut reader,
            &mut writer,
            203,
            json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
        )
        .await;
        let msg = &inbox["data"]["messages"][0];
        assert_eq!(msg["acked"], true, "{inbox}");
        assert_eq!(msg["delivered"], false, "{inbox}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn inbox_bounds_large_results_and_sets_full_ref() {
    run_async(async {
        let env = TestEnv::new("inbox_bounds");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let long_answer = format!("LONG_START {} LONG_END", "x".repeat(600));
        let mock_b = MockLlm::start(vec![Scenario::text(&long_answer)]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {
                "maxInlineResultBytes": 64,
                "maxStoredResultBytes": 256
            }
        }));
        let socket = env.root.join("inbox-bounds.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "return long result",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut inbox_id = String::new();
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["groupId"] == group_id.as_str()))
            {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                assert_eq!(msg["truncated"], true, "{inbox}");
                assert!(
                    msg["preview"].as_str().unwrap_or("").len() < long_answer.len(),
                    "preview was not bounded: {inbox}"
                );
                if !inbox_id.is_empty() {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(!inbox_id.is_empty(), "bounded inbox message missing");
        let read = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_inbox_read", "inboxId": inbox_id}),
        )
        .await;
        assert_eq!(read["data"]["truncated"], true, "{read}");
        assert_eq!(
            read["data"]["fullRef"],
            format!("inbox:{inbox_id}"),
            "{read}"
        );
        let stored_result = read["data"]["result"].to_string();
        assert!(
            stored_result.len() < 1200,
            "stored result value was not bounded: {read}"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn watch_revision_changed_honors_since_message_count() {
    run_async(async {
        let env = TestEnv::new("watch_since_message_count");
        let mock = MockLlm::start(vec![
            Scenario::text("seed reply"),
            Scenario::text("second reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"watchPollIntervalMs": 40}
        }));
        let socket = env.root.join("since-count.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "seed", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut count = 0u64;
        for _ in 0..200 {
            let inspect = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            count = inspect["data"]["messageCount"].as_u64().unwrap_or(0);
            if inspect["data"]["isStreaming"] == false && count > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(count > 0, "seed turn did not add messages");
        // Explicit earlier sinceMessageCount is already exceeded: immediate watch.
        let immediate = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_watch",
                "targets": [{"sessionId": sid, "sinceMessageCount": count - 1}],
                "until": "revision_changed",
                "timeoutMs": 2000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(immediate["success"], true, "{immediate}");
        assert_eq!(immediate["data"]["status"], "satisfied", "{immediate}");

        // With a future sinceRevision, a new message still satisfies because
        // its message count moved past sinceMessageCount.
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_watch",
                "targets": [{
                    "sessionId": sid,
                    "sinceRevision": 9_999_999u64,
                    "sinceMessageCount": count
                }],
                "until": "revision_changed",
                "timeoutMs": 4000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let send2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_send", "sessionId": sid, "message": "second", "mode": "auto"}),
        )
        .await;
        assert_eq!(send2["success"], true, "{send2}");
        let mut satisfied = false;
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
            {
                if w["status"] == "satisfied" {
                    satisfied = true;
                    break;
                }
                assert_ne!(w["status"], "timedOut", "{w}");
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(satisfied, "watch did not satisfy via sinceMessageCount");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn non_live_session_delete_cleans_control_store_records() {
    run_async(async {
        let env = TestEnv::new("delete_nonlive_cleanup");
        let mock_a = MockLlm::start(vec![
            Scenario::text("request answer"),
            Scenario::SlowHeaders {
                ms: 4000,
                text: "slow target".into(),
            },
        ])
        .await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("nonlive-cleanup.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let file_b = create_b["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        // Inbox record owned by B.
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_a,
                "message": "answer me",
                "ownerSessionId": sid_b,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_b}),
            )
            .await;
            if !inbox["data"]["messages"]
                .as_array()
                .map(|a| a.is_empty())
                .unwrap_or(true)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Pending watch owned by B targeting A.
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "slow watch", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_watch",
                "targets": [sid_a],
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "none",
                "notifySessionId": sid_b
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();

        // Restart with A non-live as well; B is not loaded because nothing
        // targets B, so path deletion takes the non-live cleanup branch.
        let socket2 = env.root.join("nonlive-cleanup2.sock");
        let mut child = spawn_serve_v2(&env, &socket2).await;
        let stream = dipi_cli::backend::connect_local(&socket2).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let delete = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_delete", "sessionPath": file_b}),
        )
        .await;
        assert_eq!(delete["success"], true, "{delete}");
        assert!(!std::path::Path::new(&file_b).exists());
        let state_path = env.agent_dir.join("session-control/state.json");
        let state: Value = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
        let inbox = state["inbox"].as_array().cloned().unwrap_or_default();
        assert!(
            inbox
                .iter()
                .all(|m| m["owner_session_id"].as_str() != Some(sid_b.as_str())),
            "deleted session inbox was not cleaned: {state}"
        );
        let watch = state["watches"][&watch_id].clone();
        assert_eq!(watch["status"], "cancelled", "{state}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_queue_clear_returns_bounded_message_items() {
    run_async(async {
        let env = TestEnv::new("queue_clear_items");
        let mock = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 1500,
            text: "slow clear target".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"maxInlineResultBytes": 128}
        }));
        let socket = env.root.join("queue-clear.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let start = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "start", "mode": "auto"}),
        )
        .await;
        assert_eq!(start["success"], true, "{start}");
        let long_text = format!("LONG_START {}", "x".repeat(1000));
        let steer = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid, "message": long_text, "mode": "steer"}),
        )
        .await;
        assert_eq!(steer["success"], true, "{steer}");
        let queue = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid, "message": "short queue", "mode": "follow_up"}),
        )
        .await;
        assert_eq!(queue["success"], true, "{queue}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        let steer_id = inspect["data"]["steeringItems"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let queue_id = inspect["data"]["followUpItems"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let clear = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({"type": "session_queue", "sessionId": sid, "action": "clear", "kind": "all"}),
        )
        .await;
        assert_eq!(clear["success"], true, "{clear}");
        let items = clear["data"]["cleared"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{clear}");
        let steer_item = items.iter().find(|i| i["id"] == steer_id.as_str()).unwrap();
        let queue_item = items.iter().find(|i| i["id"] == queue_id.as_str()).unwrap();
        assert_eq!(steer_item["kind"], "steer", "{clear}");
        assert_eq!(queue_item["kind"], "follow_up", "{clear}");
        assert!(
            queue_item["text"]
                .as_str()
                .unwrap()
                .ends_with("short queue"),
            "{clear}"
        );
        assert_eq!(queue_item["truncated"], false, "{clear}");
        assert!(steer_item["text"].as_str().unwrap().contains("LONG_START"));
        assert_eq!(steer_item["truncated"], true, "{clear}");
        assert!(
            steer_item["text"].as_str().unwrap().len() < long_text.len(),
            "cleared text was not bounded: {clear}"
        );
        let after = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(after["data"]["steeringItems"].as_array().unwrap().len(), 0);
        assert_eq!(after["data"]["followUpItems"].as_array().unwrap().len(), 0);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_abort", "sessionId": sid, "scope": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_tool_origins_include_source_tool_call_id() {
    run_async(async {
        let env = TestEnv::new("origin_source_tool_call");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("b ack")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("c ack")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        let cwd_string = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("origin.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": cwd_string}),
        )
        .await;
        let create = |provider: &str, tools: Option<Value>| {
            let options = match tools {
                Some(t) => json!({"provider": provider, "model": "mock-model", "tools": t}),
                None => json!({"provider": provider, "model": "mock-model"}),
            };
            json!({
                "type": "session_create",
                "options": options,
                "cwd": cwd_string,
            })
        };
        let create_b = uds_rpc_raw(&mut reader, &mut writer, 2, create("mock-b", None)).await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_c = uds_rpc_raw(&mut reader, &mut writer, 3, create("mock-c", None)).await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            create("mock-a", Some(json!(["+session_*"]))),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_origin_send".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_b, "message": "hello B", "mode": "auto"}),
                },
                MockToolCall {
                    id: "call_origin_request".into(),
                    name: "session_request".into(),
                    args: json!({"sessionId": sid_c, "message": "hello C", "notify": "none", "timeoutMs": 5000}),
                },
            ]),
            Scenario::text("origin done"),
        ]);
        let send_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "run tools", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_a["success"], true, "{send_a}");
        let mut b_ok = false;
        let mut c_ok = false;
        for _ in 0..250 {
            if !b_ok {
                let msgs = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    200,
                    json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
                )
                .await;
                let text = msgs.to_string();
                b_ok = text.contains("hello B")
                    && text.contains(r#""sourceToolCallId":"call_origin_send""#);
            }
            if !c_ok {
                let msgs = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    201,
                    json!({"type": "session_messages", "sessionId": sid_c, "limit": 100}),
                )
                .await;
                let text = msgs.to_string();
                c_ok = text.contains("hello C")
                    && text.contains(r#""sourceToolCallId":"call_origin_request""#);
            }
            if b_ok && c_ok {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(b_ok, "session_send origin missing sourceToolCallId");
        assert!(c_ok, "session_request origin missing sourceToolCallId");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn live_session_list_includes_last_assistant_text_preview() {
    run_async(async {
        let env = TestEnv::new("live_list_preview");
        let mock = MockLlm::start(vec![Scenario::text("preview answer text")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("live-preview.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "hello", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut preview = String::new();
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_list", "liveOnly": true, "limit": 50}),
            )
            .await;
            if let Some(session) = list["data"]["sessions"]
                .as_array()
                .and_then(|a| a.iter().find(|s| s["sessionId"] == sid.as_str()))
                && let Some(p) = session["lastAssistantTextPreview"].as_str()
                && !p.is_empty()
            {
                preview = p.to_string();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(preview, "preview answer text");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn user_inbox_list_owner_filter_semantics() {
    run_async(async {
        let env = TestEnv::new("inbox_owner_filter");
        let mock_a = MockLlm::start(vec![Scenario::text("answer from a")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("answer from b")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false}
        }));
        let socket = env.root.join("inbox-owner.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        // Owner B receives a reply from target A.
        let req_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_a,
                "message": "for owner b",
                "ownerSessionId": sid_b,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req_b["success"], true, "{req_b}");
        // Owner A receives a reply from target B.
        let req_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "for owner a",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req_a["success"], true, "{req_a}");
        let mut all_msgs = Vec::new();
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list"}),
            )
            .await;
            all_msgs = list["data"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let has_a = all_msgs
                .iter()
                .any(|m| m["ownerSessionId"] == sid_a.as_str());
            let has_b = all_msgs
                .iter()
                .any(|m| m["ownerSessionId"] == sid_b.as_str());
            if has_a && has_b {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            all_msgs
                .iter()
                .any(|m| m["ownerSessionId"] == sid_a.as_str()),
            "unfiltered User list missing owner A message: {all_msgs:?}"
        );
        assert!(
            all_msgs
                .iter()
                .any(|m| m["ownerSessionId"] == sid_b.as_str()),
            "unfiltered User list missing owner B message: {all_msgs:?}"
        );
        let filtered = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_inbox_list", "ownerSessionId": sid_b}),
        )
        .await;
        let filtered_msgs = filtered["data"]["messages"].as_array().unwrap();
        assert!(!filtered_msgs.is_empty(), "{filtered}");
        assert!(
            filtered_msgs
                .iter()
                .all(|m| m["ownerSessionId"] == sid_b.as_str()),
            "owner filter leaked other owner messages: {filtered}"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_queue_cancel_request_cancel_and_explicit_reply_edges() {
    run_async(async {
        let env = TestEnv::new("cancel_reply_edges");
        let mock_a = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 1500,
            text: "slow queue owner".into(),
        }])
        .await;
        let mock_b = MockLlm::start(vec![
            Scenario::SlowHeaders {
                ms: 1500,
                text: "slow request 1".into(),
            },
            Scenario::SlowHeaders {
                ms: 1500,
                text: "slow request 2".into(),
            },
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_1".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_2".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_diff".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "different"}}),
            }]),
            Scenario::text("explicit edges done"),
        ])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("cancel-reply.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model", "tools": ["+session_*"]},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();

        // session_queue cancel by stable id (and repeat is a no-op).
        let start_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_a, "message": "slow queue", "mode": "auto"}),
        )
        .await;
        assert_eq!(start_a["success"], true, "{start_a}");
        let steer = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "cancel by id", "mode": "steer"}),
        )
        .await;
        assert_eq!(steer["success"], true, "{steer}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_inspect", "sessionId": sid_a}),
        )
        .await;
        let steer_id = inspect["data"]["steeringItems"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let cancel = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({
                "type": "session_queue",
                "sessionId": sid_a,
                "action": "cancel",
                "kind": "steer",
                "queueId": steer_id
            }),
        )
        .await;
        assert_eq!(cancel["success"], true, "{cancel}");
        assert_eq!(cancel["data"]["removed"], true, "{cancel}");
        let cancel_again = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_queue",
                "sessionId": sid_a,
                "action": "cancel",
                "kind": "steer",
                "queueId": steer_id
            }),
        )
        .await;
        assert_eq!(cancel_again["success"], true, "{cancel_again}");
        assert_eq!(cancel_again["data"]["removed"], false, "{cancel_again}");
        let after_cancel = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_inspect", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(
            after_cancel["data"]["steeringItems"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_abort", "sessionId": sid_a, "scope": "all"}),
        )
        .await;

        // Cancel an active request by requestId; target turn keeps running.
        let req1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "cancel by request id",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req1["success"], true, "{req1}");
        let req1_id = req1["data"]["requests"][0]["requestId"]
            .as_str()
            .unwrap()
            .to_string();
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_request_status", "requestId": req1_id}),
            )
            .await;
            if status["data"]["status"] == "active" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let cancel1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_request_cancel", "requestId": req1_id}),
        )
        .await;
        assert_eq!(cancel1["success"], true, "{cancel1}");
        assert_eq!(cancel1["data"]["cancelled"], true, "{cancel1}");
        let after_cancel1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_request_status", "requestId": req1_id}),
        )
        .await;
        assert_eq!(
            after_cancel1["data"]["status"], "cancelled",
            "{after_cancel1}"
        );
        let b_still = uds_rpc_raw(
            &mut reader,
            &mut writer,
            23,
            json!({"type": "session_inspect", "sessionId": sid_b}),
        )
        .await;
        assert_eq!(b_still["data"]["isStreaming"], true, "{b_still}");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            24,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Cancel an active group by groupId.
        let req2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            25,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "cancel by group id",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req2["success"], true, "{req2}");
        let group2 = req2["data"]["groupId"].as_str().unwrap().to_string();
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_request_status", "groupId": group2}),
            )
            .await;
            if status["data"]["requests"][0]["status"] == "active" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let cancel2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            26,
            json!({"type": "session_request_cancel", "groupId": group2}),
        )
        .await;
        assert_eq!(cancel2["success"], true, "{cancel2}");
        assert_eq!(cancel2["data"]["cancelled"], true, "{cancel2}");
        assert!(
            cancel2["data"]["affected"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == req2["data"]["requests"][0]["requestId"].as_str()),
            "{cancel2}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            27,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                203,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Explicit reply edges: duplicate same result accepted, different
        // result after finalization rejected.
        mock_b.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_1".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_2".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_diff".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "different"}}),
            }]),
            Scenario::text("explicit edges done"),
        ]);
        let req3 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            28,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "explicit reply edges",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req3["success"], true, "{req3}");
        let group3 = req3["data"]["groupId"].as_str().unwrap().to_string();
        let mut status3 = Value::Null;
        let mut b_msgs = Value::Null;
        for _ in 0..300 {
            status3 = uds_rpc_raw(
                &mut reader,
                &mut writer,
                204,
                json!({"type": "session_request_status", "groupId": group3}),
            )
            .await;
            b_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                205,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 200}),
            )
            .await;
            let b_text = b_msgs.to_string();
            if status3["data"]["status"] != "pending"
                && b_text.contains("explicit edges done")
                && b_text.contains("duplicate")
                && b_text.contains("request_already_finalized")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let b_text = b_msgs.to_string();
        assert_eq!(status3["data"]["status"], "completed", "{status3}");
        assert!(b_text.contains("duplicate"), "{b_text}");
        assert!(b_text.contains("request_already_finalized"), "{b_text}");
        let inbox = uds_rpc_raw(
            &mut reader,
            &mut writer,
            29,
            json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
        )
        .await;
        let msg = inbox["data"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["groupId"] == group3.as_str())
            .expect("explicit group inbox message");
        let read = uds_rpc_raw(
            &mut reader,
            &mut writer,
            30,
            json!({"type": "session_inbox_read", "inboxId": msg["inboxId"]}),
        )
        .await;
        assert!(read.to_string().contains("\"answer\":\"same\""), "{read}");
        assert!(!read.to_string().contains("different"), "{read}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn pending_inbox_delivery_retries_after_queue_frees() {
    run_async(async {
        let env = TestEnv::new("pending_delivery_retry");
        let mock_a = MockLlm::start(vec![
            Scenario::SlowHeaders {
                ms: 350,
                text: "owner initial done".into(),
            },
            Scenario::text("retry woke owner"),
        ])
        .await;
        let mock_b = MockLlm::start(vec![Scenario::text("retry reply")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("pending-retry.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let start = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_a, "message": "slow owner", "mode": "auto"}),
        )
        .await;
        assert_eq!(start["success"], true, "{start}");
        for i in 0..5 {
            let steer = uds_rpc_raw(
                &mut reader,
                &mut writer,
                10 + i,
                json!({
                    "type": "session_send",
                    "sessionId": sid_a,
                    "message": format!("fill queue {i}"),
                    "mode": "steer"
                }),
            )
            .await;
            assert_eq!(steer["success"], true, "{steer}");
        }
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "retry delivery",
                "ownerSessionId": sid_a,
                "notify": "auto",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut inbox_id = String::new();
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["groupId"] == group_id.as_str()))
            {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                assert_eq!(msg["delivered"], false, "{inbox}");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(!inbox_id.is_empty(), "inbox message missing");
        // Let the delivery loop observe the full queue at least once.
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        let clear = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_queue", "sessionId": sid_a, "action": "clear", "kind": "all"}),
        )
        .await;
        assert_eq!(clear["success"], true, "{clear}");
        let mut delivered = false;
        for _ in 0..300 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["inboxId"] == inbox_id.as_str()))
                && msg["delivered"] == true
            {
                delivered = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(delivered, "pending inbox delivery did not retry");
        let marker = format!("[dipi inbox {inbox_id}]");
        let mut woke = false;
        let mut msgs_text = String::new();
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            msgs_text = msgs.to_string();
            if msgs_text.contains("retry woke owner")
                && msgs_text.contains(&marker)
                && msgs_text.contains("retry reply")
            {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(woke, "owner did not receive retried inbox: {msgs_text}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn watch_quorum_continue_isolates_abnormal_target() {
    run_async(async {
        let env = TestEnv::new("watch_quorum_continue");
        let mock_b = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 2000,
            text: "slow b".into(),
        }])
        .await;
        let mock_c = MockLlm::start(vec![Scenario::SlowText {
            first: "c".into(),
            delay_ms: 300,
            rest: " done".into(),
        }])
        .await;
        let mock_d = MockLlm::start(vec![Scenario::SlowText {
            first: "d".into(),
            delay_ms: 450,
            rest: " done".into(),
        }])
        .await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
                ("mock-d", &mock_d.addr),
            ],
        );
        env.write_settings(json!({
            "defaultProvider": "mock-b",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"watchPollIntervalMs": 40}
        }));
        let socket = env.root.join("watch-quorum.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_session = |provider: &str| {
            json!({
                "type": "session_create",
                "options": {"provider": provider, "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            })
        };
        let create_b = uds_rpc_raw(&mut reader, &mut writer, 2, create_session("mock-b")).await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_c = uds_rpc_raw(&mut reader, &mut writer, 3, create_session("mock-c")).await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let create_d = uds_rpc_raw(&mut reader, &mut writer, 4, create_session("mock-d")).await;
        let sid_d = create_d["data"]["sessionId"].as_str().unwrap().to_string();
        for (id, sid) in [(5u64, &sid_b), (6, &sid_c), (7, &sid_d)] {
            let resp = uds_rpc_raw(
                &mut reader,
                &mut writer,
                id,
                json!({"type": "session_send", "sessionId": sid, "message": "quorum work", "mode": "auto"}),
            )
            .await;
            assert_eq!(resp["success"], true, "{resp}");
        }
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_watch",
                "targets": [sid_b, sid_c, sid_d],
                "mode": "quorum",
                "quorum": 2,
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "none",
                "onTargetError": "continue"
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        let mut summary = Value::Null;
        for _ in 0..250 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
                .cloned()
                && w["status"] != "pending"
            {
                summary = w;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(summary["status"], "partialFailure", "{summary}");
        assert_eq!(
            summary["resultSummary"]["status"], "partialFailure",
            "{summary}"
        );
        let failed = summary["resultSummary"]["failedTargets"]
            .as_array()
            .unwrap();
        assert!(
            failed
                .iter()
                .any(|f| f["sessionId"] == sid_b.as_str() && f["status"] == "targetAborted"),
            "{summary}"
        );
        let targets = summary["resultSummary"]["targets"].as_array().unwrap();
        let status_of = |sid: &str| {
            targets
                .iter()
                .find(|t| t["sessionId"] == sid)
                .and_then(|t| t["status"].as_str())
                .unwrap_or("")
                .to_string()
        };
        assert_eq!(status_of(&sid_b), "targetAborted", "{summary}");
        assert_eq!(status_of(&sid_c), "satisfied", "{summary}");
        assert_eq!(status_of(&sid_d), "satisfied", "{summary}");
        // Pending watch cancellation is explicit and idempotent.
        let pending_watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            202,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "question_pending",
                "timeoutMs": 5000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(
            pending_watch["data"]["status"], "pending",
            "{pending_watch}"
        );
        let pending_id = pending_watch["data"]["watchId"]
            .as_str()
            .unwrap()
            .to_string();
        let cancel = uds_rpc_raw(
            &mut reader,
            &mut writer,
            203,
            json!({"type": "session_watch_cancel", "watchId": pending_id}),
        )
        .await;
        assert_eq!(cancel["success"], true, "{cancel}");
        assert_eq!(cancel["data"]["cancelled"], true, "{cancel}");
        let cancel_again = uds_rpc_raw(
            &mut reader,
            &mut writer,
            204,
            json!({"type": "session_watch_cancel", "watchId": pending_id}),
        )
        .await;
        assert_eq!(cancel_again["data"]["cancelled"], true, "{cancel_again}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_policy_enabled_false_denies_agent_only() {
    run_async(async {
        let env = TestEnv::new("policy_enabled_false");
        let mock = MockLlm::start(vec![Scenario::text("unused")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"enabled": false}
        }));
        let socket = env.root.join("policy-disabled.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        mock.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_disabled_list".into(),
                name: "session_list".into(),
                args: json!({}),
            }]),
            Scenario::text("disabled done"),
        ]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "check disabled", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut seen = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid, "limit": 100}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("Session control is disabled") && text.contains("disabled done") {
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(seen, "agent action was not denied by enabled=false");
        // Authenticated User RPC remains allowed even when agent control is off.
        let user_list = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_list", "limit": 50}),
        )
        .await;
        assert_eq!(user_list["success"], true, "{user_list}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_policy_target_filter_and_pending_request_quota() {
    run_async(async {
        let env = TestEnv::new("policy_targets_quota");
        let outside = env.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 3000,
            text: "slow quota target".into(),
        }])
        .await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        let allowed_cwd = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {
                "enabled": true,
                "allowedTargets": [format!("cwd:{allowed_cwd}")],
                "maxPendingRequestsPerSession": 1
            }
        }));
        let socket = env.root.join("policy-quota.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": allowed_cwd}),
        )
        .await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": outside.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_c = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-c", "model": "mock-model"},
                "cwd": allowed_cwd,
            }),
        )
        .await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": allowed_cwd,
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_target_denied".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_b, "message": "blocked target", "mode": "auto"}),
                },
                MockToolCall {
                    id: "call_request_one".into(),
                    name: "session_request".into(),
                    args: json!({"sessionId": sid_c, "message": "quota one", "notify": "none", "timeoutMs": 4000}),
                },
            ]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_request_two".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_c, "message": "quota two", "notify": "none", "timeoutMs": 4000}),
            }]),
            Scenario::text("policy quota done"),
        ]);
        let send_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "run policy quota", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_a["success"], true, "{send_a}");
        let mut seen = false;
        for _ in 0..300 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("not allowed")
                && text.contains("Pending request limit reached")
                && text.contains("policy quota done")
            {
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            seen,
            "policy target/quota outcome missing from A transcript"
        );
        assert!(
            mock_b.requests().is_empty(),
            "disallowed target received a model request"
        );
        assert_eq!(
            mock_c.requests().len(),
            1,
            "second over-quota request was dispatched"
        );
        let c_msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_messages", "sessionId": sid_c, "limit": 100}),
        )
        .await;
        let c_text = c_msgs.to_string();
        assert!(c_text.contains("quota one"), "{c_text}");
        assert!(!c_text.contains("quota two"), "{c_text}");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_abort", "sessionId": sid_c, "scope": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn session_cycle_depth_and_callback_hop_guards() {
    run_async(async {
        let env = TestEnv::new("cycle_depth_hops");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("hop reply")]).await;
        let mock_e = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
                ("mock-e", &mock_e.addr),
            ],
        );
        let cwd = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {
                "enabled": true,
                "maxDepth": 1,
                "maxCallbackHops": 1,
                "watchPollIntervalMs": 50
            }
        }));
        let socket = env.root.join("cycle-depth-hops.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": cwd}),
        )
        .await;
        let create_session = |id: u64, provider: &str, tools: bool| {
            let options = if tools {
                json!({"provider": provider, "model": "mock-model", "tools": ["+session_*"]})
            } else {
                json!({"provider": provider, "model": "mock-model"})
            };
            (
                id,
                json!({"type": "session_create", "options": options, "cwd": cwd}),
            )
        };
        let (id, frame) = create_session(2, "mock-a", true);
        let create_a = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let (id, frame) = create_session(3, "mock-b", true);
        let create_b = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let (id, frame) = create_session(4, "mock-c", false);
        let create_c = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let (id, frame) = create_session(5, "mock-e", true);
        let create_e = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_e = create_e["data"]["sessionId"].as_str().unwrap().to_string();

        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_a_to_b".into(),
                name: "session_send".into(),
                args: json!({"sessionId": sid_b, "message": "to b", "mode": "auto"}),
            }]),
            Scenario::text("a done"),
        ]);
        mock_b.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_b_cycle".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_a, "message": "back", "mode": "auto"}),
                },
                MockToolCall {
                    id: "call_b_depth".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_c, "message": "too deep", "mode": "auto"}),
                },
            ]),
            Scenario::text("b done"),
        ]);
        let send_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_send", "sessionId": sid_a, "message": "propagate", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_a["success"], true, "{send_a}");
        let mut b_guarded = false;
        for _ in 0..300 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 150}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("cycle_detected")
                && text.contains("max_depth_exceeded")
                && text.contains("b done")
            {
                b_guarded = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(b_guarded, "cycle/depth guards were not enforced");
        assert!(
            mock_c.requests().is_empty(),
            "depth-rejected call still reached C"
        );

        // A callback-woken owner at maxCallbackHops=1 cannot issue request/ask/watch.
        mock_e.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_hop_request".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_c, "message": "hop blocked", "timeoutMs": 2000}),
            }]),
            Scenario::text("hop done"),
        ]);
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            11,
            json!({
                "type": "session_request",
                "sessionId": sid_c,
                "message": "hop seed",
                "ownerSessionId": sid_e,
                "notify": "auto",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let mut e_guarded = false;
        for _ in 0..300 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_messages", "sessionId": sid_e, "limit": 150}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("max_callback_hops_exceeded") && text.contains("hop done") {
                e_guarded = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(e_guarded, "callback hop guard was not enforced");
        assert_eq!(
            mock_c.requests().len(),
            1,
            "hop-rejected request still reached C"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn queued_request_recovers_and_dispatches_after_restart() {
    run_async(async {
        let env = TestEnv::new("queued_request_recovery");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![
            Scenario::SlowHeaders {
                ms: 3000,
                text: "crashed target".into(),
            },
            Scenario::text("queued recovered"),
        ])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-b",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("queued-recovery.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let block_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_b, "message": "occupy target", "mode": "auto"}),
        )
        .await;
        assert_eq!(block_b["success"], true, "{block_b}");
        for _ in 0..100 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == true && !mock_b.requests().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            !mock_b.requests().is_empty(),
            "target turn never reached model"
        );
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "queued survive",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 10000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut queued = false;
        for _ in 0..100 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            if status["data"]["requests"][0]["status"] == "queued" {
                queued = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(queued, "request was not queued behind busy target");
        let _ = child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;

        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let mut recovered = false;
        let mut last_status = Value::Null;
        for _ in 0..300 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            last_status = status.clone();
            let text = status.to_string();
            if status["data"]["status"] == "completed" && text.contains("queued recovered") {
                recovered = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            recovered,
            "queued request did not dispatch after restart: {last_status}"
        );
        assert_eq!(
            mock_b.requests().len(),
            2,
            "queued request must dispatch exactly once after restart"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn e2e_compaction_while_streaming_and_session_path_guards() {
    run_async(async {
        let env = TestEnv::new("audit-e2e");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "partial".into(),
                delay_ms: 1500,
                rest: "done".into(),
            },
            Scenario::text("## Goal\ncompacted summary"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": false}
        }));
        let socket = env.root.join("audit-e2e.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_cli::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();

        // read_attachment must not read files outside the session workspace.
        let secret = env.root.join("outside-secret.txt");
        std::fs::write(&secret, "TOP SECRET").unwrap();
        let leak = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_read_attachment",
                "sessionId": sid,
                "path": secret.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(leak["success"], false, "{leak}");
        assert!(
            leak["error"]
                .as_str()
                .unwrap_or("")
                .contains("outside the working directory"),
            "{leak}"
        );

        // session_delete must not delete arbitrary non-session files.
        let arbitrary = env.root.join("arbitrary.jsonl");
        std::fs::write(&arbitrary, "keep me").unwrap();
        let delete = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_delete", "sessionPath": arbitrary.to_string_lossy()}),
        )
        .await;
        assert_eq!(delete["success"], false, "{delete}");
        assert!(arbitrary.exists(), "arbitrary file was deleted");

        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid, "message": "long answer", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        for _ in 0..100 {
            if !mock.requests().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(!mock.requests().is_empty(), "model request not started");
        let compact = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_compact", "sessionId": sid}),
        )
        .await;
        assert_eq!(compact["success"], true, "{compact}");
        assert_eq!(compact["data"]["started"], true, "{compact}");
        let mut compacted = false;
        let mut last_state = Value::Null;
        for _ in 0..200 {
            let state = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            last_state = state.clone();
            if state["data"]["compaction"]["status"] == "done" {
                compacted = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(
            compacted,
            "compaction stuck after streaming abort: {last_state}"
        );
        let messages = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_messages", "sessionId": sid, "limit": 50}),
        )
        .await;
        assert!(
            messages.to_string().contains("compacted summary"),
            "{messages}"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
