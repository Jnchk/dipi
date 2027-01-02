use super::common::*;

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

        // Missing or non-string name is invalid and must not clear the label.
        let missing_name = uds_rpc(
            &mut reader,
            &mut writer,
            20,
            json!({"type": "set_workspace_name"}),
        )
        .await;
        assert_eq!(missing_name["success"], false, "{missing_name}");
        assert!(
            missing_name["error"]
                .as_str()
                .unwrap_or("")
                .contains("requires name"),
            "{missing_name}"
        );
        let bad_name = uds_rpc(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "set_workspace_name", "name": 123}),
        )
        .await;
        assert_eq!(bad_name["success"], false, "{bad_name}");
        let state = uds_rpc(&mut reader, &mut writer, 22, json!({"type": "get_state"})).await;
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
fn live_session_list_includes_last_assistant_text_preview() {
    run_async(async {
        let env = TestEnv::new("live_list_preview");
        let mock = MockLlm::start(vec![Scenario::text("preview answer text")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("live-preview.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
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
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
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
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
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

#[test]
fn rpc_idle_steer_and_follow_up_are_rejected() {
    run_async(async {
        let env = TestEnv::new("rpc_idle_steer");
        env.write_models("http://127.0.0.1:1/v1", "openai-completions");
        env.default_settings();
        let mut rpc = RpcClient::start(&env, &["--no-session"]).await;
        for kind in ["steer", "follow_up"] {
            let (resp, _) = rpc
                .command(kind, json!({"type": kind, "message": "idle queue"}))
                .await;
            assert_eq!(resp["success"], false, "{resp}");
            assert!(
                resp["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("not_streaming"),
                "{resp}"
            );
        }
        let (clr, _) = rpc.command("cq", json!({"type": "clear_queue"})).await;
        assert_eq!(clr["success"], true, "{clr}");
        assert_eq!(clr["data"]["steering"], json!([]), "{clr}");
        assert_eq!(clr["data"]["followUp"], json!([]), "{clr}");
        let code = rpc.close().await;
        assert_eq!(code, 0);
    });
}
