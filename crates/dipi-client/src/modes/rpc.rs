use super::*;
use crate::framing::{BoundedLineError, MAX_WIRE_FRAME_BYTES, read_bounded_line};

pub async fn run_rpc_mode(session: Arc<AgentSession>) -> i32 {
    session.set_events(EventBus::callback(Arc::new(|event: SessionEvent| {
        let _ = write_json_line(&event.to_json());
    })));
    use tokio::io::AsyncBufReadExt;
    let stdin = tokio::io::stdin();
    let mut reader = tokio::io::BufReader::new(stdin);
    let mut long_running: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    loop {
        let mut line_bytes = Vec::new();
        let n = match read_bounded_line(&mut reader, &mut line_bytes, MAX_WIRE_FRAME_BYTES).await {
            Ok(n) => n,
            Err(BoundedLineError::TooLarge { limit }) => {
                let response = response_error(
                    None,
                    "parse",
                    format!("Frame too large (limit {limit} bytes)"),
                );
                let _ = write_json_line(&response);
                loop {
                    let buf = match reader.fill_buf().await {
                        Ok(buf) => buf,
                        Err(e) => {
                            eprintln!("RPC stdin read error: {e}");
                            return 1;
                        }
                    };
                    if buf.is_empty() {
                        break;
                    }
                    if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                        reader.consume(pos + 1);
                        break;
                    }
                    let len = buf.len();
                    reader.consume(len);
                }
                continue;
            }
            Err(BoundedLineError::Io(e)) => {
                eprintln!("RPC stdin read error: {e}");
                return 1;
            }
        };
        if n == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&line_bytes).into_owned();
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let response =
                    response_error(None, "parse", format!("Failed to parse command: {e}"));
                let _ = write_json_line(&response);
                continue;
            }
        };
        let command_type = value
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if matches!(command_type.as_str(), "bash" | "get_mcp_prompt") {
            long_running.retain(|handle| !handle.is_finished());
            let session = session.clone();
            long_running.push(tokio::spawn(async move {
                let response = match dispatch_command(&session, value).await {
                    Ok(response) | Err(response) => response,
                };
                let _ = write_json_line(&response);
            }));
            continue;
        }
        match dispatch_command(&session, value).await {
            Ok(response) | Err(response) => {
                let _ = write_json_line(&response);
            }
        }
    }
    for handle in long_running {
        let _ = handle.await;
    }
    // Orderly shutdown: wait for active work to settle without interrupting it.
    session.wait_until_idle().await;
    0
}
