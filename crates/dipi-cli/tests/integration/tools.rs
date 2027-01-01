use super::common::*;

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
fn read_empty_file_returns_empty_tool_result() {
    run_async(async {
        let env = TestEnv::new("read_empty");
        std::fs::write(env.cwd.join("empty.txt"), "").unwrap();
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_read_empty".into(),
                name: "read".into(),
                args: json!({"path": "empty.txt"}),
            }]),
            Scenario::text("Read empty file"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let (code, stdout, stderr) = env.run_cli(&["-p", "Read empty.txt"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Read empty file"));
        let requests = mock.requests();
        assert_eq!(requests.len(), 2);
        let messages = requests[1].1["messages"].as_array().unwrap();
        let tool_msg = messages.iter().find(|m| m["role"] == "tool").unwrap();
        let content = tool_msg["content"].as_str().unwrap_or("");
        assert!(!content.contains("beyond end of file"), "{content}");
        assert_eq!(content, "");
    });
}

#[test]
fn cd_and_write_in_one_tool_batch_use_new_cwd() {
    run_async(async {
        let env = TestEnv::new("cd_batch");
        std::fs::create_dir_all(env.cwd.join("sub")).unwrap();
        let mock = MockLlm::start(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_cd".into(),
                    name: "cd".into(),
                    args: json!({"path": "sub"}),
                },
                MockToolCall {
                    id: "call_write".into(),
                    name: "write".into(),
                    args: json!({"path": "note.txt", "content": "new cwd"}),
                },
            ]),
            Scenario::text("Done"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let (code, _stdout, stderr) = env.run_cli(&["-p", "Change directory and write"], None).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert_eq!(
            std::fs::read_to_string(env.cwd.join("sub/note.txt")).unwrap(),
            "new cwd"
        );
        assert!(!env.cwd.join("note.txt").exists());
    });
}

#[test]
fn reload_resources_refreshes_mid_session_system_prompt() {
    run_async(async {
        let env = TestEnv::new("reload_prompt");
        let mock = MockLlm::start(vec![
            Scenario::text("first"),
            Scenario::text("second"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (resp, _) = rpc
            .command("p1", json!({"type": "prompt", "message": "one"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        rpc.wait_until_settled().await;
        std::fs::write(env.cwd.join("AGENTS.md"), "MID-SESSION RELOAD RULES").unwrap();
        let (resp, _) = rpc
            .command("reload", json!({"type": "reload_resources"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        let (resp, _) = rpc
            .command("p2", json!({"type": "prompt", "message": "two"}))
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        rpc.wait_until_settled().await;
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 2);
        let system = reqs[1].1["messages"][0]["content"]
            .as_str()
            .unwrap_or("");
        assert!(system.contains("MID-SESSION RELOAD RULES"), "{system}");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}


#[test]
fn bash_rpc_does_not_misread_status_markers_in_output() {
    run_async(async {
        let env = TestEnv::new("bash_markers");
        let mock = MockLlm::start(vec![]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (resp, _) = rpc
            .command(
                "b1",
                json!({"type": "bash", "command": "echo Command aborted"}),
            )
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(resp["data"]["cancelled"], false, "{resp}");
        assert_eq!(resp["data"]["exitCode"], 0, "{resp}");
        assert!(
            resp["data"]["output"]
                .as_str()
                .unwrap_or("")
                .contains("Command aborted"),
            "{resp}"
        );
        let (resp, _) = rpc
            .command(
                "b2",
                json!({"type": "bash", "command": "echo Command exited with code 7"}),
            )
            .await;
        assert_eq!(resp["success"], true, "{resp}");
        assert_eq!(resp["data"]["exitCode"], 0, "{resp}");
        assert_eq!(resp["data"]["cancelled"], false, "{resp}");
        assert!(
            resp["data"]["output"]
                .as_str()
                .unwrap_or("")
                .contains("Command exited with code 7"),
            "{resp}"
        );
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}

#[test]
fn excluded_bash_output_does_not_inflate_context_usage() {
    run_async(async {
        let env = TestEnv::new("excluded_bash");
        let mock = MockLlm::start(vec![]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        let (before, _) = rpc
            .command("s0", json!({"type": "get_session_stats"}))
            .await;
        assert_eq!(before["success"], true, "{before}");
        let before_tokens = before["data"]["contextUsage"]["tokens"].as_u64().unwrap();
        let command = format!("echo {}", "x".repeat(3000));
        let (bash, _) = rpc
            .command(
                "b1",
                json!({"type": "bash", "command": command, "excludeFromContext": true}),
            )
            .await;
        assert_eq!(bash["success"], true, "{bash}");
        let (after, _) = rpc
            .command("s1", json!({"type": "get_session_stats"}))
            .await;
        let after_tokens = after["data"]["contextUsage"]["tokens"].as_u64().unwrap();
        assert_eq!(after_tokens, before_tokens, "{before} -> {after}");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}
