#![cfg(unix)]

use super::common::*;

#[cfg(unix)]
#[test]
fn serve_v2_targeted_protocol_and_default_tools_off() {
    run_async(async {
        let env = TestEnv::new("serve_v2_protocol");
        let mock = MockLlm::start(vec![Scenario::text("v2 reply")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("v2.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);

        // Legacy attach-style commands must not exist on the v2 server.
        for legacy in [
            json!({"type": "get_state"}),
            json!({"type": "create_session", "options": {}}),
            json!({"type": "list_sessions"}),
            json!({"type": "prompt", "message": "x"}),
        ] {
            let resp = uds_rpc_raw(&mut reader, &mut writer, 1, legacy.clone()).await;
            assert_eq!(resp["success"], false, "{resp}");
            assert!(
                resp["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Unknown command"),
                "{resp}"
            );
        }
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "init_client",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
        let list_empty =
            uds_rpc_raw(&mut reader, &mut writer, 3, json!({"type": "session_list"})).await;
        assert_eq!(list_empty["success"], true, "{list_empty}");
        assert_eq!(list_empty["data"]["sessions"].as_array().unwrap().len(), 0);

        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        assert_eq!(create["data"]["state"]["sessionId"], sid);

        let list = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_list", "liveOnly": true}),
        )
        .await;
        assert_eq!(list["success"], true, "{list}");
        let live = &list["data"]["sessions"][0];
        assert_eq!(live["sessionId"], sid);
        assert_eq!(live["live"], true);

        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(inspect["success"], true, "{inspect}");
        assert_eq!(inspect["data"]["live"], true);
        assert!(inspect["data"]["revision"].is_u64(), "{inspect}");
        assert!(inspect["data"]["sessionId"] == sid);

        // Explicit state machine: steer/follow_up reject an idle target.
        let steer = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "idle steer",
                "mode": "steer"
            }),
        )
        .await;
        assert_eq!(steer["success"], false, "{steer}");
        assert_eq!(steer["errorCode"], "not_streaming", "{steer}");
        let follow = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "idle follow",
                "mode": "follow_up"
            }),
        )
        .await;
        assert_eq!(follow["success"], false, "{follow}");
        assert_eq!(follow["errorCode"], "not_streaming", "{follow}");

        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "hello v2",
                "mode": "auto"
            }),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        assert_eq!(send["data"]["disposition"], "started");
        let mut saw_reply = false;
        for _ in 0..100 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                100,
                json!({"type": "session_messages", "sessionId": sid, "limit": 50}),
            )
            .await;
            if msgs.to_string().contains("v2 reply") {
                saw_reply = true;
                let state = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    101,
                    json!({"type": "session_inspect", "sessionId": sid}),
                )
                .await;
                if state["data"]["isStreaming"] == false {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(saw_reply, "model reply did not arrive");
        let abort = uds_rpc_raw(
            &mut reader,
            &mut writer,
            11,
            json!({"type": "session_abort", "sessionId": sid, "scope": "all"}),
        )
        .await;
        assert_eq!(abort["success"], true, "{abort}");
        assert_eq!(abort["data"]["accepted"], true);

        let queue = uds_rpc_raw(
            &mut reader,
            &mut writer,
            12,
            json!({"type": "session_queue", "sessionId": sid, "action": "clear", "kind": "all"}),
        )
        .await;
        assert_eq!(queue["success"], true, "{queue}");

        let open = uds_rpc_raw(
            &mut reader,
            &mut writer,
            13,
            json!({"type": "session_open", "sessionId": sid}),
        )
        .await;
        assert_eq!(open["success"], true, "{open}");
        let subscribe = uds_rpc_raw(
            &mut reader,
            &mut writer,
            14,
            json!({"type": "session_view_subscribe", "sessionId": sid}),
        )
        .await;
        assert_eq!(subscribe["success"], true, "{subscribe}");
        let snapshot = uds_rpc_raw(
            &mut reader,
            &mut writer,
            15,
            json!({"type": "session_view_request_snapshot", "sessionId": sid}),
        )
        .await;
        assert_eq!(snapshot["success"], true, "{snapshot}");

        // Non-viewed live session deletion removes the live entry and file.
        let create2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            16,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid2 = create2["data"]["sessionId"].as_str().unwrap().to_string();
        let file2 = create2["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        let delete2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            17,
            json!({"type": "session_delete", "sessionId": sid2}),
        )
        .await;
        assert_eq!(delete2["success"], true, "{delete2}");
        assert!(!std::path::Path::new(&file2).exists());
        let inspect_deleted = uds_rpc_raw(
            &mut reader,
            &mut writer,
            18,
            json!({"type": "session_inspect", "sessionId": sid2}),
        )
        .await;
        assert_eq!(inspect_deleted["success"], false, "{inspect_deleted}");
        assert_eq!(inspect_deleted["errorCode"], "session_not_found");

        // Deleting the currently viewed session is rejected until view is switched.
        let delete_viewed = uds_rpc_raw(
            &mut reader,
            &mut writer,
            19,
            json!({"type": "session_delete", "sessionId": sid}),
        )
        .await;
        assert_eq!(delete_viewed["success"], false, "{delete_viewed}");

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_request_auto_reply_explicit_reply_inbox_and_group_fifo() {
    run_async(async {
        let env = TestEnv::new("session_request_flow");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 2, "baseDelayMs": 20, "maxAgentDelayMs": 500}
        }));
        let socket = env.root.join("request.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-b",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create_b["success"], true, "{create_b}");
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create_a["success"], true, "{create_a}");
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();

        // Tool-driven auto-captured request: A calls session_request, B answers,
        // the result is delivered to A's inbox and wakes A without A reading B.
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_req_1".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_b, "message": "What is B?"}),
            }]),
            Scenario::text("A sent request"),
            Scenario::text("A woke from inbox"),
        ]);
        mock_b.set_scenarios(vec![Scenario::text("B captured answer")]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_send",
                "sessionId": sid_a,
                "message": "delegate to B",
                "mode": "auto"
            }),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");

        let mut inbox_id = String::new();
        let mut delivered = false;
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"].as_array().and_then(|a| a.first()) {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                delivered = msg["delivered"].as_bool().unwrap_or(false);
                if delivered && !inbox_id.is_empty() {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        if !(delivered && !inbox_id.is_empty()) {
            let a_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                299,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            let b_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                298,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
            )
            .await;
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                297,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            panic!(
                "request reply was not delivered\nA: {a_msgs}\nB: {b_msgs}\nINBOX: {inbox}\nA_REQ: {:?}\nB_REQ: {:?}",
                mock_a.requests(),
                mock_b.requests()
            );
        }
        let read = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_inbox_read", "inboxId": inbox_id}),
        )
        .await;
        assert_eq!(read["success"], true, "{read}");
        assert!(read.to_string().contains("B captured answer"), "{read}");
        let mut woke = false;
        let mut aw_messages = Value::Null;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            aw_messages = msgs.clone();
            if msgs.to_string().contains("A woke from inbox")
                && msgs.to_string().contains("B captured answer")
                && msgs.to_string().contains("[dipi inbox")
            {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke, "A was not woken with inbox result: {aw_messages}");
        let b_messages = uds_rpc_raw(
            &mut reader,
            &mut writer,
            203,
            json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
        )
        .await;
        assert!(
            b_messages.to_string().contains("dipi request"),
            "{b_messages}"
        );
        assert!(
            b_messages.to_string().contains("What is B?"),
            "{b_messages}"
        );
        assert!(
            aw_messages.to_string().contains("session_request"),
            "{aw_messages}"
        );

        // Users cannot impersonate a target session with session_reply.
        let forged_reply = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_reply", "requestId": "nope", "result": "x"}),
        )
        .await;
        assert_eq!(forged_reply["success"], false, "{forged_reply}");
        assert_eq!(forged_reply["errorCode"], "forbidden", "{forged_reply}");

        // Explicit structured session_reply wins over automatic capture.
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_req_2".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_b, "message": "Give structured result"}),
            }]),
            Scenario::text("A sent structured request"),
            Scenario::text("A got structured result"),
        ]);
        mock_b.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_reply_1".into(),
                name: "session_reply".into(),
                args: json!({
                    "requestId": "{{requestId}}",
                    "result": {"answer": "explicit ok"}
                }),
            }]),
            Scenario::text("B done after explicit reply"),
        ]);
        let send2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_send",
                "sessionId": sid_a,
                "message": "delegate structured",
                "mode": "auto"
            }),
        )
        .await;
        assert_eq!(send2["success"], true, "{send2}");
        let mut explicit_inbox = String::new();
        for _ in 0..250 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                210,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            for msg in inbox["data"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                let id = msg["inboxId"].as_str().unwrap_or("").to_string();
                if id != inbox_id && msg["delivered"].as_bool() == Some(true) {
                    let read = uds_rpc_raw(
                        &mut reader,
                        &mut writer,
                        211,
                        json!({"type": "session_inbox_read", "inboxId": id}),
                    )
                    .await;
                    if read.to_string().contains("explicit ok") {
                        explicit_inbox = id;
                        break;
                    }
                }
            }
            if !explicit_inbox.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        if explicit_inbox.is_empty() {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                291,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            let b_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                292,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
            )
            .await;
            let a_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                293,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            let b_text = b_msgs.to_string();
            let short_b: String = b_text
                .chars()
                .rev()
                .take(2500)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let a_text = a_msgs.to_string();
            let short_a: String = a_text
                .chars()
                .rev()
                .take(2500)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            panic!(
                "explicit reply never reached A inbox\nA_INBOX: {inbox}\nB_TAIL: {short_b}\nA_TAIL: {short_a}\nA_REQ_COUNT: {}\nB_REQ_COUNT: {}",
                mock_a.requests().len(),
                mock_b.requests().len()
            );
        }
        let b_msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            212,
            json!({"type": "session_messages", "sessionId": sid_b, "limit": 150}),
        )
        .await;
        assert!(b_msgs.to_string().contains("accepted"), "{b_msgs}");

        // Multi-target group any + FIFO ordering on one target via RPC.
        let create_c = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-c", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        mock_b.set_scenarios(vec![Scenario::text("from b any")]);
        mock_c.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 1200,
            text: "late c".into(),
        }]);
        let group_req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_request",
                "requests": [
                    {"sessionId": sid_b, "message": "any b"},
                    {"sessionId": sid_c, "message": "any c"}
                ],
                "mode": "any",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(group_req["success"], true, "{group_req}");
        let group_id = group_req["data"]["groupId"].as_str().unwrap().to_string();
        let mut any_done = false;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                220,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            if status["data"]["status"] == "completed" {
                any_done = true;
                assert_eq!(
                    status["data"]["requests"][0]["status"], "completed",
                    "{status}"
                );
                assert_eq!(
                    status["data"]["requests"][1]["status"], "cancelled",
                    "{status}"
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(any_done, "any group did not complete");

        mock_b.set_scenarios(vec![
            Scenario::SlowHeaders {
                ms: 200,
                text: "first fifo".into(),
            },
            Scenario::text("second fifo"),
        ]);
        let req1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_request", "sessionId": sid_b, "message": "first fifo request"}),
        )
        .await;
        let req2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_request", "sessionId": sid_b, "message": "second fifo request"}),
        )
        .await;
        let g1 = req1["data"]["groupId"].as_str().unwrap().to_string();
        let g2 = req2["data"]["groupId"].as_str().unwrap().to_string();
        let mut done1 = false;
        let mut done2 = false;
        for _ in 0..250 {
            if !done1 {
                let s = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    230,
                    json!({"type": "session_request_status", "groupId": g1}),
                )
                .await;
                done1 = s["data"]["status"] == "completed";
            }
            if !done2 {
                let s = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    231,
                    json!({"type": "session_request_status", "groupId": g2}),
                )
                .await;
                done2 = s["data"]["status"] == "completed";
            }
            if done1 && done2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(done1 && done2, "FIFO requests did not both complete");
        let requests = mock_b.requests();
        let pos_first = requests
            .iter()
            .position(|(_, body)| body.to_string().contains("first fifo request"));
        let pos_second = requests
            .iter()
            .position(|(_, body)| body.to_string().contains("second fifo request"));
        assert!(pos_first.is_some() && pos_second.is_some(), "{requests:?}");
        assert!(
            pos_first.unwrap() < pos_second.unwrap(),
            "FIFO order violated: first={pos_first:?} second={pos_second:?}"
        );

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_watch_wait_ask_and_inbox_lifecycle() {
    run_async(async {
        let env = TestEnv::new("session_watch_wait_ask");
        let mock_a = MockLlm::start(vec![Scenario::text("watch woke")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 2, "baseDelayMs": 20, "maxAgentDelayMs": 500},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("watch.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let cwd_string = env.cwd.to_string_lossy().to_string();
        async fn create_session<R: AsyncBufRead + Unpin, W: tokio::io::AsyncWrite + Unpin>(
            reader: &mut R,
            writer: &mut W,
            id: u64,
            provider: &str,
            cwd: &str,
        ) -> String {
            let resp = uds_rpc_raw(
                reader,
                writer,
                id,
                json!({
                    "type": "session_create",
                    "options": {"provider": provider, "model": "mock-model"},
                    "cwd": cwd,
                }),
            )
            .await;
            assert_eq!(resp["success"], true, "{resp}");
            resp["data"]["sessionId"].as_str().unwrap().to_string()
        }
        let sid_a = create_session(&mut reader, &mut writer, 2, "mock-a", &cwd_string).await;
        let sid_b = create_session(&mut reader, &mut writer, 3, "mock-b", &cwd_string).await;
        let sid_c = create_session(&mut reader, &mut writer, 4, "mock-c", &cwd_string).await;

        // Async watch completion notifies A and wakes its model turn.
        mock_b.set_scenarios(vec![Scenario::SlowText {
            first: "partial".into(),
            delay_ms: 350,
            rest: " done".into(),
        }]);
        let send_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_b, "message": "watch turn", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_b["success"], true, "{send_b}");
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "auto",
                "notifySessionId": sid_a
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let mut watch_inbox = String::new();
        for _ in 0..250 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["kind"] == "watch_notice"))
                && msg["delivered"] == true
            {
                watch_inbox = msg["inboxId"].as_str().unwrap_or("").to_string();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(!watch_inbox.is_empty(), "watch notice not delivered to A");
        let mut woke = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            if msgs.to_string().contains("watch woke") && msgs.to_string().contains(&watch_inbox) {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke, "A did not wake from watch notification");
        let watch_list = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({"type": "session_watch_list", "ownerSessionId": sid_a}),
        )
        .await;
        assert_eq!(watch_list["success"], true, "{watch_list}");
        let summary = watch_list["data"]["watches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["watchId"] == watch_id.as_str())
            .cloned()
            .expect("watch summary");
        assert_eq!(summary["status"], "satisfied", "{summary}");

        // Watch treats user abort as targetAborted (single target fail-fast).
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 2000,
            text: "never arrives".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({"type": "session_send", "sessionId": sid_b, "message": "abort watch", "mode": "auto"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                209,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == true {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let watch_abort = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(watch_abort["data"]["status"], "pending", "{watch_abort}");
        let watch_abort_id = watch_abort["data"]["watchId"].as_str().unwrap().to_string();
        let abort = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        assert_eq!(abort["success"], true, "{abort}");
        let mut aborted_status = String::new();
        for _ in 0..250 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                210,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_abort_id.as_str()))
            {
                aborted_status = w["status"].as_str().unwrap_or("").to_string();
                if aborted_status != "pending" {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(aborted_status, "targetAborted");

        // Watch timeout produces a timedOut result without aborting targets.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 700,
            text: "watch timeout target".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2151,
            json!({"type": "session_send", "sessionId": sid_b, "message": "timeout watch turn", "mode": "auto"}),
        )
        .await;
        let watch_timeout = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2152,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 120,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(
            watch_timeout["data"]["status"], "pending",
            "{watch_timeout}"
        );
        let watch_timeout_id = watch_timeout["data"]["watchId"]
            .as_str()
            .unwrap()
            .to_string();
        let mut timed_out = false;
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                2153,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_timeout_id.as_str()))
                && w["status"] == "timedOut"
            {
                timed_out = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(timed_out, "watch did not time out");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2154,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;

        // Synchronous multi-target wait: all targets settle.
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                211,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        mock_b.set_scenarios(vec![Scenario::SlowText {
            first: "b".into(),
            delay_ms: 220,
            rest: " wait".into(),
        }]);
        mock_c.set_scenarios(vec![Scenario::SlowText {
            first: "c".into(),
            delay_ms: 120,
            rest: " wait".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            11,
            json!({"type": "session_send", "sessionId": sid_b, "message": "wait b", "mode": "auto"}),
        )
        .await;
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            12,
            json!({"type": "session_send", "sessionId": sid_c, "message": "wait c", "mode": "auto"}),
        )
        .await;
        let wait = uds_rpc_raw(
            &mut reader,
            &mut writer,
            13,
            json!({
                "type": "session_wait",
                "targets": [sid_b, sid_c],
                "mode": "all",
                "until": "idle",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(wait["success"], true, "{wait}");
        assert_eq!(wait["data"]["status"], "satisfied", "{wait}");
        assert_eq!(wait["data"]["satisfiedCount"], 2, "{wait}");
        for t in wait["data"]["targets"].as_array().unwrap() {
            assert_eq!(t["status"], "satisfied", "{wait}");
        }

        // Multi-target wait with user abort: continue default -> partialFailure.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 900,
            text: "never".into(),
        }]);
        mock_c.set_scenarios(vec![Scenario::SlowText {
            first: "c".into(),
            delay_ms: 350,
            rest: " finished".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            14,
            json!({"type": "session_send", "sessionId": sid_b, "message": "wait abort b", "mode": "auto"}),
        )
        .await;
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            15,
            json!({"type": "session_send", "sessionId": sid_c, "message": "wait abort c", "mode": "auto"}),
        )
        .await;
        for sid in [&sid_b, &sid_c] {
            for _ in 0..200 {
                let st = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    216,
                    json!({"type": "session_inspect", "sessionId": sid}),
                )
                .await;
                if st["data"]["isStreaming"] == true {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        let stream_abort = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut abort_reader, mut abort_writer) = split_local(stream_abort);
        let _ = uds_rpc_raw(
            &mut abort_reader,
            &mut abort_writer,
            160,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": cwd_string,
            }),
        )
        .await;
        let abort_sid = sid_b.clone();
        let abort_task = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            let resp = uds_rpc_raw(
                &mut abort_reader,
                &mut abort_writer,
                16,
                json!({"type": "session_abort", "sessionId": abort_sid, "scope": "all"}),
            )
            .await;
            assert_eq!(resp["success"], true, "{resp}");
        });
        let wait_partial = uds_rpc_raw(
            &mut reader,
            &mut writer,
            17,
            json!({
                "type": "session_wait",
                "targets": [sid_b, sid_c],
                "mode": "all",
                "until": "idle",
                "timeoutMs": 5000
            }),
        )
        .await;
        abort_task.await.unwrap();
        assert_eq!(wait_partial["success"], true, "{wait_partial}");
        assert_eq!(
            wait_partial["data"]["status"], "partialFailure",
            "{wait_partial}"
        );
        let failed = wait_partial["data"]["failedTargets"].as_array().unwrap();
        assert!(
            failed
                .iter()
                .any(|f| f["sessionId"] == sid_b.as_str() && f["status"] == "targetAborted"),
            "{wait_partial}"
        );

        // session_ask: completed synchronous short Q&A.
        for sid in [&sid_b, &sid_c] {
            for _ in 0..200 {
                let st = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    212,
                    json!({"type": "session_inspect", "sessionId": sid}),
                )
                .await;
                if st["data"]["isStreaming"] == false {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }
        mock_b.set_scenarios(vec![Scenario::text("ask answer")]);
        let ask = uds_rpc_raw(
            &mut reader,
            &mut writer,
            18,
            json!({"type": "session_ask", "sessionId": sid_b, "message": "quick question", "timeoutMs": 5000}),
        )
        .await;
        assert_eq!(ask["success"], true, "{ask}");
        assert_eq!(ask["data"]["status"], "completed", "{ask}");
        assert_eq!(ask["data"]["timedOut"], false, "{ask}");
        assert!(
            ask["data"]["lastAssistantText"]
                .as_str()
                .unwrap_or("")
                .contains("ask answer"),
            "{ask}"
        );

        // session_ask rejects a busy target instead of queueing.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 600,
            text: "busy result".into(),
        }]);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            19,
            json!({"type": "session_send", "sessionId": sid_b, "message": "make busy", "mode": "auto"}),
        )
        .await;
        let busy = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({"type": "session_ask", "sessionId": sid_b, "message": "are you busy", "timeoutMs": 5000}),
        )
        .await;
        assert_eq!(busy["success"], false, "{busy}");
        assert_eq!(busy["errorCode"], "already_streaming", "{busy}");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                213,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // session_ask timeout returns timedOut and does not abort the target.
        mock_b.set_scenarios(vec![Scenario::SlowHeaders {
            ms: 700,
            text: "slow ask answer".into(),
        }]);
        let ask_timeout = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_ask", "sessionId": sid_b, "message": "slow question", "timeoutMs": 100}),
        )
        .await;
        assert_eq!(ask_timeout["success"], true, "{ask_timeout}");
        assert_eq!(ask_timeout["data"]["status"], "timedOut", "{ask_timeout}");
        assert_eq!(ask_timeout["data"]["timedOut"], true, "{ask_timeout}");
        let still_running = uds_rpc_raw(
            &mut reader,
            &mut writer,
            214,
            json!({"type": "session_inspect", "sessionId": sid_b}),
        )
        .await;
        assert_eq!(
            still_running["data"]["isStreaming"], true,
            "{still_running}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            23,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                215,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // notify:none writes a durable unread inbox entry without waking A.
        mock_b.set_scenarios(vec![Scenario::text("silent answer")]);
        let silent_req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            24,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "silent question",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(silent_req["success"], true, "{silent_req}");
        let silent_group = silent_req["data"]["groupId"].as_str().unwrap().to_string();
        let mut silent_done = false;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                220,
                json!({"type": "session_request_status", "groupId": silent_group}),
            )
            .await;
            if status["data"]["status"] == "completed" {
                silent_done = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(silent_done, "silent request did not complete");
        let mut silent_inbox = String::new();
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                221,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["groupId"] == silent_group.as_str()))
            {
                silent_inbox = msg["inboxId"].as_str().unwrap_or("").to_string();
                assert_eq!(msg["delivered"], false, "{inbox}");
                assert_eq!(msg["unread"], true, "{inbox}");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(!silent_inbox.is_empty(), "notify none inbox entry missing");
        let a_msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            222,
            json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
        )
        .await;
        assert!(
            !a_msgs.to_string().contains(&silent_inbox),
            "notify:none must not inject A: {a_msgs}"
        );
        let read_silent = uds_rpc_raw(
            &mut reader,
            &mut writer,
            25,
            json!({"type": "session_inbox_read", "inboxId": silent_inbox}),
        )
        .await;
        assert!(
            read_silent.to_string().contains("silent answer"),
            "{read_silent}"
        );
        let ack = uds_rpc_raw(
            &mut reader,
            &mut writer,
            26,
            json!({"type": "session_inbox_ack", "inboxId": silent_inbox}),
        )
        .await;
        assert_eq!(ack["data"]["acked"], true, "{ack}");
        let unread = uds_rpc_raw(
            &mut reader,
            &mut writer,
            27,
            json!({"type": "session_inbox_list", "ownerSessionId": sid_a, "unreadOnly": true}),
        )
        .await;
        assert!(
            !unread["data"]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["inboxId"] == silent_inbox.as_str()),
            "{unread}"
        );

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_control_store_recovery_marks_active_request_and_replays_inbox_once() {
    run_async(async {
        let env = TestEnv::new("session_control_recovery");
        let mock_a = MockLlm::start(vec![Scenario::text("after restart")]).await;
        let mock_b = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 3000,
            text: "late reply".into(),
        }])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("recovery.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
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
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "recover active request",
                "ownerSessionId": sid_a,
                "notify": "auto",
                "timeoutMs": 10000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut active = false;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            if status["data"]["requests"][0]["status"] == "active" {
                active = true;
                // Give the dispatcher a moment to persist prompt_written.
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(active, "request never became active");

        // Simulate a serve crash while the request turn is still in flight.
        let _ = child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;

        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let recovered_status = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_request_status", "groupId": group_id}),
        )
        .await;
        assert_eq!(recovered_status["success"], true, "{recovered_status}");
        assert_eq!(
            recovered_status["data"]["status"], "failed",
            "{recovered_status}"
        );
        assert_eq!(
            recovered_status["data"]["requests"][0]["error"], "server_restarted",
            "{recovered_status}"
        );

        // Opening the owner session delivers the durable reply exactly once.
        let open_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_open", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(open_a["success"], true, "{open_a}");
        let mut inbox_id = String::new();
        let mut inbox_read = Value::Null;
        for _ in 0..250 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                210,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["groupId"] == group_id.as_str()))
                && msg["delivered"] == true
            {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                if !inbox_id.is_empty() {
                    inbox_read = uds_rpc_raw(
                        &mut reader,
                        &mut writer,
                        211,
                        json!({"type": "session_inbox_read", "inboxId": inbox_id}),
                    )
                    .await;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(
            !inbox_id.is_empty(),
            "recovered reply was not delivered after open"
        );
        assert!(
            inbox_read.to_string().contains("server_restarted"),
            "{inbox_read}"
        );
        let marker = format!("[dipi inbox {inbox_id}]");
        let count_marker = |messages: &Value| -> usize {
            messages["data"]["messages"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter(|m| {
                            m["role"] == "user"
                                && m["content"].as_str().is_some_and(|c| c.contains(&marker))
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        let mut first_count = 0usize;
        let mut woke = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                212,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            first_count = count_marker(&msgs);
            if first_count > 0 && msgs.to_string().contains("after restart") {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke && first_count == 1, "owner wake count: {first_count}");

        // A second restart/reopen must not replay an already delivered inbox entry.
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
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
        let open_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_open", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(open_a["success"], true, "{open_a}");
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
        )
        .await;
        assert_eq!(
            count_marker(&msgs),
            1,
            "inbox message was re-injected after restart: {msgs}"
        );

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_watch_recovers_and_notifies_after_restart() {
    run_async(async {
        let env = TestEnv::new("session_watch_recovery");
        let mock_a = MockLlm::start(vec![Scenario::text("watch recovered")]).await;
        let mock_b = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 2500,
            text: "late watch".into(),
        }])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("watch-recovery.sock");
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
        let send_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_b, "message": "watch target", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_b["success"], true, "{send_b}");
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "idle",
                "timeoutMs": 10000,
                "notify": "auto",
                "notifySessionId": sid_a
            }),
        )
        .await;
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();

        let _ = child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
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
        let open_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_open", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(open_a["success"], true, "{open_a}");
        let mut satisfied = false;
        let mut delivered = false;
        for _ in 0..300 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_watch_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
                && w["status"] == "satisfied"
            {
                satisfied = true;
            }
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(m) = inbox["data"]["messages"]
                .as_array()
                .and_then(|a| a.iter().find(|m| m["kind"] == "watch_notice"))
                && m["delivered"] == true
            {
                delivered = true;
            }
            if satisfied && delivered {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(satisfied, "recovered watch was not satisfied");
        assert!(delivered, "recovered watch notice was not delivered");
        let mut woke = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            if msgs.to_string().contains("watch recovered")
                && msgs.to_string().contains("[dipi inbox")
            {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(woke, "owner did not wake from recovered watch");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_tool_policy_allows_list_and_denies_disallowed_action() {
    run_async(async {
        let env = TestEnv::new("session_policy");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        let cwd_string = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {
                "enabled": true,
                "allowedActions": ["list"],
                "allowedTargets": [format!("cwd:{cwd_string}")]
            }
        }));
        let socket = env.root.join("policy.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": cwd_string.clone()}),
        )
        .await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": cwd_string.clone(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": cwd_string.clone(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_list_1".into(),
                    name: "session_list".into(),
                    args: json!({}),
                },
                MockToolCall {
                    id: "call_send_denied".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_b, "message": "blocked", "mode": "auto"}),
                },
            ]),
            Scenario::text("policy done"),
        ]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_a, "message": "check policy", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut checked = false;
        for _ in 0..250 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("policy done")
                && text.contains("session_list")
                && text.contains("not allowed")
                && text.contains(&sid_b)
            {
                checked = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        if !checked {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                299,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            let text = msgs.to_string();
            let short: String = text
                .chars()
                .rev()
                .take(3000)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            panic!("policy outcome not visible in A transcript; B={sid_b}; tail={short}");
        }
        assert!(
            mock_b.requests().is_empty(),
            "denied session_send still reached target B"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_request_acl_distinguishes_requester_from_owner() {
    run_async(async {
        let env = TestEnv::new("session_request_acl");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("owner trap answer")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("acl.sock");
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
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();

        // User-created request delivered to A's inbox: A is owner, not requester.
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "owner trap",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let request_id = req["data"]["requests"][0]["requestId"]
            .as_str()
            .unwrap()
            .to_string();
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();

        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_status_forbidden".into(),
                    name: "session_request_status".into(),
                    args: json!({"requestId": request_id}),
                },
                MockToolCall {
                    id: "call_cancel_forbidden".into(),
                    name: "session_request_cancel".into(),
                    args: json!({"groupId": group_id}),
                },
            ]),
            Scenario::text("acl checked"),
        ]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "audit acl", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut verified = false;
        for _ in 0..250 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("acl checked")
                && text.contains("session_request_status")
                && text.contains("session_request_cancel")
                && text
                    .matches("Request group belongs to another session")
                    .count()
                    >= 1
            {
                verified = !text.contains("\"isError\":false")
                    || text.contains("belongs to another session");
                if text.contains("acl checked") {
                    verified = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(
            verified,
            "Agent owner was able to inspect/cancel a User request"
        );
        // User RPC can still query the same request/group.
        let status = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_request_status", "groupId": group_id}),
        )
        .await;
        assert_eq!(status["success"], true, "{status}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_create_merges_partial_options_with_launch_defaults() {
    run_async(async {
        let env = TestEnv::new("session_create_merge");
        let mock = MockLlm::start(vec![Scenario::text("merge reply")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("merge.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {
                    "provider": "mock",
                    "model": "mock-model",
                    "tools": ["read"],
                    "no_mcp": true,
                    "no_approve": true
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
        // Mirrors TUI /new payload: partial options only override model/thinking.
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model", "thinking": "off"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "merge test", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut verified = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid, "limit": 20}),
            )
            .await;
            if msgs.to_string().contains("merge reply") {
                let text = msgs.to_string();
                assert!(text.contains("- read:"), "{msgs}");
                assert!(
                    !text.contains("- bash:"),
                    "launch tools option was lost: {msgs}"
                );
                verified = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(verified, "merged session never replied");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn early_system_prompt_failure_marks_request_and_watch_as_target_error() {
    use std::os::unix::fs::PermissionsExt;
    run_async(async {
        let env = TestEnv::new("early_system_failure");
        let mock = MockLlm::start(vec![Scenario::text("unused")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("failure.sock");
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
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let file = create["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        // Make the fresh session file read-only so writing the initial system
        // message fails before any model request is made.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();

        let base = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        let base_revision = base["data"]["revision"].as_u64().unwrap_or(0);
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_watch",
                "targets": [{"sessionId": sid, "sinceRevision": base_revision}],
                "until": "revision_changed",
                "timeoutMs": 5000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid,
                "message": "trigger early failure",
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut group_status = Value::Null;
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            group_status = status["data"].clone();
            if status["data"]["status"] != "pending" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(group_status["status"], "failed", "{group_status}");
        assert_eq!(
            group_status["requests"][0]["status"], "error",
            "{group_status}"
        );
        assert!(
            group_status["requests"][0]["error"]
                .as_str()
                .is_some_and(|e| !e.is_empty()),
            "early failure produced no error: {group_status}"
        );
        // The same early failure must wake watch with targetError (not idle).
        let mut watch_status = String::new();
        let mut watch_result_status = String::new();
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
            {
                watch_status = w["status"].as_str().unwrap_or("").to_string();
                if watch_status != "pending" {
                    watch_result_status = w["resultSummary"]["status"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert_eq!(watch_status, "targetError", "{watch_status}");
        assert_eq!(watch_result_status, "targetError", "{watch_result_status}");
        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644));
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_queue_limit_is_enforced_with_structured_items() {
    run_async(async {
        let env = TestEnv::new("session_queue_limit");
        let mock = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 600,
            text: "slow queue target".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("queue-limit.sock");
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
        let start = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "slow start", "mode": "auto"}),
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
                    "sessionId": sid,
                    "message": format!("steer {i}"),
                    "mode": "steer"
                }),
            )
            .await;
            assert_eq!(steer["success"], true, "{steer}");
            assert_eq!(steer["data"]["disposition"], "steered", "{steer}");
        }
        let overflow = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "steer overflow",
                "mode": "steer"
            }),
        )
        .await;
        assert_eq!(overflow["success"], false, "{overflow}");
        assert_eq!(overflow["errorCode"], "queue_full", "{overflow}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        let items = inspect["data"]["steeringItems"].as_array().unwrap();
        assert_eq!(items.len(), 5, "{inspect}");
        assert!(
            items
                .iter()
                .all(|i| i["id"].as_str().is_some_and(|id| !id.is_empty())),
            "{inspect}"
        );
        assert_eq!(
            inspect["data"]["followUpItems"].as_array().unwrap().len(),
            0
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_abort", "sessionId": sid, "scope": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_delete_rejects_viewed_session_prefix() {
    run_async(async {
        let env = TestEnv::new("delete_viewed_prefix");
        let mock = MockLlm::start(vec![Scenario::text("unused")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("delete-prefix.sock");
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
        let sub = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_view_subscribe", "sessionId": sid}),
        )
        .await;
        assert_eq!(sub["success"], true, "{sub}");
        let prefix = sid.chars().take(13).collect::<String>();
        assert_ne!(prefix, sid);
        let denied = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_delete", "sessionId": prefix}),
        )
        .await;
        assert_eq!(denied["success"], false, "{denied}");
        assert_eq!(denied["errorCode"], "invalid_argument", "{denied}");
        let file = create["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        let rel_to_root = std::path::Path::new(&file).strip_prefix(&env.root).unwrap();
        let relative_from_cwd = std::path::Path::new("../").join(rel_to_root);
        let denied_relative = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_delete",
                "sessionId": "",
                "sessionPath": relative_from_cwd.to_string_lossy()
            }),
        )
        .await;
        assert_eq!(denied_relative["success"], false, "{denied_relative}");
        assert_eq!(
            denied_relative["errorCode"], "invalid_argument",
            "{denied_relative}"
        );
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(inspect["success"], true, "{inspect}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_abort_scopes_distinguish_turn_and_compaction() {
    run_async(async {
        let env = TestEnv::new("abort_scopes");
        let mock = MockLlm::start(vec![
            // 1) slow turn for compaction-scope no-op check
            Scenario::SlowHeaders {
                ms: 900,
                text: "turn reply".into(),
            },
            // 2) slow compaction summary for turn-scope no-op check
            Scenario::SlowHeaders {
                ms: 1200,
                text: "## Goal\nscope summary".into(),
            },
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("abort-scopes.sock");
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
            json!({"type": "session_send", "sessionId": sid, "message": "slow turn", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        // Compaction scope must not cancel an active turn.
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_abort", "sessionId": sid, "scope": "compaction"}),
        )
        .await;
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(
            inspect["data"]["isStreaming"], true,
            "compaction abort cancelled turn: {inspect}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_abort", "sessionId": sid, "scope": "turn"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            if st["data"]["isStreaming"] == false && st["data"]["isCompacting"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Start slow compaction; turn-scope abort must leave it running.
        let compact = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({"type": "session_compact", "sessionId": sid}),
        )
        .await;
        assert_eq!(compact["success"], true, "{compact}");
        let mut compacting = false;
        for _ in 0..100 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            if st["data"]["isCompacting"] == true {
                compacting = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(compacting, "compaction did not start");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({"type": "session_abort", "sessionId": sid, "scope": "turn"}),
        )
        .await;
        let during = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(
            during["data"]["isCompacting"], true,
            "turn abort cancelled compaction: {during}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_abort", "sessionId": sid, "scope": "compaction"}),
        )
        .await;
        let mut cancelled = false;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            if st["data"]["isCompacting"] == false
                && st["data"]["compaction"]["status"] == "cancelled"
            {
                cancelled = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(cancelled, "compaction abort did not cancel compaction");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn inbox_ack_suppresses_pending_auto_delivery() {
    run_async(async {
        let env = TestEnv::new("inbox_ack_pending");
        let mock_a = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 3000,
            text: "unused".into(),
        }])
        .await;
        let mock_b = MockLlm::start(vec![Scenario::text("pending ack answer")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("inbox-ack.sock");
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
                    "message": format!("fill {i}"),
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
                "message": "ack me",
                "ownerSessionId": sid_a,
                "notify": "auto",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let mut inbox_id = String::new();
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
            )
            .await;
            if let Some(msg) = inbox["data"]["messages"].as_array().and_then(|a| a.first()) {
                inbox_id = msg["inboxId"].as_str().unwrap_or("").to_string();
                if !inbox_id.is_empty() && msg["delivered"] == false {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(!inbox_id.is_empty(), "pending inbox entry missing");
        // Give the delivery loop a chance to observe queue_full and mark pending_delivery.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let ack = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_inbox_ack", "inboxId": inbox_id}),
        )
        .await;
        assert_eq!(ack["data"]["acked"], true, "{ack}");
        // Clear pending steers and abort the slow owner turn so it becomes idle.
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_queue", "sessionId": sid_a, "action": "clear", "kind": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            23,
            json!({"type": "session_abort", "sessionId": sid_a, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inspect", "sessionId": sid_a}),
            )
            .await;
            if st["data"]["isStreaming"] == false && st["data"]["pendingMessageCount"] == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            202,
            json!({"type": "session_messages", "sessionId": sid_a, "limit": 100}),
        )
        .await;
        assert!(
            !msgs.to_string().contains(&inbox_id)
                && !msgs.to_string().contains("pending ack answer"),
            "acked pending inbox was injected: {msgs}"
        );
        let inbox = uds_rpc_raw(
            &mut reader,
            &mut writer,
            203,
            json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
        )
        .await;
        let msg = &inbox["data"]["messages"][0];
        assert_eq!(msg["acked"], true, "{inbox}");
        assert_eq!(msg["delivered"], false, "{inbox}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn inbox_bounds_large_results_and_sets_full_ref() {
    run_async(async {
        let env = TestEnv::new("inbox_bounds");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let long_answer = format!("LONG_START {} LONG_END", "x".repeat(600));
        let mock_b = MockLlm::start(vec![Scenario::text(&long_answer)]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {
                "maxInlineResultBytes": 64,
                "maxStoredResultBytes": 256
            }
        }));
        let socket = env.root.join("inbox-bounds.sock");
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
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "return long result",
                "ownerSessionId": sid_a,
                "notify": "none",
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
                assert_eq!(msg["truncated"], true, "{inbox}");
                assert!(
                    msg["preview"].as_str().unwrap_or("").len() < long_answer.len(),
                    "preview was not bounded: {inbox}"
                );
                if !inbox_id.is_empty() {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(!inbox_id.is_empty(), "bounded inbox message missing");
        let read = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_inbox_read", "inboxId": inbox_id}),
        )
        .await;
        assert_eq!(read["data"]["truncated"], true, "{read}");
        assert_eq!(
            read["data"]["fullRef"],
            format!("inbox:{inbox_id}"),
            "{read}"
        );
        let stored_result = read["data"]["result"].to_string();
        assert!(
            stored_result.len() < 1200,
            "stored result value was not bounded: {read}"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn watch_revision_changed_honors_since_message_count() {
    run_async(async {
        let env = TestEnv::new("watch_since_message_count");
        let mock = MockLlm::start(vec![
            Scenario::text("seed reply"),
            Scenario::text("second reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"watchPollIntervalMs": 40}
        }));
        let socket = env.root.join("since-count.sock");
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
            json!({"type": "session_send", "sessionId": sid, "message": "seed", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut count = 0u64;
        for _ in 0..200 {
            let inspect = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            count = inspect["data"]["messageCount"].as_u64().unwrap_or(0);
            if inspect["data"]["isStreaming"] == false && count > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(count > 0, "seed turn did not add messages");
        // Explicit earlier sinceMessageCount is already exceeded: immediate watch.
        let immediate = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_watch",
                "targets": [{"sessionId": sid, "sinceMessageCount": count - 1}],
                "until": "revision_changed",
                "timeoutMs": 2000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(immediate["success"], true, "{immediate}");
        assert_eq!(immediate["data"]["status"], "satisfied", "{immediate}");

        // With a future sinceRevision, a new message still satisfies because
        // its message count moved past sinceMessageCount.
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_watch",
                "targets": [{
                    "sessionId": sid,
                    "sinceRevision": 9_999_999u64,
                    "sinceMessageCount": count
                }],
                "until": "revision_changed",
                "timeoutMs": 4000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let send2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_send", "sessionId": sid, "message": "second", "mode": "auto"}),
        )
        .await;
        assert_eq!(send2["success"], true, "{send2}");
        let mut satisfied = false;
        for _ in 0..200 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
            {
                if w["status"] == "satisfied" {
                    satisfied = true;
                    break;
                }
                assert_ne!(w["status"], "timedOut", "{w}");
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(satisfied, "watch did not satisfy via sinceMessageCount");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn non_live_session_delete_cleans_control_store_records() {
    run_async(async {
        let env = TestEnv::new("delete_nonlive_cleanup");
        let mock_a = MockLlm::start(vec![
            Scenario::text("request answer"),
            Scenario::SlowHeaders {
                ms: 4000,
                text: "slow target".into(),
            },
        ])
        .await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("nonlive-cleanup.sock");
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
        let file_b = create_b["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        // Inbox record owned by B.
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_a,
                "message": "answer me",
                "ownerSessionId": sid_b,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        for _ in 0..200 {
            let inbox = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inbox_list", "ownerSessionId": sid_b}),
            )
            .await;
            if !inbox["data"]["messages"]
                .as_array()
                .map(|a| a.is_empty())
                .unwrap_or(true)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Pending watch owned by B targeting A.
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "slow watch", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_watch",
                "targets": [sid_a],
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "none",
                "notifySessionId": sid_b
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();

        // Restart with A non-live as well; B is not loaded because nothing
        // targets B, so path deletion takes the non-live cleanup branch.
        let socket2 = env.root.join("nonlive-cleanup2.sock");
        let mut child = spawn_serve_v2(&env, &socket2).await;
        let stream = dipi_client::backend::connect_local(&socket2).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": env.cwd.to_string_lossy()}),
        )
        .await;
        let delete = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_delete", "sessionPath": file_b}),
        )
        .await;
        assert_eq!(delete["success"], true, "{delete}");
        assert!(!std::path::Path::new(&file_b).exists());
        let state_path = env.agent_dir.join("session-control/state.json");
        let state: Value = serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
        let inbox = state["inbox"].as_array().cloned().unwrap_or_default();
        assert!(
            inbox
                .iter()
                .all(|m| m["owner_session_id"].as_str() != Some(sid_b.as_str())),
            "deleted session inbox was not cleaned: {state}"
        );
        let watch = state["watches"][&watch_id].clone();
        assert_eq!(watch["status"], "cancelled", "{state}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_queue_clear_returns_bounded_message_items() {
    run_async(async {
        let env = TestEnv::new("queue_clear_items");
        let mock = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 1500,
            text: "slow clear target".into(),
        }])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {"maxInlineResultBytes": 128}
        }));
        let socket = env.root.join("queue-clear.sock");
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
        let start = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "start", "mode": "auto"}),
        )
        .await;
        assert_eq!(start["success"], true, "{start}");
        let long_text = format!("LONG_START {}", "x".repeat(1000));
        let steer = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid, "message": long_text, "mode": "steer"}),
        )
        .await;
        assert_eq!(steer["success"], true, "{steer}");
        let queue = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid, "message": "short queue", "mode": "follow_up"}),
        )
        .await;
        assert_eq!(queue["success"], true, "{queue}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        let steer_id = inspect["data"]["steeringItems"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let queue_id = inspect["data"]["followUpItems"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let clear = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({"type": "session_queue", "sessionId": sid, "action": "clear", "kind": "all"}),
        )
        .await;
        assert_eq!(clear["success"], true, "{clear}");
        let items = clear["data"]["cleared"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{clear}");
        let steer_item = items.iter().find(|i| i["id"] == steer_id.as_str()).unwrap();
        let queue_item = items.iter().find(|i| i["id"] == queue_id.as_str()).unwrap();
        assert_eq!(steer_item["kind"], "steer", "{clear}");
        assert_eq!(queue_item["kind"], "follow_up", "{clear}");
        assert!(
            queue_item["text"]
                .as_str()
                .unwrap()
                .ends_with("short queue"),
            "{clear}"
        );
        assert_eq!(queue_item["truncated"], false, "{clear}");
        assert!(steer_item["text"].as_str().unwrap().contains("LONG_START"));
        assert_eq!(steer_item["truncated"], true, "{clear}");
        assert!(
            steer_item["text"].as_str().unwrap().len() < long_text.len(),
            "cleared text was not bounded: {clear}"
        );
        let after = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(after["data"]["steeringItems"].as_array().unwrap().len(), 0);
        assert_eq!(after["data"]["followUpItems"].as_array().unwrap().len(), 0);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_abort", "sessionId": sid, "scope": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_tool_origins_include_source_tool_call_id() {
    run_async(async {
        let env = TestEnv::new("origin_source_tool_call");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("b ack")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("c ack")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        let cwd_string = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("origin.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": cwd_string}),
        )
        .await;
        let create = |provider: &str, tools: Option<Value>| {
            let options = match tools {
                Some(t) => json!({"provider": provider, "model": "mock-model", "tools": t}),
                None => json!({"provider": provider, "model": "mock-model"}),
            };
            json!({
                "type": "session_create",
                "options": options,
                "cwd": cwd_string,
            })
        };
        let create_b = uds_rpc_raw(&mut reader, &mut writer, 2, create("mock-b", None)).await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_c = uds_rpc_raw(&mut reader, &mut writer, 3, create("mock-c", None)).await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            create("mock-a", Some(json!(["+session_*"]))),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_origin_send".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_b, "message": "hello B", "mode": "auto"}),
                },
                MockToolCall {
                    id: "call_origin_request".into(),
                    name: "session_request".into(),
                    args: json!({"sessionId": sid_c, "message": "hello C", "notify": "none", "timeoutMs": 5000}),
                },
            ]),
            Scenario::text("origin done"),
        ]);
        let send_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "run tools", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_a["success"], true, "{send_a}");
        let mut b_ok = false;
        let mut c_ok = false;
        for _ in 0..250 {
            if !b_ok {
                let msgs = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    200,
                    json!({"type": "session_messages", "sessionId": sid_b, "limit": 100}),
                )
                .await;
                let text = msgs.to_string();
                b_ok = text.contains("hello B")
                    && text.contains(r#""sourceToolCallId":"call_origin_send""#);
            }
            if !c_ok {
                let msgs = uds_rpc_raw(
                    &mut reader,
                    &mut writer,
                    201,
                    json!({"type": "session_messages", "sessionId": sid_c, "limit": 100}),
                )
                .await;
                let text = msgs.to_string();
                c_ok = text.contains("hello C")
                    && text.contains(r#""sourceToolCallId":"call_origin_request""#);
            }
            if b_ok && c_ok {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(b_ok, "session_send origin missing sourceToolCallId");
        assert!(c_ok, "session_request origin missing sourceToolCallId");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_queue_cancel_request_cancel_and_explicit_reply_edges() {
    run_async(async {
        let env = TestEnv::new("cancel_reply_edges");
        let mock_a = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 1500,
            text: "slow queue owner".into(),
        }])
        .await;
        let mock_b = MockLlm::start(vec![
            Scenario::SlowHeaders {
                ms: 1500,
                text: "slow request 1".into(),
            },
            Scenario::SlowHeaders {
                ms: 1500,
                text: "slow request 2".into(),
            },
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_1".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_2".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_diff".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "different"}}),
            }]),
            Scenario::text("explicit edges done"),
        ])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100}
        }));
        let socket = env.root.join("cancel-reply.sock");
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
                "options": {"provider": "mock-b", "model": "mock-model", "tools": ["+session_*"]},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();

        // session_queue cancel by stable id (and repeat is a no-op).
        let start_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_a, "message": "slow queue", "mode": "auto"}),
        )
        .await;
        assert_eq!(start_a["success"], true, "{start_a}");
        let steer = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "cancel by id", "mode": "steer"}),
        )
        .await;
        assert_eq!(steer["success"], true, "{steer}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_inspect", "sessionId": sid_a}),
        )
        .await;
        let steer_id = inspect["data"]["steeringItems"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let cancel = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({
                "type": "session_queue",
                "sessionId": sid_a,
                "action": "cancel",
                "kind": "steer",
                "queueId": steer_id
            }),
        )
        .await;
        assert_eq!(cancel["success"], true, "{cancel}");
        assert_eq!(cancel["data"]["removed"], true, "{cancel}");
        let cancel_again = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_queue",
                "sessionId": sid_a,
                "action": "cancel",
                "kind": "steer",
                "queueId": steer_id
            }),
        )
        .await;
        assert_eq!(cancel_again["success"], true, "{cancel_again}");
        assert_eq!(cancel_again["data"]["removed"], false, "{cancel_again}");
        let after_cancel = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_inspect", "sessionId": sid_a}),
        )
        .await;
        assert_eq!(
            after_cancel["data"]["steeringItems"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_abort", "sessionId": sid_a, "scope": "all"}),
        )
        .await;

        // Cancel an active request by requestId; target turn keeps running.
        let req1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "cancel by request id",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req1["success"], true, "{req1}");
        let req1_id = req1["data"]["requests"][0]["requestId"]
            .as_str()
            .unwrap()
            .to_string();
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_request_status", "requestId": req1_id}),
            )
            .await;
            if status["data"]["status"] == "active" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let cancel1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            21,
            json!({"type": "session_request_cancel", "requestId": req1_id}),
        )
        .await;
        assert_eq!(cancel1["success"], true, "{cancel1}");
        assert_eq!(cancel1["data"]["cancelled"], true, "{cancel1}");
        let after_cancel1 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            22,
            json!({"type": "session_request_status", "requestId": req1_id}),
        )
        .await;
        assert_eq!(
            after_cancel1["data"]["status"], "cancelled",
            "{after_cancel1}"
        );
        let b_still = uds_rpc_raw(
            &mut reader,
            &mut writer,
            23,
            json!({"type": "session_inspect", "sessionId": sid_b}),
        )
        .await;
        assert_eq!(b_still["data"]["isStreaming"], true, "{b_still}");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            24,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Cancel an active group by groupId.
        let req2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            25,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "cancel by group id",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req2["success"], true, "{req2}");
        let group2 = req2["data"]["groupId"].as_str().unwrap().to_string();
        for _ in 0..200 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_request_status", "groupId": group2}),
            )
            .await;
            if status["data"]["requests"][0]["status"] == "active" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let cancel2 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            26,
            json!({"type": "session_request_cancel", "groupId": group2}),
        )
        .await;
        assert_eq!(cancel2["success"], true, "{cancel2}");
        assert_eq!(cancel2["data"]["cancelled"], true, "{cancel2}");
        assert!(
            cancel2["data"]["affected"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == req2["data"]["requests"][0]["requestId"].as_str()),
            "{cancel2}"
        );
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            27,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        for _ in 0..200 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                203,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == false {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Explicit reply edges: duplicate same result accepted, different
        // result after finalization rejected.
        mock_b.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_1".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_same_2".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "same"}}),
            }]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "reply_diff".into(),
                name: "session_reply".into(),
                args: json!({"requestId": "{{requestId}}", "result": {"answer": "different"}}),
            }]),
            Scenario::text("explicit edges done"),
        ]);
        let req3 = uds_rpc_raw(
            &mut reader,
            &mut writer,
            28,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "explicit reply edges",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req3["success"], true, "{req3}");
        let group3 = req3["data"]["groupId"].as_str().unwrap().to_string();
        let mut status3 = Value::Null;
        let mut b_msgs = Value::Null;
        for _ in 0..300 {
            status3 = uds_rpc_raw(
                &mut reader,
                &mut writer,
                204,
                json!({"type": "session_request_status", "groupId": group3}),
            )
            .await;
            b_msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                205,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 200}),
            )
            .await;
            let b_text = b_msgs.to_string();
            if status3["data"]["status"] != "pending"
                && b_text.contains("explicit edges done")
                && b_text.contains("duplicate")
                && b_text.contains("request_already_finalized")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let b_text = b_msgs.to_string();
        assert_eq!(status3["data"]["status"], "completed", "{status3}");
        assert!(b_text.contains("duplicate"), "{b_text}");
        assert!(b_text.contains("request_already_finalized"), "{b_text}");
        let inbox = uds_rpc_raw(
            &mut reader,
            &mut writer,
            29,
            json!({"type": "session_inbox_list", "ownerSessionId": sid_a}),
        )
        .await;
        let msg = inbox["data"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["groupId"] == group3.as_str())
            .expect("explicit group inbox message");
        let read = uds_rpc_raw(
            &mut reader,
            &mut writer,
            30,
            json!({"type": "session_inbox_read", "inboxId": msg["inboxId"]}),
        )
        .await;
        assert!(read.to_string().contains("\"answer\":\"same\""), "{read}");
        assert!(!read.to_string().contains("different"), "{read}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn watch_quorum_continue_isolates_abnormal_target() {
    run_async(async {
        let env = TestEnv::new("watch_quorum_continue");
        let mock_b = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 2000,
            text: "slow b".into(),
        }])
        .await;
        let mock_c = MockLlm::start(vec![Scenario::SlowText {
            first: "c".into(),
            delay_ms: 300,
            rest: " done".into(),
        }])
        .await;
        let mock_d = MockLlm::start(vec![Scenario::SlowText {
            first: "d".into(),
            delay_ms: 450,
            rest: " done".into(),
        }])
        .await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
                ("mock-d", &mock_d.addr),
            ],
        );
        env.write_settings(json!({
            "defaultProvider": "mock-b",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"watchPollIntervalMs": 40}
        }));
        let socket = env.root.join("watch-quorum.sock");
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
        let create_session = |provider: &str| {
            json!({
                "type": "session_create",
                "options": {"provider": provider, "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            })
        };
        let create_b = uds_rpc_raw(&mut reader, &mut writer, 2, create_session("mock-b")).await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_c = uds_rpc_raw(&mut reader, &mut writer, 3, create_session("mock-c")).await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let create_d = uds_rpc_raw(&mut reader, &mut writer, 4, create_session("mock-d")).await;
        let sid_d = create_d["data"]["sessionId"].as_str().unwrap().to_string();
        for (id, sid) in [(5u64, &sid_b), (6, &sid_c), (7, &sid_d)] {
            let resp = uds_rpc_raw(
                &mut reader,
                &mut writer,
                id,
                json!({"type": "session_send", "sessionId": sid, "message": "quorum work", "mode": "auto"}),
            )
            .await;
            assert_eq!(resp["success"], true, "{resp}");
        }
        let watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_watch",
                "targets": [sid_b, sid_c, sid_d],
                "mode": "quorum",
                "quorum": 2,
                "until": "idle",
                "timeoutMs": 5000,
                "notify": "none",
                "onTargetError": "continue"
            }),
        )
        .await;
        assert_eq!(watch["success"], true, "{watch}");
        assert_eq!(watch["data"]["status"], "pending", "{watch}");
        let watch_id = watch["data"]["watchId"].as_str().unwrap().to_string();
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_abort", "sessionId": sid_b, "scope": "all"}),
        )
        .await;
        let mut summary = Value::Null;
        for _ in 0..250 {
            let list = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_watch_list"}),
            )
            .await;
            if let Some(w) = list["data"]["watches"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["watchId"] == watch_id.as_str()))
                .cloned()
                && w["status"] != "pending"
            {
                summary = w;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(summary["status"], "partialFailure", "{summary}");
        assert_eq!(
            summary["resultSummary"]["status"], "partialFailure",
            "{summary}"
        );
        let failed = summary["resultSummary"]["failedTargets"]
            .as_array()
            .unwrap();
        assert!(
            failed
                .iter()
                .any(|f| f["sessionId"] == sid_b.as_str() && f["status"] == "targetAborted"),
            "{summary}"
        );
        let targets = summary["resultSummary"]["targets"].as_array().unwrap();
        let status_of = |sid: &str| {
            targets
                .iter()
                .find(|t| t["sessionId"] == sid)
                .and_then(|t| t["status"].as_str())
                .unwrap_or("")
                .to_string()
        };
        assert_eq!(status_of(&sid_b), "targetAborted", "{summary}");
        assert_eq!(status_of(&sid_c), "satisfied", "{summary}");
        assert_eq!(status_of(&sid_d), "satisfied", "{summary}");
        // Pending watch cancellation is explicit and idempotent.
        let pending_watch = uds_rpc_raw(
            &mut reader,
            &mut writer,
            202,
            json!({
                "type": "session_watch",
                "targets": [sid_b],
                "until": "question_pending",
                "timeoutMs": 5000,
                "notify": "none"
            }),
        )
        .await;
        assert_eq!(
            pending_watch["data"]["status"], "pending",
            "{pending_watch}"
        );
        let pending_id = pending_watch["data"]["watchId"]
            .as_str()
            .unwrap()
            .to_string();
        let cancel = uds_rpc_raw(
            &mut reader,
            &mut writer,
            203,
            json!({"type": "session_watch_cancel", "watchId": pending_id}),
        )
        .await;
        assert_eq!(cancel["success"], true, "{cancel}");
        assert_eq!(cancel["data"]["cancelled"], true, "{cancel}");
        let cancel_again = uds_rpc_raw(
            &mut reader,
            &mut writer,
            204,
            json!({"type": "session_watch_cancel", "watchId": pending_id}),
        )
        .await;
        assert_eq!(cancel_again["data"]["cancelled"], true, "{cancel_again}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_policy_enabled_false_denies_agent_only() {
    run_async(async {
        let env = TestEnv::new("policy_enabled_false");
        let mock = MockLlm::start(vec![Scenario::text("unused")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"enabled": false}
        }));
        let socket = env.root.join("policy-disabled.sock");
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
                "options": {
                    "provider": "mock",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        mock.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_disabled_list".into(),
                name: "session_list".into(),
                args: json!({}),
            }]),
            Scenario::text("disabled done"),
        ]);
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "check disabled", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        let mut seen = false;
        for _ in 0..200 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid, "limit": 100}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("Session control is disabled") && text.contains("disabled done") {
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(seen, "agent action was not denied by enabled=false");
        // Authenticated User RPC remains allowed even when agent control is off.
        let user_list = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_list", "limit": 50}),
        )
        .await;
        assert_eq!(user_list["success"], true, "{user_list}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_policy_target_filter_and_pending_request_quota() {
    run_async(async {
        let env = TestEnv::new("policy_targets_quota");
        let outside = env.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::SlowHeaders {
            ms: 3000,
            text: "slow quota target".into(),
        }])
        .await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
            ],
        );
        let allowed_cwd = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {
                "enabled": true,
                "allowedTargets": [format!("cwd:{allowed_cwd}")],
                "maxPendingRequestsPerSession": 1
            }
        }));
        let socket = env.root.join("policy-quota.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": allowed_cwd}),
        )
        .await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-b", "model": "mock-model"},
                "cwd": outside.to_string_lossy(),
            }),
        )
        .await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let create_c = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-c", "model": "mock-model"},
                "cwd": allowed_cwd,
            }),
        )
        .await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_create",
                "options": {
                    "provider": "mock-a",
                    "model": "mock-model",
                    "tools": ["+session_*"]
                },
                "cwd": allowed_cwd,
            }),
        )
        .await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_target_denied".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_b, "message": "blocked target", "mode": "auto"}),
                },
                MockToolCall {
                    id: "call_request_one".into(),
                    name: "session_request".into(),
                    args: json!({"sessionId": sid_c, "message": "quota one", "notify": "none", "timeoutMs": 4000}),
                },
            ]),
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_request_two".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_c, "message": "quota two", "notify": "none", "timeoutMs": 4000}),
            }]),
            Scenario::text("policy quota done"),
        ]);
        let send_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid_a, "message": "run policy quota", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_a["success"], true, "{send_a}");
        let mut seen = false;
        for _ in 0..300 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 200}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("not allowed")
                && text.contains("Pending request limit reached")
                && text.contains("policy quota done")
            {
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            seen,
            "policy target/quota outcome missing from A transcript"
        );
        assert!(
            mock_b.requests().is_empty(),
            "disallowed target received a model request"
        );
        assert_eq!(
            mock_c.requests().len(),
            1,
            "second over-quota request was dispatched"
        );
        let c_msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_messages", "sessionId": sid_c, "limit": 100}),
        )
        .await;
        let c_text = c_msgs.to_string();
        assert!(c_text.contains("quota one"), "{c_text}");
        assert!(!c_text.contains("quota two"), "{c_text}");
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_abort", "sessionId": sid_c, "scope": "all"}),
        )
        .await;
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn session_cycle_depth_and_callback_hop_guards() {
    run_async(async {
        let env = TestEnv::new("cycle_depth_hops");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_c = MockLlm::start(vec![Scenario::text("hop reply")]).await;
        let mock_e = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(
            &env,
            &[
                ("mock-a", &mock_a.addr),
                ("mock-b", &mock_b.addr),
                ("mock-c", &mock_c.addr),
                ("mock-e", &mock_e.addr),
            ],
        );
        let cwd = env.cwd.to_string_lossy().to_string();
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {
                "enabled": true,
                "maxDepth": 1,
                "maxCallbackHops": 1,
                "watchPollIntervalMs": 50
            }
        }));
        let socket = env.root.join("cycle-depth-hops.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let _ = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({"type": "init_client", "options": {}, "cwd": cwd}),
        )
        .await;
        let create_session = |id: u64, provider: &str, tools: bool| {
            let options = if tools {
                json!({"provider": provider, "model": "mock-model", "tools": ["+session_*"]})
            } else {
                json!({"provider": provider, "model": "mock-model"})
            };
            (
                id,
                json!({"type": "session_create", "options": options, "cwd": cwd}),
            )
        };
        let (id, frame) = create_session(2, "mock-a", true);
        let create_a = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let (id, frame) = create_session(3, "mock-b", true);
        let create_b = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        let (id, frame) = create_session(4, "mock-c", false);
        let create_c = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_c = create_c["data"]["sessionId"].as_str().unwrap().to_string();
        let (id, frame) = create_session(5, "mock-e", true);
        let create_e = uds_rpc_raw(&mut reader, &mut writer, id, frame).await;
        let sid_e = create_e["data"]["sessionId"].as_str().unwrap().to_string();

        mock_a.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_a_to_b".into(),
                name: "session_send".into(),
                args: json!({"sessionId": sid_b, "message": "to b", "mode": "auto"}),
            }]),
            Scenario::text("a done"),
        ]);
        mock_b.set_scenarios(vec![
            Scenario::tool_calls(vec![
                MockToolCall {
                    id: "call_b_cycle".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_a, "message": "back", "mode": "auto"}),
                },
                MockToolCall {
                    id: "call_b_depth".into(),
                    name: "session_send".into(),
                    args: json!({"sessionId": sid_c, "message": "too deep", "mode": "auto"}),
                },
            ]),
            Scenario::text("b done"),
        ]);
        let send_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({"type": "session_send", "sessionId": sid_a, "message": "propagate", "mode": "auto"}),
        )
        .await;
        assert_eq!(send_a["success"], true, "{send_a}");
        let mut b_guarded = false;
        for _ in 0..300 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_messages", "sessionId": sid_b, "limit": 150}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("cycle_detected")
                && text.contains("max_depth_exceeded")
                && text.contains("b done")
            {
                b_guarded = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(b_guarded, "cycle/depth guards were not enforced");
        assert!(
            mock_c.requests().is_empty(),
            "depth-rejected call still reached C"
        );

        // A callback-woken owner at maxCallbackHops=1 cannot issue request/ask/watch.
        mock_e.set_scenarios(vec![
            Scenario::tool_calls(vec![MockToolCall {
                id: "call_hop_request".into(),
                name: "session_request".into(),
                args: json!({"sessionId": sid_c, "message": "hop blocked", "timeoutMs": 2000}),
            }]),
            Scenario::text("hop done"),
        ]);
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            11,
            json!({
                "type": "session_request",
                "sessionId": sid_c,
                "message": "hop seed",
                "ownerSessionId": sid_e,
                "notify": "auto",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let mut e_guarded = false;
        for _ in 0..300 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_messages", "sessionId": sid_e, "limit": 150}),
            )
            .await;
            let text = msgs.to_string();
            if text.contains("max_callback_hops_exceeded") && text.contains("hop done") {
                e_guarded = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(e_guarded, "callback hop guard was not enforced");
        assert_eq!(
            mock_c.requests().len(),
            1,
            "hop-rejected request still reached C"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn queued_request_recovers_and_dispatches_after_restart() {
    run_async(async {
        let env = TestEnv::new("queued_request_recovery");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![
            Scenario::SlowHeaders {
                ms: 3000,
                text: "crashed target".into(),
            },
            Scenario::text("queued recovered"),
        ])
        .await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-b",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 10, "maxAgentDelayMs": 100},
            "sessionControl": {"watchPollIntervalMs": 50}
        }));
        let socket = env.root.join("queued-recovery.sock");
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
        let block_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_send", "sessionId": sid_b, "message": "occupy target", "mode": "auto"}),
        )
        .await;
        assert_eq!(block_b["success"], true, "{block_b}");
        for _ in 0..100 {
            let st = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid_b}),
            )
            .await;
            if st["data"]["isStreaming"] == true && !mock_b.requests().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            !mock_b.requests().is_empty(),
            "target turn never reached model"
        );
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "queued survive",
                "ownerSessionId": sid_a,
                "notify": "none",
                "timeoutMs": 10000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut queued = false;
        for _ in 0..100 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                201,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            if status["data"]["requests"][0]["status"] == "queued" {
                queued = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(queued, "request was not queued behind busy target");
        let _ = child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;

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
        let mut recovered = false;
        let mut last_status = Value::Null;
        for _ in 0..300 {
            let status = uds_rpc_raw(
                &mut reader,
                &mut writer,
                202,
                json!({"type": "session_request_status", "groupId": group_id}),
            )
            .await;
            last_status = status.clone();
            let text = status.to_string();
            if status["data"]["status"] == "completed" && text.contains("queued recovered") {
                recovered = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            recovered,
            "queued request did not dispatch after restart: {last_status}"
        );
        assert_eq!(
            mock_b.requests().len(),
            2,
            "queued request must dispatch exactly once after restart"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
#[cfg(unix)]
#[test]
fn e2e_compaction_while_streaming_and_session_path_guards() {
    run_async(async {
        let env = TestEnv::new("audit-e2e");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "partial".into(),
                delay_ms: 1500,
                rest: "done".into(),
            },
            Scenario::text("## Goal\ncompacted summary"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": false}
        }));
        let socket = env.root.join("audit-e2e.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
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
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();

        // read_attachment must not read files outside the session workspace.
        let secret = env.root.join("outside-secret.txt");
        std::fs::write(&secret, "TOP SECRET").unwrap();
        let leak = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({
                "type": "session_read_attachment",
                "sessionId": sid,
                "path": secret.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(leak["success"], false, "{leak}");
        assert!(
            leak["error"]
                .as_str()
                .unwrap_or("")
                .contains("outside the working directory"),
            "{leak}"
        );

        // session_delete must not delete arbitrary non-session files.
        let arbitrary = env.root.join("arbitrary.jsonl");
        std::fs::write(&arbitrary, "keep me").unwrap();
        let delete = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_delete", "sessionPath": arbitrary.to_string_lossy()}),
        )
        .await;
        assert_eq!(delete["success"], false, "{delete}");
        assert!(arbitrary.exists(), "arbitrary file was deleted");

        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_send", "sessionId": sid, "message": "long answer", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        for _ in 0..100 {
            if !mock.requests().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(!mock.requests().is_empty(), "model request not started");
        let compact = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_compact", "sessionId": sid}),
        )
        .await;
        assert_eq!(compact["success"], true, "{compact}");
        assert_eq!(compact["data"]["started"], true, "{compact}");
        let mut compacted = false;
        let mut last_state = Value::Null;
        for _ in 0..200 {
            let state = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            last_state = state.clone();
            if state["data"]["compaction"]["status"] == "done" {
                compacted = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(
            compacted,
            "compaction stuck after streaming abort: {last_state}"
        );
        let messages = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_messages", "sessionId": sid, "limit": 50}),
        )
        .await;
        assert!(
            messages.to_string().contains("compacted summary"),
            "{messages}"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[cfg(unix)]
#[test]
fn compaction_while_streaming_runs_queued_prompt_after_compaction() {
    run_async(async {
        let env = TestEnv::new("compact-queued-order");
        let mock = MockLlm::start(vec![
            Scenario::SlowText {
                first: "partial".into(),
                delay_ms: 1200,
                rest: "done".into(),
            },
            Scenario::text("## Goal\ncompacted summary"),
            Scenario::text("queued reply after compaction"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.write_settings(json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": false}
        }));
        let socket = env.root.join("compact-queued-order.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");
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
        assert_eq!(create["success"], true, "{create}");
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "long answer", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        for _ in 0..100 {
            if !mock.requests().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let queued = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_send",
                "sessionId": sid,
                "message": "queued after compact",
                "mode": "follow_up"
            }),
        )
        .await;
        assert_eq!(queued["success"], true, "{queued}");
        assert_eq!(queued["data"]["disposition"], "queued", "{queued}");
        let compact = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_compact", "sessionId": sid}),
        )
        .await;
        assert_eq!(compact["success"], true, "{compact}");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let state = uds_rpc_raw(
                &mut reader,
                &mut writer,
                200,
                json!({"type": "session_inspect", "sessionId": sid}),
            )
            .await;
            if mock.requests().len() >= 3
                && state["data"]["isStreaming"] == false
                && state["data"]["isCompacting"] == false
                && state["data"]["pendingMessageCount"] == 0
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "queued prompt/compaction did not settle: requests={} state={state}",
                mock.requests().len()
            );
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 3, "expected compaction then queued prompt");
        let first_body = serde_json::to_string(&reqs[1].1).unwrap();
        assert!(
            first_body.contains("conversation to summarize")
                || first_body.contains("structured context checkpoint"),
            "second request was not compaction: {first_body}"
        );
        let second_body = serde_json::to_string(&reqs[2].1).unwrap();
        assert!(
            second_body.contains("queued after compact"),
            "third request was not the queued prompt: {second_body}"
        );
        let messages = uds_rpc_raw(
            &mut reader,
            &mut writer,
            201,
            json!({"type": "session_messages", "sessionId": sid, "limit": 50}),
        )
        .await;
        assert!(
            messages
                .to_string()
                .contains("queued reply after compaction"),
            "{messages}"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[test]
fn remote_session_create_honors_explicit_selection_options() {
    run_async(async {
        let env = TestEnv::new("remote_startup_selection");
        let mock = MockLlm::start(vec![
            Scenario::text("seeded reply"),
            Scenario::text("forked reply"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("selection.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);

        // Connection launch defaults must not leak into later fresh session_create calls.
        let init = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "init_client",
                "options": {
                    "provider": "mock",
                    "model": "mock-model",
                    "session": "missing-session",
                    "continue_session": true,
                    "no_session": true,
                    "name": "leaked-launch-name"
                },
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(init["success"], true, "{init}");

        let create_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model", "name": "Alpha"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create_a["success"], true, "{create_a}");
        let sid_a = create_a["data"]["sessionId"].as_str().unwrap().to_string();
        let file_a = create_a["data"]["state"]["sessionFile"]
            .as_str()
            .expect("launch selection leaked: fresh session must have a session file")
            .to_string();
        assert_eq!(create_a["data"]["state"]["sessionName"], "Alpha");
        assert!(std::path::Path::new(&file_a).exists());

        // Seed A with a message so fork copying can be observed.
        let send = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid_a, "message": "seed", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        for _ in 0..100 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                4,
                json!({"type": "session_messages", "sessionId": sid_a, "limit": 20}),
            )
            .await;
            if msgs.to_string().contains("seeded reply") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }

        // Opening an explicit session selection attaches the existing session.
        let open_a = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({
                "type": "session_create",
                "options": {"session": sid_a},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(open_a["success"], true, "{open_a}");
        assert_eq!(open_a["data"]["sessionId"], sid_a, "{open_a}");
        assert_eq!(open_a["data"]["state"]["sessionFile"], file_a, "{open_a}");

        // --continue opens the most recently modified saved session.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let create_b = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(create_b["success"], true, "{create_b}");
        let sid_b = create_b["data"]["sessionId"].as_str().unwrap().to_string();
        assert_ne!(sid_a, sid_b);
        let cont = uds_rpc_raw(
            &mut reader,
            &mut writer,
            7,
            json!({
                "type": "session_create",
                "options": {"continue_session": true},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(cont["success"], true, "{cont}");
        assert_eq!(cont["data"]["sessionId"], sid_b, "{cont}");

        // --fork creates a new persisted session containing the copied history.
        let fork = uds_rpc_raw(
            &mut reader,
            &mut writer,
            8,
            json!({
                "type": "session_create",
                "options": {"fork": sid_a},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(fork["success"], true, "{fork}");
        let fork_sid = fork["data"]["sessionId"].as_str().unwrap().to_string();
        assert_ne!(fork_sid, sid_a);
        assert_ne!(fork_sid, sid_b);
        let fork_file = fork["data"]["state"]["sessionFile"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(fork_file, file_a);
        assert!(std::path::Path::new(&fork_file).exists());
        let fork_messages = uds_rpc_raw(
            &mut reader,
            &mut writer,
            9,
            json!({"type": "session_messages", "sessionId": fork_sid, "limit": 20}),
        )
        .await;
        assert!(
            fork_messages.to_string().contains("seed"),
            "fork did not copy history: {fork_messages}"
        );

        // --session-id opens/creates the requested id.
        let fixed = uds_rpc_raw(
            &mut reader,
            &mut writer,
            10,
            json!({
                "type": "session_create",
                "options": {"session_id": "fixed-startup-id"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(fixed["success"], true, "{fixed}");
        assert_eq!(fixed["data"]["sessionId"], "fixed-startup-id");
        let fixed_again = uds_rpc_raw(
            &mut reader,
            &mut writer,
            11,
            json!({
                "type": "session_create",
                "options": {"session_id": "fixed-startup-id"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(fixed_again["success"], true, "{fixed_again}");
        assert_eq!(fixed_again["data"]["sessionId"], "fixed-startup-id");
        assert_eq!(
            fixed_again["data"]["state"]["sessionFile"],
            fixed["data"]["state"]["sessionFile"]
        );

        // --no-session creates an in-memory session without a session file.
        let ephemeral = uds_rpc_raw(
            &mut reader,
            &mut writer,
            12,
            json!({
                "type": "session_create",
                "options": {"no_session": true},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        assert_eq!(ephemeral["success"], true, "{ephemeral}");
        assert!(
            ephemeral["data"]["state"].get("sessionFile").is_none(),
            "ephemeral session unexpectedly has a session file: {ephemeral}"
        );

        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[test]
fn deleting_live_session_discards_queued_prompts_before_abort() {
    run_async(async {
        let env = TestEnv::new("delete_discards_queue");
        let mock = MockLlm::start(vec![
            Scenario::SlowHeaders {
                ms: 500,
                text: "slow reply".to_string(),
            },
            Scenario::text("queued prompt must not run"),
        ])
        .await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("delete-queue.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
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
            2,
            json!({"type": "session_send", "sessionId": sid, "message": "slow prompt", "mode": "auto"}),
        )
        .await;
        assert_eq!(send["success"], true, "{send}");
        for _ in 0..100 {
            if !mock.requests().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let queued = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_send", "sessionId": sid, "message": "queued while streaming", "mode": "follow_up"}),
        )
        .await;
        assert_eq!(queued["success"], true, "{queued}");
        let delete = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_delete", "sessionId": sid}),
        )
        .await;
        assert_eq!(delete["success"], true, "{delete}");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            mock.requests().len(),
            1,
            "queued prompt ran during session deletion: {:?}",
            mock.requests()
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[test]
fn inbox_injection_uses_bounded_preview_and_read_hint_end_to_end() {
    run_async(async {
        let env = TestEnv::new("inbox_injection_preview");
        let mock_a = MockLlm::start(vec![Scenario::text("owner ack")]).await;
        let long_answer = format!("LONG_START {} LONG_END", "x".repeat(600));
        let mock_b = MockLlm::start(vec![Scenario::text(&long_answer)]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "sessionControl": {
                "maxInlineResultBytes": 64,
                "maxStoredResultBytes": 256
            }
        }));
        let socket = env.root.join("inbox-injection.sock");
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
        let req = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({
                "type": "session_request",
                "sessionId": sid_b,
                "message": "return long result",
                "ownerSessionId": sid_a,
                "notify": "auto",
                "timeoutMs": 5000
            }),
        )
        .await;
        assert_eq!(req["success"], true, "{req}");
        let group_id = req["data"]["groupId"].as_str().unwrap().to_string();
        let mut woken_body = None;
        for _ in 0..200 {
            let requests = mock_a.requests();
            if let Some((_, body)) = requests.first() {
                woken_body = Some(body.clone());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let woken_body = woken_body.expect("owner session was not woken for inbox delivery");
        let text = woken_body.to_string();
        assert!(
            text.contains("session_inbox_read"),
            "missing inbox read hint: {text}"
        );
        assert!(
            !text.contains("LONG_END"),
            "full stored result leaked into injected prompt: {text}"
        );
        for _ in 0..100 {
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
                assert_eq!(msg["truncated"], true, "{inbox}");
                if msg["delivered"] == true {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[test]
fn workspace_name_rpc_requires_explicit_name_and_preserves_label() {
    run_async(async {
        let env = TestEnv::new("workspace_name_validation");
        let mock = MockLlm::start(vec![Scenario::text("unused")]).await;
        env.write_models(&mock.addr, "openai-completions");
        env.default_settings();
        let socket = env.root.join("workspace-name.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "session_create",
                "options": {"provider": "mock", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let set = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_set_workspace_name", "sessionId": sid, "name": "backend"}),
        )
        .await;
        assert_eq!(set["success"], true, "{set}");
        let missing = uds_rpc_raw(
            &mut reader,
            &mut writer,
            3,
            json!({"type": "session_set_workspace_name", "sessionId": sid}),
        )
        .await;
        assert_eq!(missing["success"], false, "{missing}");
        assert!(
            missing["error"]
                .as_str()
                .unwrap_or("")
                .contains("requires name"),
            "{missing}"
        );
        let bad = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_set_workspace_name", "sessionId": sid, "name": 5}),
        )
        .await;
        assert_eq!(bad["success"], false, "{bad}");
        let inspect = uds_rpc_raw(
            &mut reader,
            &mut writer,
            5,
            json!({"type": "session_inspect", "sessionId": sid}),
        )
        .await;
        assert_eq!(inspect["data"]["workspaceName"], "backend", "{inspect}");
        let cleared = uds_rpc_raw(
            &mut reader,
            &mut writer,
            6,
            json!({"type": "session_set_workspace_name", "sessionId": sid, "name": null}),
        )
        .await;
        assert_eq!(cleared["success"], true, "{cleared}");
        assert!(cleared["data"]["workspaceName"].is_null(), "{cleared}");
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}

#[test]
fn model_change_refreshes_system_prompt_and_broadcasts_view_meta() {
    run_async(async {
        let env = TestEnv::new("model_change_view");
        let mock_a = MockLlm::start(vec![Scenario::text("unused")]).await;
        let mock_b = MockLlm::start(vec![Scenario::text("unused")]).await;
        write_multi_mock_models(&env, &[("mock-a", &mock_a.addr), ("mock-b", &mock_b.addr)]);
        env.write_settings(json!({
            "defaultProvider": "mock-a",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false}
        }));
        let socket = env.root.join("model-change.sock");
        let mut child = spawn_serve_v2(&env, &socket).await;
        let stream = dipi_client::backend::connect_local(&socket).await.unwrap();
        let (mut reader, mut writer) = split_local(stream);
        let create = uds_rpc_raw(
            &mut reader,
            &mut writer,
            1,
            json!({
                "type": "session_create",
                "options": {"provider": "mock-a", "model": "mock-model"},
                "cwd": env.cwd.to_string_lossy(),
            }),
        )
        .await;
        let sid = create["data"]["sessionId"].as_str().unwrap().to_string();
        let seed = uds_rpc_raw(
            &mut reader,
            &mut writer,
            20,
            json!({"type": "session_send", "sessionId": sid, "message": "seed", "mode": "auto"}),
        )
        .await;
        assert_eq!(seed["success"], true, "{seed}");
        for _ in 0..100 {
            let msgs = uds_rpc_raw(
                &mut reader,
                &mut writer,
                21,
                json!({"type": "session_messages", "sessionId": sid, "limit": 10}),
            )
            .await;
            if msgs.to_string().contains("unused") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let sub = uds_rpc_raw(
            &mut reader,
            &mut writer,
            2,
            json!({"type": "session_view_subscribe", "sessionId": sid}),
        )
        .await;
        assert_eq!(sub["success"], true, "{sub}");
        writer
            .write_all(
                serde_json::to_string(&json!({
                    "id": 3,
                    "type": "session_set_model",
                    "sessionId": sid,
                    "provider": "mock-b",
                    "modelId": "mock-model"
                }))
                .unwrap()
                .as_bytes(),
            )
            .await
            .unwrap();
        writer.write_all(b"\n").await.unwrap();
        writer.flush().await.unwrap();
        let mut got_response = false;
        let mut got_meta = false;
        for _ in 0..50 {
            let frame = read_json_line(&mut reader).await;
            if frame.get("type") == Some(&json!("response")) && frame["id"] == json!(3) {
                assert_eq!(frame["success"], true, "{frame}");
                assert_eq!(frame["data"]["provider"], "mock-b", "{frame}");
                got_response = true;
            }
            if frame.get("type") == Some(&json!("patch")) {
                let ops = frame["patch"]["ops"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if ops
                    .iter()
                    .any(|op| op["op"] == "set_meta" && op["meta"]["model"]["provider"] == "mock-b")
                {
                    got_meta = true;
                }
            }
            if got_response && got_meta {
                break;
            }
        }
        assert!(got_response, "missing set_model response");
        assert!(got_meta, "missing model view meta patch");
        let msgs = uds_rpc_raw(
            &mut reader,
            &mut writer,
            4,
            json!({"type": "session_messages", "sessionId": sid, "limit": 10}),
        )
        .await;
        assert!(
            msgs.to_string().contains("provider: mock-b"),
            "system prompt was not refreshed: {msgs}"
        );
        let _ = uds_rpc_raw(&mut reader, &mut writer, 99, json!({"type": "shutdown"})).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
        let _ = child.start_kill();
    });
}
