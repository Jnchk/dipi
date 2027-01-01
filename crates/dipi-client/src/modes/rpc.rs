use super::*;

pub async fn run_rpc_mode(session: Arc<AgentSession>) -> i32 {
    session.set_events(EventBus::callback(Arc::new(|event: SessionEvent| {
        let _ = write_json_line(&event.to_json());
    })));
    use tokio::io::AsyncBufReadExt;
    let stdin = tokio::io::stdin();
    let mut reader = tokio::io::BufReader::new(stdin);
    loop {
        let mut line = String::new();
        let n = match reader.read_line(&mut line).await {
            Ok(n) => n,
            Err(e) => {
                eprintln!("RPC stdin read error: {e}");
                return 1;
            }
        };
        if n == 0 {
            break;
        }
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
        match dispatch_command(&session, value).await {
            Ok(response) | Err(response) => {
                let _ = write_json_line(&response);
            }
        }
    }
    // Orderly shutdown: wait for active work to settle without interrupting it.
    session.wait_until_idle().await;
    0
}
