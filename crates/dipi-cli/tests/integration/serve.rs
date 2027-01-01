use super::common::*;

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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if let Ok(stream) = dipi_client::backend::connect_local(&socket_path).await {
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
        let stream2 = dipi_client::backend::connect_local(&socket_path)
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
        let second = dipi_client::backend::connect_local(&socket_path)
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

        let third = dipi_client::backend::connect_local(&socket_path)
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if let Ok(stream) = dipi_client::backend::connect_local(&socket_path).await {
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
        let second = dipi_client::backend::connect_local(&socket_path)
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if let Ok(s) = dipi_client::backend::connect_local(&socket_path).await {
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
            if dipi_client::backend::try_connect_local(&socket)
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
