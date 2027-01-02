use super::common::*;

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
fn abort_retry_does_not_emit_duplicate_error_assistant_events() {
    run_async(async {
        let env = TestEnv::new("abort_retry_events");
        let mock = MockLlm::start(vec![Scenario::HttpError {
            status: 500,
            message: "retry me".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 2, "baseDelayMs": 1000, "maxAgentDelayMs": 2000}
        }));
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (resp, mut pending) = rpc
            .command("p1", json!({"type": "prompt", "message": "fail"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        let _ = wait_for_event(&mut rpc, &mut pending, "auto_retry_start").await;
        let (abort, mut events) = rpc.command("a1", json!({"type": "abort_retry"})).await;
        assert_eq!(abort["success"], true, "{abort}");
        events.extend(rpc.wait_until_settled().await);
        let assistant_starts = events
            .iter()
            .filter(|e| {
                e["type"] == "message_start"
                    && e.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
            })
            .count();
        assert_eq!(assistant_starts, 0, "{events:?}");
        let (messages, _) = rpc.command("m1", json!({"type": "get_messages"})).await;
        assert_eq!(
            messages["data"]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "assistant")
                .count(),
            1,
            "{messages}"
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn google_x_goog_api_key_header_auth_without_api_key_field_works() {
    run_async(async {
        let env = TestEnv::new("google_header_auth");
        let mock = MockLlm::start(vec![Scenario::text("google header reply")]).await;
        std::fs::write(
            env.agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "baseUrl": mock.addr,
                        "api": "google-generative-ai",
                        "headers": {"x-goog-api-key": "header-only-key"},
                        "models": [{
                            "id": "mock-model",
                            "name": "Mock Model",
                            "input": ["text", "image"],
                            "contextWindow": 128000,
                            "maxTokens": 8192
                        }]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Hi"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("google header reply"));
        let headers = mock.headers();
        assert_eq!(
            headers[0].get("x-goog-api-key").map(String::as_str),
            Some("header-only-key")
        );
    });
}

#[test]
fn header_only_auth_works_end_to_end() {
    run_async(async {
        let env = TestEnv::new("header_auth");
        let mock = MockLlm::start(vec![Scenario::text("header auth reply")]).await;
        env.default_settings();
        std::fs::write(
            env.agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "baseUrl": mock.addr,
                        "api": "openai-completions",
                        "headers": {"x-api-key": "header-only-secret"},
                        "models": [{
                            "id": "mock-model",
                            "name": "Mock Model",
                            "maxTokens": 1024
                        }]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let (code, stdout, stderr) = env.run_cli(&["-p", "hello"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("header auth reply"), "stdout: {stdout}");
        let headers = mock.headers();
        assert_eq!(headers.len(), 1);
        assert_eq!(
            headers[0].get("x-api-key").map(String::as_str),
            Some("header-only-secret"),
            "{:?}",
            headers[0]
        );
        assert!(
            !headers[0].contains_key("authorization"),
            "unexpected bearer header: {:?}",
            headers[0]
        );
    });
}

#[test]
fn auth_json_access_token_command_resolves_end_to_end() {
    run_async(async {
        let env = TestEnv::new("auth_access_token");
        let mock = MockLlm::start(vec![Scenario::text("token auth reply")]).await;
        env.default_settings();
        std::fs::write(
            env.agent_dir.join("access-token.txt"),
            "oauth-token-from-cmd\n",
        )
        .unwrap();
        let command = if cfg!(windows) {
            "!type access-token.txt"
        } else {
            "!cat access-token.txt"
        };
        std::fs::write(
            env.agent_dir.join("auth.json"),
            json!({"mock": {"access": command}}).to_string(),
        )
        .unwrap();
        std::fs::write(
            env.agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "baseUrl": mock.addr,
                        "api": "openai-completions",
                        "models": [{
                            "id": "mock-model",
                            "name": "Mock Model",
                            "maxTokens": 1024
                        }]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let (code, stdout, stderr) = env.run_cli(&["-p", "hello"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("token auth reply"), "stdout: {stdout}");
        let headers = mock.headers();
        assert_eq!(
            headers[0].get("authorization").map(String::as_str),
            Some("Bearer oauth-token-from-cmd"),
            "{:?}",
            headers[0]
        );
    });
}

#[test]
fn model_override_config_references_resolve_end_to_end() {
    run_async(async {
        let env = TestEnv::new("model_override_refs");
        let mock = MockLlm::start(vec![Scenario::text("override reply")]).await;
        env.default_settings();
        std::fs::write(env.agent_dir.join("base-url.txt"), &mock.addr).unwrap();
        std::fs::write(env.agent_dir.join("header.txt"), "override-secret").unwrap();
        let base_command = if cfg!(windows) {
            "!type base-url.txt"
        } else {
            "!cat base-url.txt"
        };
        let header_command = if cfg!(windows) {
            "!type header.txt"
        } else {
            "!cat header.txt"
        };
        std::fs::write(
            env.agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "baseUrl": "http://127.0.0.1:1",
                        "api": "openai-completions",
                        "apiKey": "test-key",
                        "models": [{
                            "id": "mock-model",
                            "name": "Mock Model",
                            "maxTokens": 1024
                        }],
                        "modelOverrides": {
                            "mock-model": {
                                "baseUrl": base_command,
                                "headers": {"x-override-header": header_command}
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let (code, stdout, stderr) = env.run_cli(&["-p", "hello"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("override reply"), "stdout: {stdout}");
        let headers = mock.headers();
        assert_eq!(
            headers[0].get("x-override-header").map(String::as_str),
            Some("override-secret"),
            "{:?}",
            headers[0]
        );
    });
}

#[test]
fn sampling_params_cannot_disable_streaming_end_to_end() {
    run_async(async {
        let env = TestEnv::new("sampling_params_safe");
        let mock = MockLlm::start(vec![Scenario::text("sampling safe reply")]).await;
        env.default_settings();
        std::fs::write(
            env.agent_dir.join("models.json"),
            json!({
                "providers": {
                    "mock": {
                        "baseUrl": mock.addr,
                        "api": "openai-completions",
                        "apiKey": "test-key",
                        "models": [{
                            "id": "mock-model",
                            "name": "Mock Model",
                            "maxTokens": 2048,
                            "samplingParams": {
                                "stream": false,
                                "model": "evil-model",
                                "messages": [],
                                "max_tokens": 1,
                                "temperature": 0.35
                            }
                        }]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let (code, stdout, stderr) = env.run_cli(&["-p", "hello"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("sampling safe reply"), "stdout: {stdout}");
        let requests = mock.requests();
        let body = &requests[0].1;
        assert_eq!(body["stream"], true, "{body}");
        assert_eq!(body["model"], "mock-model", "{body}");
        assert!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["role"] == "user" && m["content"] == "hello"),
            "{body}"
        );
        assert_eq!(body["max_tokens"], 2048, "{body}");
        assert_eq!(body["temperature"], 0.35, "{body}");
    });
}
