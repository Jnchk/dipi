use super::common::*;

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

        let args = dipi_client::cli::CliArgs {
            provider: Some("mock".into()),
            model: Some("mock-model".into()),
            ..Default::default()
        };
        let bad = match dipi_client::backend::connect_remote_host_session(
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

        let init = dipi_client::backend::connect_remote_host_session(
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
        dipi_client::backend::start_local_serve_with_exe(
            std::path::Path::new(env!("CARGO_BIN_EXE_dipi")),
            &auto_socket,
            Some(&env.agent_dir),
        )
        .unwrap();
        assert!(
            dipi_client::backend::wait_for_local_serve(
                &auto_socket,
                std::time::Duration::from_secs(10)
            )
            .await,
            "auto-started serve did not become ready"
        );
        let stream = dipi_client::backend::connect_local(&auto_socket)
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
