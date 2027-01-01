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

pub(crate) async fn read_stdio_line<R>(reader: &mut R, line: &mut Vec<u8>) -> std::io::Result<bool>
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
