use super::params::*;
use super::*;

use dipi_client::cli::CliArgs;
use dipi_session::SessionManager;

#[tokio::test]
async fn session_delete_rejects_arbitrary_files_and_deletes_saved_sessions() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-delete-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext {
        options: Some(CliArgs {
            agent_dir: Some(agent_dir.clone()),
            ..Default::default()
        }),
        cwd: Some(cwd.clone()),
    };
    let victim = root.join("victim.txt");
    std::fs::write(&victim, "keep me").unwrap();
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionPath": victim.to_string_lossy(), "id": 1}),
    )
    .await;
    assert_eq!(response["success"], false, "{response}");
    assert!(victim.exists(), "arbitrary file must not be deleted");
    let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
    let path = session.session_file.clone().unwrap();
    drop(session);
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionPath": path.to_string_lossy(), "id": 2}),
    )
    .await;
    assert_eq!(response["success"], true, "{response}");
    assert!(!path.exists(), "saved session file should be deleted");
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
fn write_live_test_config(agent_dir: &std::path::Path) {
    std::fs::write(
        agent_dir.join("models.json"),
        json!({"providers": {"mock": {
            "baseUrl": "http://127.0.0.1:1/v1",
            "api": "openai-completions",
            "apiKey": "test-key",
            "models": [{"id": "mock-model", "name": "Mock"}]
        }}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": false}
        })
        .to_string(),
    )
    .unwrap();
}

fn live_test_args(
    agent_dir: &std::path::Path,
    session_id: Option<&str>,
    session: Option<String>,
) -> CliArgs {
    CliArgs {
        provider: Some("mock".into()),
        model: Some("mock-model".into()),
        agent_dir: Some(agent_dir.to_path_buf()),
        session_id: session_id.map(str::to_string),
        session,
        no_mcp: true,
        no_skills: true,
        no_prompt_templates: true,
        no_context_files: true,
        ..Default::default()
    }
}

