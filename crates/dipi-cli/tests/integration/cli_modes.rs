use super::common::*;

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
fn empty_agent_dir_env_uses_default_home_agent_dir() {
    run_async(async {
        let env = TestEnv::new("empty_agent_dir_env");
        let home_agent = env.home.join(".dipi");
        std::fs::create_dir_all(&home_agent).unwrap();
        let models = json!({
            "providers": {
                "mock": {
                    "baseUrl": "http://127.0.0.1:1",
                    "api": "openai-completions",
                    "apiKey": "test-key",
                    "models": [{"id": "mock-model", "name": "Mock Model"}]
                }
            }
        });
        std::fs::write(home_agent.join("models.json"), models.to_string()).unwrap();
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"))
            .arg("--list-models")
            .current_dir(&env.cwd)
            .env("HOME", &env.home)
            .env("DIPI_AGENT_DIR", "")
            .env("DIPI_SESSION_DIR", "")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("mock/mock-model"), "{stdout}");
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

#[test]
fn doctor_reports_mcp_resolution_failures() {
    run_async(async {
        let env = TestEnv::new("doctor_mcp_resolve");
        env.write_models("http://127.0.0.1:1", "openai-completions");
        env.default_settings();
        std::fs::write(
            env.agent_dir.join("mcp.json"),
            r#"{"mcpServers":{"broken":{"command":"$DIPI_DOCTOR_MISSING_VAR"}}}"#,
        )
        .unwrap();
        let socket = env.root.join("missing.sock");
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_dipi"));
        cmd.arg("doctor")
            .arg("--agent-dir")
            .arg(&env.agent_dir)
            .arg("--socket")
            .arg(&socket)
            .env("HOME", &env.home)
            .env_remove("DIPI_AGENT_DIR")
            .env_remove("DIPI_SESSION_DIR")
            .env_remove("DIPI_DOCTOR_MISSING_VAR")
            .stdin(Stdio::null());
        let output = cmd.output().await.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{stdout}");
        assert!(stdout.contains("[fail] MCP:"), "{stdout}");
        assert!(stdout.contains("failed to resolve command"), "{stdout}");
    });
}

#[test]
fn rpc_steer_and_follow_up_enforce_pending_limit() {
    run_async(async {
        let env = TestEnv::new("rpc_pending_limit");
        let mock = MockLlm::start(vec![Scenario::SlowText {
            first: "first ".into(),
            delay_ms: 400,
            rest: "done".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut script = String::new();
        script.push_str("{\"id\":1,\"type\":\"prompt\",\"message\":\"start\"}\n");
        for i in 2..=7 {
            let kind = if i % 2 == 0 { "steer" } else { "follow_up" };
            script.push_str(&format!(
                "{{\"id\":{i},\"type\":\"{kind}\",\"message\":\"queued {i}\"}}\n"
            ));
        }
        let (code, stdout, stderr) = env.run_cli(&["--mode", "rpc"], Some(&script)).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        let responses: Vec<Value> = stdout
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["type"] == "response")
            .collect();
        let overflow = responses
            .iter()
            .find(|r| r["id"] == 7)
            .expect("overflow response");
        assert_eq!(overflow["success"], false, "{overflow}");
        assert!(
            overflow["error"]
                .as_str()
                .is_some_and(|e| e.contains("pending limit reached (max 5)")),
            "{overflow}"
        );
        for id in 2..=6 {
            let response = responses
                .iter()
                .find(|r| r["id"] == id)
                .unwrap_or_else(|| panic!("missing queued response {id}"));
            assert_eq!(response["success"], true, "{response}");
        }
        assert_eq!(mock.requests().len(), 6, "initial + 5 queued turns");
    });
}

#[test]
fn rpc_mode_processes_abort_bash_while_bash_is_running() {
    run_async(async {
        let env = TestEnv::new("rpc_abort_bash");
        env.write_models("http://127.0.0.1:1/v1", "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &[]).await;
        let started = std::time::Instant::now();
        rpc.send(json!({"id": 1, "type": "bash", "command": "sleep 10"}))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        rpc.send(json!({"id": 2, "type": "abort_bash"})).await;
        let mut abort_seen = false;
        let mut bash_response = None;
        for _ in 0..20 {
            let value = tokio::time::timeout(std::time::Duration::from_secs(2), rpc.recv())
                .await
                .expect("abort_bash response timed out");
            if value["type"] == "response" && value["id"] == 2 {
                assert_eq!(value["success"], true, "{value}");
                abort_seen = true;
            }
            if value["type"] == "response" && value["id"] == 1 {
                bash_response = Some(value);
            }
            if abort_seen && bash_response.is_some() {
                break;
            }
        }
        assert!(abort_seen, "abort_bash did not respond while bash ran");
        let bash = bash_response.expect("bash response missing");
        assert_eq!(bash["data"]["cancelled"], true, "{bash}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "bash was not aborted promptly: {:?}",
            started.elapsed()
        );
        drop(rpc.stdin);
        let _ = rpc.child.wait().await;
    });
}

#[test]
fn rpc_mode_rejects_oversized_frame_and_continues() {
    run_async(async {
        let env = TestEnv::new("rpc_oversized_frame");
        env.write_models("http://127.0.0.1:1/v1", "openai-completions");
        env.default_settings();
        let huge = format!(
            "{{\"id\":1,\"type\":\"get_state\",\"pad\":\"{}\"}}\n",
            "x".repeat(dipi_client::framing::MAX_WIRE_FRAME_BYTES + 1024)
        );
        let mut script = huge;
        script.push_str("{\"id\":2,\"type\":\"get_state\"}\n");
        let (code, stdout, stderr) = env.run_cli(&["--mode", "rpc"], Some(&script)).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        let responses: Vec<Value> = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|v| v["type"] == "response")
            .collect();
        assert!(
            responses.iter().any(|v| v["id"].is_null()
                && v["success"] == false
                && v["error"]
                    .as_str()
                    .is_some_and(|e| e.contains("Frame too large"))),
            "{responses:?}"
        );
        assert!(
            responses
                .iter()
                .any(|v| v["id"] == 2 && v["success"] == true),
            "{responses:?}"
        );
    });
}

#[test]
fn multi_message_print_and_json_report_earlier_failure() {
    run_async(async {
        let env = TestEnv::new("multi_failure");
        env.default_settings();
        let mock = MockLlm::start(vec![
            Scenario::HttpError {
                status: 400,
                message: "bad first prompt".into(),
            },
            Scenario::text("second ok"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        let (code, stdout, stderr) = env
            .run_cli(&["-p", "first prompt", "second prompt"], None)
            .await;
        assert_eq!(code, 1, "stdout: {stdout} stderr: {stderr}");
        assert!(stderr.contains("bad first prompt"), "{stderr}");

        let mock_json = MockLlm::start(vec![
            Scenario::HttpError {
                status: 400,
                message: "bad json prompt".into(),
            },
            Scenario::text("json second ok"),
        ])
        .await;
        env.write_models(&mock_json.addr, "openai-completions");
        let (code, _stdout, _stderr) = env
            .run_cli(&["--mode", "json", "first prompt", "second prompt"], None)
            .await;
        assert_eq!(code, 1);
    });
}
