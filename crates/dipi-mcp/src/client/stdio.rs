use super::types::*;
use super::*;

pub(crate) struct StdioTransport {
    pub(crate) child: Mutex<Child>,
    pub(crate) stdin: Arc<Mutex<ChildStdin>>,
    pub(crate) pid: Option<u32>,
    pub(crate) pending: PendingMap,
    pub(crate) closed: Arc<StdMutex<Option<String>>>,
    pub(crate) reader_task: tokio::task::JoinHandle<()>,
    pub(crate) reaped: std::sync::atomic::AtomicBool,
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

#[derive(Clone, Copy)]
pub(crate) enum Signal {
    Term,
    Kill,
}

pub(crate) fn kill_process_group(pid: u32, signal: Signal) {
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

pub(crate) fn parse_stdio_response(line: &str) -> Option<(u64, Result<Value, RpcFailure>)> {
    let value = serde_json::from_str::<Value>(line).ok()?;
    let error = value.get("error").filter(|e| !e.is_null());
    if value.get("method").is_some() || (value.get("result").is_none() && error.is_none()) {
        return None;
    }
    let id = value.get("id")?.as_u64()?;
    let outcome = if let Some(error) = error {
        Err(error_from_value(error))
    } else {
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    };
    Some((id, outcome))
}

pub(crate) fn spawn_stdio(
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
        loop {
            match dipi_ai::util::read_capped_line_async(&mut reader, MAX_STDIO_LINE_BYTES).await {
                Ok(None) => break,
                Ok(Some((bytes, actual_len, _))) => {
                    if actual_len > MAX_STDIO_LINE_BYTES || bytes.is_empty() {
                        continue;
                    }
                    let line = String::from_utf8_lossy(&bytes);
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let Some((id, outcome)) = parse_stdio_response(line) else {
                        continue;
                    };
                    let sender = pending_reader.lock().unwrap().remove(&id);
                    if let Some(tx) = sender {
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
        // Hold the pending lock while marking closed, then drain pending
        // requests. Request insertion re-checks `closed` under the same pending
        // lock, so no request can be inserted after teardown and wait forever.
        let mut pending = pending_reader.lock().unwrap();
        {
            let mut closed = closed_reader.lock().unwrap();
            if closed.is_none() {
                *closed = Some(reason.clone());
            }
        }
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(RpcFailure::Closed(reason.clone())));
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

#[cfg(test)]
mod response_parsing_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn server_initiated_requests_with_colliding_id_are_not_responses() {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"roots/list"}).to_string();
        assert!(parse_stdio_response(&request).is_none());
        let notification = json!({"jsonrpc":"2.0","method":"notifications/progress"}).to_string();
        assert!(parse_stdio_response(&notification).is_none());
        let response = json!({"jsonrpc":"2.0","id":1,"result":{"ok":true}}).to_string();
        let (id, outcome) = parse_stdio_response(&response).expect("valid response");
        assert_eq!(id, 1);
        assert_eq!(outcome.unwrap()["ok"], true);
        let error = json!({"jsonrpc":"2.0","id":2,"error":{"code":-1,"message":"bad"}}).to_string();
        let (id, outcome) = parse_stdio_response(&error).expect("error response");
        assert_eq!(id, 2);
        assert!(matches!(outcome, Err(RpcFailure::Server { .. })));
        let null_error =
            json!({"jsonrpc":"2.0","id":3,"result":{"ok":true},"error":null}).to_string();
        let (id, outcome) = parse_stdio_response(&null_error).expect("null error response");
        assert_eq!(id, 3);
        assert_eq!(outcome.unwrap()["ok"], true);
        let only_null_error = json!({"jsonrpc":"2.0","id":4,"error":null}).to_string();
        assert!(parse_stdio_response(&only_null_error).is_none());
    }
}