#[tokio::test]
async fn destructive_live_session_ops_reject_ambiguous_prefix_and_outside_root() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-destructive-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext {
        options: Some(live_test_args(&agent_dir, None, None)),
        cwd: Some(cwd.clone()),
    };
    let (_, state_a, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("ambig-a"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let (_, state_b, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("ambig-b"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let file_a = PathBuf::from(state_a["sessionFile"].as_str().unwrap());
    let file_b = PathBuf::from(state_b["sessionFile"].as_str().unwrap());
    let ambiguous = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionId": "ambig", "id": 1}),
    )
    .await;
    assert_eq!(ambiguous["success"], false, "{ambiguous}");
    assert!(
        ambiguous["error"]
            .as_str()
            .unwrap_or("")
            .contains("Ambiguous"),
        "{ambiguous}"
    );
    assert!(file_a.exists() && file_b.exists());
    assert!(hub.resolve_live("ambig-a").await.is_some());
    assert!(hub.resolve_live("ambig-b").await.is_some());

    // A live session opened from a path outside session roots cannot be
    // deleted or renamed.
    let outside = root.join("outside.jsonl");
    std::fs::copy(&file_b, &outside).unwrap();
    let outside_text = std::fs::read_to_string(&outside).unwrap().replacen(
        &state_b["sessionId"].as_str().unwrap().to_string(),
        "outside-session",
        1,
    );
    std::fs::write(&outside, outside_text).unwrap();
    let (_, outside_state, _) = hub
        .build_entry(
            live_test_args(
                &agent_dir,
                None,
                Some(outside.to_string_lossy().into_owned()),
            ),
            cwd.clone(),
        )
        .await
        .unwrap();
    assert_eq!(outside_state["sessionId"], "outside-session");
    let delete_outside = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionId": "outside-session", "id": 2}),
    )
    .await;
    assert_eq!(delete_outside["success"], false, "{delete_outside}");
    assert!(outside.exists(), "outside-root session file must remain");
    let rename_outside = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({
            "type": "session_rename",
            "sessionPath": outside.to_string_lossy(),
            "name": "hijacked",
            "id": 3
        }),
    )
    .await;
    assert_eq!(rename_outside["success"], false, "{rename_outside}");
    assert!(
        !std::fs::read_to_string(&outside)
            .unwrap()
            .contains("hijacked")
    );
    for command in [
        json!({"type":"session_rename","sessionId":"outside-session","name":"hijacked","id":5}),
        json!({"type":"session_set_workspace_name","sessionId":"outside-session","name":"hijacked","id":6}),
        json!({"type":"session_set_cwd","sessionId":"outside-session","cwd":cwd.to_string_lossy(),"id":7}),
    ] {
        let response = dispatch_rpc(&hub, &Requester::User, &launch, command).await;
        assert_eq!(response["success"], false, "{response}");
    }
    assert!(
        !std::fs::read_to_string(&outside)
            .unwrap()
            .contains("hijacked"),
        "outside session file must not be mutated by sessionId"
    );

    // Exact live id deletion still works.
    let delete_a = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionId": "ambig-a", "id": 4}),
    )
    .await;
    assert_eq!(delete_a["success"], true, "{delete_a}");
    assert!(!file_a.exists());
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn session_ask_rejects_oversized_images_like_session_send() {
    let max_b64 = dipi_client::presentation::attachments::max_image_base64_len();
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-ask-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(root.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext::default();
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({
            "type": "session_ask",
            "id": 3,
            "sessionId": "missing-session",
            "message": "question",
            "images": [{"data": "A".repeat(max_b64 + 1), "mimeType": "image/png"}]
        }),
    )
    .await;
    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["errorCode"], "payload_too_large", "{response}");
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn duplicate_live_session_open_reuses_entry_without_rewriting_file() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-duplicate-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let (entry, state, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("dup-live"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let file = PathBuf::from(state["sessionFile"].as_str().unwrap());
    {
        let mut manager = entry.session.session.lock().await;
        manager
            .append_message(&dipi_ai::types::AgentMessage::User(
                dipi_ai::types::UserMessage::text("live message"),
            ))
            .unwrap();
    }
    let before = std::fs::read_to_string(&file).unwrap();
    let (second, second_state, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("dup-live"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&entry, &second));
    assert_eq!(second_state["sessionId"], "dup-live");
    assert_eq!(hub.inner.entries.lock().unwrap().len(), 1);
    let after = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        before, after,
        "duplicate open must not rewrite the live file"
    );
    assert!(after.contains("live message"));
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn duplicate_live_session_open_by_path_reuses_entry() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-duplicate-path-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let (entry, state, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("dup-path"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let file = PathBuf::from(state["sessionFile"].as_str().unwrap());
    let second = hub
        .build_entry(
            live_test_args(&agent_dir, None, Some(file.to_string_lossy().into_owned())),
            cwd.clone(),
        )
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&entry, &second.0));
    assert_eq!(hub.inner.entries.lock().unwrap().len(), 1);
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn client_agent_dir_and_session_dir_overrides_are_ignored() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-roots-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let server_agent = root.join("server-agent");
    let client_agent = root.join("client-agent");
    let evil_sessions = root.join("evil-sessions");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&server_agent).unwrap();
    std::fs::create_dir_all(&client_agent).unwrap();
    std::fs::create_dir_all(&evil_sessions).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&server_agent);
    std::fs::write(
        client_agent.join("settings.json"),
        json!({"defaultProvider":"client","defaultModel":"client-model"}).to_string(),
    )
    .unwrap();
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(server_agent.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let (_, state, _) = hub
        .build_entry(
            CliArgs {
                agent_dir: Some(client_agent.clone()),
                session_dir: Some(evil_sessions.clone()),
                session_id: Some("roots-session".into()),
                no_mcp: true,
                no_skills: true,
                no_prompt_templates: true,
                no_context_files: true,
                ..Default::default()
            },
            cwd.clone(),
        )
        .await
        .unwrap();
    assert_eq!(state["model"]["id"], "mock-model");
    let session_file = PathBuf::from(state["sessionFile"].as_str().unwrap());
    assert!(
        session_file.starts_with(server_agent.join("sessions")),
        "session file escaped server storage: {}",
        session_file.display()
    );
    assert!(!session_file.starts_with(&evil_sessions));
    let launch = RpcLaunchContext {
        options: Some(CliArgs {
            agent_dir: Some(client_agent),
            session_dir: Some(evil_sessions),
            ..Default::default()
        }),
        cwd: Some(cwd),
    };
    let (agent_dir, custom, _) = hub.launch_dirs(launch.options.as_ref(), launch.cwd.as_deref());
    assert_eq!(agent_dir, server_agent);
    assert!(custom.is_none());
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn session_open_prefers_exact_live_id_and_rejects_ambiguous_prefix() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-open-exact-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let _ = hub
        .build_entry(
            live_test_args(&agent_dir, Some("open-exact-long"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let (exact_entry, _, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("open-exact"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let launch = RpcLaunchContext {
        options: Some(live_test_args(&agent_dir, None, None)),
        cwd: Some(cwd.clone()),
    };
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_open", "sessionId": "open-exact", "id": 1}),
    )
    .await;
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["sessionId"], "open-exact", "{response}");
    let opened = hub.resolve_live("open-exact").await.unwrap().0;
    assert!(Arc::ptr_eq(&opened, &exact_entry));
    let ambiguous = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_open", "sessionId": "open-ex", "id": 2}),
    )
    .await;
    assert_eq!(ambiguous["success"], false, "{ambiguous}");
    assert_eq!(ambiguous["errorCode"], "invalid_argument", "{ambiguous}");
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn live_session_list_includes_first_user_message() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-first-message-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let (entry, _, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("first-live"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    {
        let mut manager = entry.session.session.lock().await;
        manager
            .append_message(&dipi_ai::types::AgentMessage::User(
                dipi_ai::types::UserMessage::text("first live prompt"),
            ))
            .unwrap();
    }
    let launch = RpcLaunchContext {
        options: Some(live_test_args(&agent_dir, None, None)),
        cwd: Some(cwd.clone()),
    };
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_list", "liveOnly": true, "id": 1}),
    )
    .await;
    let sessions = response["data"]["sessions"].as_array().unwrap();
    let live = sessions
        .iter()
        .find(|s| s["sessionId"] == "first-live")
        .expect("live session listed");
    assert_eq!(live["firstMessage"], "first live prompt", "{live}");
    hub.shutdown();
    hub.release_store_lock();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn session_delete_relative_live_path_takes_live_branch() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-delete-rel-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext {
        options: Some(live_test_args(&agent_dir, None, None)),
        cwd: Some(cwd.clone()),
    };
    let (_, state, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("live-rel"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let file = PathBuf::from(state["sessionFile"].as_str().unwrap());
    let relative = format!(
        "../agent/{}",
        file.strip_prefix(&agent_dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    );
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionPath": relative, "id": 1}),
    )
    .await;
    assert_eq!(response["success"], true, "{response}");
    assert!(!file.exists());
    assert!(hub.resolve_live("live-rel").await.is_none());
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn session_rename_relative_path_targets_live_session() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-rename-rel-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
    let session_path = session.session_file.clone().unwrap();
    let sid = session.session_id.clone();
    drop(session);
    let entry = hub
        .build_entry(
            live_test_args(
                &agent_dir,
                None,
                Some(session_path.to_string_lossy().into_owned()),
            ),
            cwd.clone(),
        )
        .await
        .unwrap()
        .0;
    let launch_dir = session_path.parent().unwrap().to_path_buf();
    let relative = session_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let launch = RpcLaunchContext {
        options: Some(live_test_args(&agent_dir, None, None)),
        cwd: Some(launch_dir),
    };
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_rename", "sessionPath": relative, "name": "relative-name", "id": 1}),
    )
    .await;
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["sessionId"], sid);
    let state = entry.session.get_state().await;
    assert_eq!(state["sessionName"], "relative-name", "{state}");
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn wait_and_ask_rpc_honor_cancellation_and_clean_up() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-cancel-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
    std::fs::write(
        agent_dir.join("models.json"),
        json!({"providers": {"mock": {
            "baseUrl": format!("http://{addr}/v1"),
            "api": "openai-completions",
            "apiKey": "test-key",
            "models": [{"id": "mock-model", "name": "Mock"}]
        }}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        json!({
            "defaultProvider": "mock",
            "defaultModel": "mock-model",
            "compaction": {"enabled": false},
            "retry": {"enabled": false}
        })
        .to_string(),
    )
    .unwrap();
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext {
        options: Some(live_test_args(&agent_dir, Some("cancel-target"), None)),
        cwd: Some(cwd.clone()),
    };
    let (_, state, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("cancel-target"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let target_id = state["sessionId"].as_str().unwrap().to_string();

    let wait_cancel = dipi_ai::CancelToken::new();
    let wait_cancel_signal = wait_cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        wait_cancel_signal.cancel();
    });
    let started = std::time::Instant::now();
    let wait_response = dispatch_rpc_with_cancel(
        &hub,
        &Requester::User,
        &launch,
        json!({
            "type": "session_wait",
            "targets": [target_id],
            "until": "revision_changed",
            "timeoutMs": 10000,
            "id": 1
        }),
        Some(wait_cancel),
    )
    .await;
    assert_eq!(wait_response["success"], true, "{wait_response}");
    assert_eq!(
        wait_response["data"]["status"], "cancelled",
        "{wait_response}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));

    let ask_cancel = dipi_ai::CancelToken::new();
    let ask_cancel_signal = ask_cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        ask_cancel_signal.cancel();
    });
    let started = std::time::Instant::now();
    let ask_response = dispatch_rpc_with_cancel(
        &hub,
        &Requester::User,
        &launch,
        json!({
            "type": "session_ask",
            "sessionId": target_id,
            "message": "should cancel",
            "timeoutMs": 10000,
            "id": 2
        }),
        Some(ask_cancel),
    )
    .await;
    assert_eq!(ask_response["success"], true, "{ask_response}");
    assert_eq!(
        ask_response["data"]["status"], "cancelled",
        "{ask_response}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    let snapshot = hub.control_store().snapshot();
    assert!(
        snapshot
            .requests
            .values()
            .all(|r| r.is_terminal() && r.status == "cancelled"),
        "{:?}",
        snapshot.requests
    );
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn live_session_delete_failure_leaves_session_and_queue_untouched() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-delete-fail-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_live_test_config(&agent_dir);
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext {
        options: Some(live_test_args(&agent_dir, Some("delete-fail-target"), None)),
        cwd: Some(cwd.clone()),
    };
    let (_, state, _) = hub
        .build_entry(
            live_test_args(&agent_dir, Some("delete-fail-target"), None),
            cwd.clone(),
        )
        .await
        .unwrap();
    let target_id = state["sessionId"].as_str().unwrap().to_string();
    let file = PathBuf::from(state["sessionFile"].as_str().unwrap());
    let entry = hub.resolve_live(&target_id).await.expect("live entry").0;
    entry
        .session
        .submit("first".into(), Vec::new(), None)
        .await
        .unwrap();
    for _ in 0..100 {
        if entry.session.is_streaming() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(entry.session.is_streaming(), "session should be streaming");
    entry
        .session
        .submit(
            "queued".into(),
            Vec::new(),
            Some(dipi_core::agent::StreamingBehavior::Steer),
        )
        .await
        .unwrap();
    assert_eq!(entry.session.pending_count().await, 1);

    let parent = file.parent().unwrap();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o555)).unwrap();
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionId": target_id, "id": 1}),
    )
    .await;
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["errorCode"], "storage_error", "{response}");
    assert!(hub.resolve_live(&target_id).await.is_some());
    assert!(
        entry.session.is_streaming(),
        "delete failure must not abort"
    );
    assert_eq!(
        entry.session.pending_count().await,
        1,
        "delete failure must not clear queued prompts"
    );
    let _ = entry.session.abort().await;
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
