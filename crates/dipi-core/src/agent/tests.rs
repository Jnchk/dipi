use super::*;

#[cfg(test)]
mod persistence_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use dipi_ai::types::SystemMessage;

    #[tokio::test]
    async fn prompt_persistence_failure_aborts_before_model_call() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let mut session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        session
            .append_message(&AgentMessage::System(SystemMessage::with_text(
                "SYSTEM RULES",
            )))
            .unwrap();
        let session_file = session.session_file.clone().unwrap();
        std::fs::remove_file(&session_file).unwrap();
        std::fs::create_dir(&session_file).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let result = agent.prompt("hello".into(), Vec::new()).await;
        let err = result.error.expect("persistence error should surface");
        assert!(
            err.contains("directory") || err.contains("Is a directory"),
            "{err}"
        );
        assert!(
            result
                .last_assistant
                .as_ref()
                .is_some_and(|assistant| assistant.stop_reason == StopReason::Error)
        );
    }

    #[tokio::test]
    async fn startup_failure_drains_pending_queues_instead_of_stranding_them() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        let session_file = session.session_file.clone().unwrap();
        std::fs::remove_file(&session_file).unwrap();
        std::fs::create_dir(&session_file).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::new(tx),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        agent
            .push_steering(QueuedPrompt::new(
                "queued before failure".into(),
                Vec::new(),
            ))
            .await;
        let result = agent.prompt("hello".into(), Vec::new()).await;
        assert!(result.error.is_some());
        assert!(!agent.is_streaming());
        assert_eq!(
            agent.pending_count().await,
            1,
            "unappended pending prompt must be re-queued rather than dropped"
        );
        let mut settled = false;
        while let Ok(event) = rx.try_recv() {
            if matches!(event, SessionEvent::AgentSettled { .. }) {
                settled = true;
            }
        }
        assert!(settled, "run must emit AgentSettled");
    }

    #[tokio::test]
    async fn set_session_name_propagates_persistence_failure() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        {
            let mut manager = agent.session.lock().await;
            manager.session_file = Some(cwd.join("missing-parent").join("session.jsonl"));
        }
        let err = agent.set_session_name("renamed").await.unwrap_err();
        assert!(!err.is_empty(), "{err}");
    }
}

#[cfg(test)]
mod system_refresh_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use dipi_ai::types::SystemMessage;

    #[tokio::test]
    async fn apply_system_message_is_a_noop_when_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1"
        }))
        .unwrap();
        let mut session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        session
            .append_message(&AgentMessage::System(SystemMessage::with_text("OLD")))
            .unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        assert!(agent.apply_current_system_message().await.unwrap());
        // Force a different generated timestamp to prove unchanged content is
        // still treated as a no-op refresh.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        assert!(!agent.apply_current_system_message().await.unwrap());
    }
}

#[cfg(test)]
mod error_redaction_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use dipi_ai::types::SystemMessage;

    #[tokio::test]
    async fn provider_error_redaction_applies_before_persistence_and_emission() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = "sk-1234567890abcdef1234567890abcdef";
        let body = format!(
            "{{\"error\":{{\"message\":\"bad key {secret}\",\"type\":\"invalid_request_error\"}}}}"
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": format!("http://{addr}")
        }))
        .unwrap();
        let mut session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        session
            .append_message(&AgentMessage::System(SystemMessage::with_text("SYSTEM")))
            .unwrap();
        let session_file = session.session_file.clone().unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let result = agent.prompt("hello".into(), Vec::new()).await;
        let err = result
            .last_assistant
            .and_then(|a| a.error_message)
            .unwrap_or_default();
        assert!(!err.contains(secret), "{err}");
        assert!(err.contains("<redacted>"), "{err}");
        let on_disk = std::fs::read_to_string(&session_file).unwrap();
        assert!(!on_disk.contains(secret), "{on_disk}");
        assert!(on_disk.contains("<redacted>"), "{on_disk}");
    }
}

#[cfg(test)]
mod switch_session_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn switch_session_updates_cwd_and_reloads_project_resources() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd_a = root.path().join("project-a");
        let cwd_b = root.path().join("project-b");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd_a).unwrap();
        std::fs::create_dir_all(&cwd_b).unwrap();
        std::fs::write(cwd_a.join("AGENTS.md"), "PROJECT A RULES").unwrap();
        std::fs::write(cwd_b.join("AGENTS.md"), "PROJECT B RULES").unwrap();
        let session_a = SessionManager::create(&cwd_a, &agent_dir, None, true, None, None).unwrap();
        let session_b = SessionManager::create(&cwd_b, &agent_dir, None, true, None, None).unwrap();
        let path_b = session_b.session_file.clone().unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let resources = ResourceLoader::new(crate::context::ResourceLoaderOptions {
            cwd: cwd_a.clone(),
            agent_dir: agent_dir.clone(),
            include_context_files: true,
            include_project: true,
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd_a.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session: session_a,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        assert_eq!(agent.cwd().await, cwd_a);
        agent.switch_session(&path_b).await.unwrap();
        assert_eq!(agent.cwd().await, cwd_b);
        let resources = agent.resources.lock().await;
        assert_eq!(resources.options.cwd, cwd_b);
        assert!(
            resources
                .resources
                .context_files
                .iter()
                .any(|file| file.content.contains("PROJECT B RULES"))
        );
        assert!(
            !resources
                .resources
                .context_files
                .iter()
                .any(|file| file.content.contains("PROJECT A RULES"))
        );
    }

    #[tokio::test]
    async fn switch_and_new_session_restore_model_prompt_and_clear_live_state() {
        use dipi_ai::types::SystemMessage;
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd_a = root.path().join("project-a");
        let cwd_b = root.path().join("project-b");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd_a).unwrap();
        std::fs::create_dir_all(&cwd_b).unwrap();
        let session_a = SessionManager::create(&cwd_a, &agent_dir, None, true, None, None).unwrap();
        let mut session_b =
            SessionManager::create(&cwd_b, &agent_dir, None, true, None, None).unwrap();
        session_b
            .append_message(&AgentMessage::System(SystemMessage::with_text(
                "OLD SYSTEM PROMPT",
            )))
            .unwrap();
        session_b.append_model_change("openai", "gpt-5.1").unwrap();
        let path_b = session_b.session_file.clone().unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let old_model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let resources = ResourceLoader::new(crate::context::ResourceLoaderOptions {
            cwd: cwd_a.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd_a.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session: session_a,
            model: old_model.clone(),
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        {
            let mut live = agent.live.lock().unwrap();
            live.compaction = Some(CompactionStatus {
                id: "old".into(),
                reason: "manual".into(),
                status: "done".into(),
                ..Default::default()
            });
            live.assistant = Some(AssistantMessage::empty(&old_model));
            live.tools.push(LiveToolState {
                tool_call_id: "t1".into(),
                tool_name: "bash".into(),
                status: "running".into(),
                ..Default::default()
            });
        }
        agent.switch_session(&path_b).await.unwrap();
        assert_eq!(agent.model().await.id, "gpt-5.1");
        let system_text = {
            let session = agent.session.lock().await;
            session
                .build_session_context(None)
                .messages
                .iter()
                .find_map(|m| match m {
                    AgentMessage::System(sys) => Some(crate::messages::system_message_text(sys)),
                    _ => None,
                })
                .unwrap_or_default()
        };
        assert!(system_text.contains("GPT-5.1"), "{system_text}");
        assert!(!system_text.contains("Mock"), "{system_text}");
        let live = agent.live.lock().unwrap().clone();
        assert!(live.compaction.is_none());
        assert!(live.assistant.is_none());
        assert!(live.tools.is_empty());

        agent.live.lock().unwrap().compaction = Some(CompactionStatus {
            id: "old2".into(),
            reason: "manual".into(),
            status: "done".into(),
            ..Default::default()
        });
        agent.new_session().await.unwrap();
        assert!(agent.live.lock().unwrap().compaction.is_none());
    }
}

#[cfg(all(test, unix))]
mod concurrent_bash_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn abort_bash_cancels_all_running_commands() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let first = agent.clone();
        let second = agent.clone();
        let t1 = tokio::spawn(async move {
            first
                .run_bash("sleep 5", false, Some("bash-1".into()))
                .await
        });
        let t2 = tokio::spawn(async move {
            second
                .run_bash("sleep 5", false, Some("bash-2".into()))
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        agent.abort_bash();
        let r1 = tokio::time::timeout(std::time::Duration::from_secs(3), t1)
            .await
            .expect("first bash should abort")
            .unwrap();
        let r2 = tokio::time::timeout(std::time::Duration::from_secs(3), t2)
            .await
            .expect("second bash should abort")
            .unwrap();
        assert_eq!(r1["cancelled"], true, "{r1}");
        assert_eq!(r2["cancelled"], true, "{r2}");
    }

    #[tokio::test]
    async fn per_call_cancel_token_only_aborts_its_own_command() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let token1 = dipi_ai::CancelToken::new();
        let token2 = dipi_ai::CancelToken::new();
        let a1 = agent.clone();
        let a2 = agent.clone();
        let token1_for_task = token1.clone();
        let token2_for_task = token2.clone();
        let t1 = tokio::spawn(async move {
            a1.run_bash_with_cancel("sleep 5", false, Some("b1".into()), Some(token1_for_task))
                .await
        });
        let t2 = tokio::spawn(async move {
            a2.run_bash_with_cancel(
                "sleep 0.2; echo still-running",
                false,
                Some("b2".into()),
                Some(token2_for_task),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        token1.cancel();
        let r1 = tokio::time::timeout(std::time::Duration::from_secs(3), t1)
            .await
            .expect("cancelled command should finish")
            .unwrap();
        let r2 = tokio::time::timeout(std::time::Duration::from_secs(3), t2)
            .await
            .expect("other command should finish")
            .unwrap();
        assert_eq!(r1["cancelled"], true, "{r1}");
        assert_eq!(r2["cancelled"], false, "{r2}");
        assert_eq!(r2["exitCode"], 0, "{r2}");
        assert!(
            r2["output"]
                .as_str()
                .unwrap_or("")
                .contains("still-running"),
            "{r2}"
        );
    }
}

#[cfg(test)]
mod compaction_start_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn start_compaction_while_streaming_does_not_deadlock_on_compacting_flag() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let events: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = events.clone();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, None));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::callback(Arc::new(move |event| {
                if let SessionEvent::CompactionStart { .. } = event {
                    events_cb.lock().unwrap().push("start".into());
                }
                if let SessionEvent::CompactionEnd { .. } = event {
                    events_cb.lock().unwrap().push("end".into());
                }
            })),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        let release = agent.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            release.is_streaming.store(false, Ordering::SeqCst);
            release.notify_idle();
        });
        agent.start_compaction(None, true).unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let seen = events.lock().unwrap().clone();
            if seen.iter().any(|e| e == "start") && seen.iter().any(|e| e == "end") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "compaction did not run while a turn was active: {seen:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!agent.is_compacting.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod session_queue_clear_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn make_agent(root: &std::path::Path) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, None));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await
    }

    #[tokio::test]
    async fn new_session_discards_queue_before_abort_continuation() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent(root.path()).await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        let token = dipi_ai::CancelToken::new();
        *agent.abort_slot.lock().unwrap() = Some(token.clone());
        agent
            .push_steering(QueuedPrompt::new("queued prompt".into(), Vec::new()))
            .await;
        assert_eq!(agent.pending_count().await, 1);
        let observer = agent.clone();
        let seen_empty = Arc::new(AtomicBool::new(false));
        let seen = seen_empty.clone();
        let waiter = tokio::spawn(async move {
            token.cancelled().await;
            // Session replacement must have cleared the queue before aborting.
            seen.store(observer.pending_count().await == 0, Ordering::SeqCst);
            observer.is_streaming.store(false, Ordering::SeqCst);
            observer.notify_idle();
        });
        agent.new_session().await.unwrap();
        waiter.await.unwrap();
        assert!(
            seen_empty.load(Ordering::SeqCst),
            "queued prompt was still present when abort fired"
        );
        assert_eq!(agent.pending_count().await, 0);
    }

    #[tokio::test]
    async fn switch_session_discards_queue_before_abort_continuation() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent(root.path()).await;
        let target_dir = root.path().join("other");
        std::fs::create_dir_all(&target_dir).unwrap();
        let target = SessionManager::create(
            &target_dir,
            &root.path().join("agent"),
            None,
            true,
            None,
            None,
        )
        .unwrap();
        let target_file = target.session_file.clone().unwrap();
        drop(target);
        agent.is_streaming.store(true, Ordering::SeqCst);
        let token = dipi_ai::CancelToken::new();
        *agent.abort_slot.lock().unwrap() = Some(token.clone());
        agent
            .push_follow_up(QueuedPrompt::new("queued follow-up".into(), Vec::new()))
            .await;
        let observer = agent.clone();
        let seen_empty = Arc::new(AtomicBool::new(false));
        let seen = seen_empty.clone();
        let waiter = tokio::spawn(async move {
            token.cancelled().await;
            seen.store(observer.pending_count().await == 0, Ordering::SeqCst);
            observer.is_streaming.store(false, Ordering::SeqCst);
            observer.notify_idle();
        });
        agent.switch_session(&target_file).await.unwrap();
        waiter.await.unwrap();
        assert!(
            seen_empty.load(Ordering::SeqCst),
            "queued follow-up was still present when abort fired"
        );
        assert_eq!(agent.pending_count().await, 0);
    }
}

#[cfg(test)]
mod audit_regression_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn make_agent(
        root: &std::path::Path,
        persist: bool,
    ) -> (Arc<AgentSession>, std::path::PathBuf) {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model = ModelRegistry::load(&agent_dir, Some("test-key".into()))
            .find("openai", "gpt-5.1")
            .expect("builtin model");
        let session = SessionManager::create(&cwd, &agent_dir, None, persist, None, None).unwrap();
        let session_file = session.session_file.clone();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        (agent, session_file.unwrap_or_default())
    }

    #[tokio::test]
    async fn mcp_commands_use_sanitized_prompt_metadata() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let secret = "sk-live-secret-token-value-123456789";
        *agent.mcp.write().unwrap() = Arc::new(dipi_mcp::McpManager {
            prompts: vec![dipi_mcp::McpPrompt {
                server: "srv\nnevil".into(),
                name: "prompt\u{1b}[31m".into(),
                title: None,
                description: Some(format!("desc {secret}\nmore")),
                arguments: vec![dipi_mcp::McpPromptArgument {
                    name: "arg\nname".into(),
                    description: None,
                    required: true,
                }],
            }],
            ..Default::default()
        });
        let commands = agent.get_commands().await;
        let cmd = commands
            .iter()
            .find(|c| c["source"] == "mcp")
            .expect("mcp command");
        let text = serde_json::to_string(cmd).unwrap();
        assert!(!text.contains(secret), "{text}");
        assert!(!text.contains("\u{1b}"), "{text}");
        assert!(!text.contains('\n'), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
        assert_eq!(cmd["sourceInfo"]["server"], "srv nevil");
    }

    #[tokio::test]
    async fn early_cancelled_retry_loop_marks_run_aborted() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let cancel = dipi_ai::CancelToken::new();
        cancel.cancel();
        let run_aborted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (message, outcome) = agent
            .run_assistant_with_retries(&cancel, &run_aborted, &[])
            .await;
        assert!(message.is_none());
        assert!(!outcome.started);
        assert!(
            run_aborted.load(std::sync::atomic::Ordering::SeqCst),
            "early cancel must mark the run aborted"
        );
    }

    #[tokio::test]
    async fn workspace_name_persistence_failure_rolls_back_header() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), true).await;
        agent
            .set_workspace_name(Some("original"))
            .await
            .expect("initial workspace name");
        {
            let mut session = agent.session.lock().await;
            let blocker = session.cwd.join("not-a-dir");
            std::fs::write(&blocker, "file").unwrap();
            session.session_file = Some(blocker.join("session.jsonl"));
        }
        let err = agent.set_workspace_name(Some("changed")).await.unwrap_err();
        assert!(!err.is_empty(), "{err}");
        assert_eq!(
            agent.get_workspace_name().await.as_deref(),
            Some("original")
        );
        let session = agent.session.lock().await;
        assert_eq!(
            session
                .header
                .extra
                .get("workspaceName")
                .and_then(|v| v.as_str()),
            Some("original")
        );
    }

    #[tokio::test]
    async fn wait_until_idle_and_abort_finish_when_completion_races() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        for _ in 0..100 {
            agent.is_streaming.store(true, Ordering::SeqCst);
            let waiting = agent.clone();
            let waiting_task = tokio::spawn(async move { waiting.wait_until_idle().await });
            let aborting = agent.clone();
            let abort_task = tokio::spawn(async move { aborting.abort().await });
            tokio::task::yield_now().await;
            agent.is_streaming.store(false, Ordering::SeqCst);
            agent.notify_idle();
            tokio::time::timeout(std::time::Duration::from_secs(1), async {
                waiting_task.await.unwrap();
                abort_task.await.unwrap();
            })
            .await
            .expect("idle waiter must not lose the completion notification");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mutating_tool_batch_runs_in_request_order() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let calls = vec![
            (
                "c1".to_string(),
                "bash".to_string(),
                json!({"command": "sleep 0.2; echo first > order.txt"}),
            ),
            (
                "c2".to_string(),
                "bash".to_string(),
                json!({"command": "echo second > order.txt"}),
            ),
        ];
        let results = agent
            .execute_tool_batch(&calls, &dipi_ai::CancelToken::new())
            .await;
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| !r.is_error), "{results:?}");
        let content = std::fs::read_to_string(root.path().join("cwd/order.txt")).unwrap();
        assert_eq!(content.trim(), "second");
    }

    #[tokio::test]
    async fn resume_pending_after_compaction_waits_for_compacting_flag() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let mut model = agent.model().await;
        model.api = "unsupported-test".into();
        *agent.model.write().await = model;
        agent
            .push_follow_up(QueuedPrompt::new("queued after compact".into(), Vec::new()))
            .await;
        agent.is_compacting.store(true, Ordering::SeqCst);
        agent.resume_pending_after_compaction().await;
        assert_eq!(agent.pending_count().await, 1);
        assert!(!agent.is_streaming());
        agent.is_compacting.store(false, Ordering::SeqCst);
        agent.resume_pending_after_compaction().await;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while agent.is_streaming() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "queued run did not settle"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(agent.pending_count().await, 0);
    }

    #[tokio::test]
    async fn cd_tool_in_same_batch_updates_later_tool_cwd() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        std::fs::create_dir_all(root.path().join("cwd/sub")).unwrap();
        let calls = vec![
            ("c1".to_string(), "cd".to_string(), json!({"path": "sub"})),
            (
                "c2".to_string(),
                "write".to_string(),
                json!({"path": "note.txt", "content": "inside sub"}),
            ),
        ];
        let results = agent
            .execute_tool_batch(&calls, &dipi_ai::CancelToken::new())
            .await;
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| !r.is_error), "{results:?}");
        assert_eq!(
            std::fs::read_to_string(root.path().join("cwd/sub/note.txt")).unwrap(),
            "inside sub"
        );
        assert!(!root.path().join("cwd/note.txt").exists());
        assert_eq!(agent.cwd().await, root.path().join("cwd/sub"));
    }

    #[tokio::test]
    async fn bash_status_comes_from_structured_result_not_output_text() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let aborted_text = agent
            .run_bash("echo Command aborted", false, Some("b1".into()))
            .await;
        assert_eq!(aborted_text["cancelled"], false, "{aborted_text}");
        assert_eq!(aborted_text["exitCode"], 0, "{aborted_text}");
        assert_eq!(aborted_text["timedOut"], false, "{aborted_text}");
        assert!(
            aborted_text["output"]
                .as_str()
                .unwrap_or("")
                .contains("Command aborted"),
            "{aborted_text}"
        );
        let marker_text = agent
            .run_bash("echo Command exited with code 7", false, Some("b2".into()))
            .await;
        assert_eq!(marker_text["cancelled"], false, "{marker_text}");
        assert_eq!(marker_text["exitCode"], 0, "{marker_text}");
        assert!(
            marker_text["output"]
                .as_str()
                .unwrap_or("")
                .contains("Command exited with code 7"),
            "{marker_text}"
        );
    }

    #[tokio::test]
    async fn model_thinking_and_compaction_persistence_errors_are_returned() {
        let root = tempfile::tempdir().unwrap();
        let (agent, session_file) = make_agent(root.path(), true).await;
        let original_model = agent.model().await;
        let original_thinking = agent.thinking_level().await;
        std::fs::remove_file(&session_file).unwrap();
        std::fs::create_dir(&session_file).unwrap();

        assert!(agent.set_model("openai", "gpt-4o").await.is_err());
        assert_eq!(agent.model().await.id, original_model.id);
        assert!(agent.cycle_model().await.is_err());
        assert_eq!(agent.model().await.id, original_model.id);
        assert!(agent.set_thinking_level(ThinkingLevel::High).await.is_err());
        assert_eq!(agent.thinking_level().await, original_thinking);
        assert!(agent.cycle_thinking_level().await.is_err());
        assert_eq!(agent.thinking_level().await, original_thinking);

        agent.live.lock().unwrap().compaction = Some(CompactionStatus {
            id: "c1".into(),
            reason: "manual".into(),
            status: "done".into(),
            tokens_before: Some(10),
            tokens_after: Some(5),
            error_message: None,
        });
        let sid = agent.session_id().await;
        assert!(agent.persist_latest_compaction_status(&sid).await.is_err());
    }

    #[tokio::test]
    async fn request_run_summaries_are_keyed_by_origin_request_id() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let result = PromptRunResult {
            error: Some("request failed".into()),
            ..Default::default()
        };
        agent.finish_run_summary(&result, false, 1, Some("req-1".into()));
        let summary = agent.take_request_summary("req-1").expect("summary");
        assert_eq!(summary.origin_request_id.as_deref(), Some("req-1"));
        assert_eq!(summary.error_message.as_deref(), Some("request failed"));
        assert!(agent.take_request_summary("req-1").is_none());
        assert!(agent.take_request_summary("other").is_none());
    }

    #[tokio::test]
    async fn mcp_tool_definitions_match_active_selection() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let mcp = dipi_mcp::McpManager {
            tools: vec![
                dipi_mcp::McpToolBinding {
                    server: "srv".into(),
                    tool_name: "a".into(),
                    exposed_name: "mcp__srv__a".into(),
                    description: "tool a".into(),
                    input_schema: json!({"type": "object"}),
                },
                dipi_mcp::McpToolBinding {
                    server: "srv".into(),
                    tool_name: "b".into(),
                    exposed_name: "mcp__srv__b".into(),
                    description: "tool b".into(),
                    input_schema: json!({"type": "object"}),
                },
            ],
            ..Default::default()
        };
        *agent.mcp.write().unwrap() = Arc::new(mcp);
        *agent.selection.write().await = crate::tools_registry::ToolSelection {
            builtin_active: Vec::new(),
            mcp_active: vec!["mcp__srv__a".into(), "mcp__srv__b".into()],
            all_declared: vec!["mcp__srv__a".into(), "mcp__srv__b".into()],
        };
        let defs = agent.build_tool_definitions().await;
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["mcp__srv__a", "mcp__srv__b"]);
        assert_eq!(defs[1].description, "tool b");
    }

    #[tokio::test]
    async fn queued_prompt_resumes_after_provider_error() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let model = agent.model().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for request_index in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    let n = socket.read(&mut tmp).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                        let content_length = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        while buf.len() < pos + 4 + content_length {
                            let n = socket.read(&mut tmp).await.unwrap();
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                        }
                        break;
                    }
                }
                if request_index == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    let body = r#"{"error":{"message":"temporary overload"}}"#;
                    let response = format!(
                        "HTTP/1.1 500 Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                } else {
                    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
            }
        });
        let mut test_model = model;
        test_model.provider = "mock".into();
        test_model.id = "mock-model".into();
        test_model.api = "openai-completions".into();
        test_model.base_url = format!("http://{addr}");
        let agent_with_model = agent;
        *agent_with_model.model.write().await = test_model;
        let runner = agent_with_model.clone();
        let prompt_task =
            tokio::spawn(async move { runner.prompt("first".into(), Vec::new()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !agent_with_model.is_streaming() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "agent did not start"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        agent_with_model
            .push_follow_up(QueuedPrompt::new("queued after error".into(), Vec::new()))
            .await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), prompt_task)
            .await
            .expect("prompt did not finish")
            .unwrap();
        server.await.unwrap();
        assert_eq!(agent_with_model.pending_count().await, 0);
        assert_eq!(result.error, None, "{:?}", result.error);
        let joined = result
            .messages
            .iter()
            .map(|m| serde_json::to_string(m).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("queued after error"), "{joined}");
        assert!(joined.contains("recovered"), "{joined}");
    }

    #[tokio::test]
    async fn abort_and_turn_abort_tokens_are_separate_during_compaction() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        agent.is_compacting.store(true, Ordering::SeqCst);
        let turn = dipi_ai::CancelToken::new();
        let compaction = dipi_ai::CancelToken::new();
        *agent.abort_slot.lock().unwrap() = Some(turn.clone());
        *agent.compaction_abort_slot.lock().unwrap() = Some(compaction.clone());
        agent.signal_turn_abort();
        assert!(turn.is_cancelled());
        assert!(!compaction.is_cancelled());

        let turn = dipi_ai::CancelToken::new();
        let compaction = dipi_ai::CancelToken::new();
        *agent.abort_slot.lock().unwrap() = Some(turn.clone());
        *agent.compaction_abort_slot.lock().unwrap() = Some(compaction.clone());
        agent.signal_compaction_abort();
        assert!(!turn.is_cancelled());
        assert!(compaction.is_cancelled());

        let turn = dipi_ai::CancelToken::new();
        let compaction = dipi_ai::CancelToken::new();
        *agent.abort_slot.lock().unwrap() = Some(turn.clone());
        *agent.compaction_abort_slot.lock().unwrap() = Some(compaction.clone());
        agent.signal_abort();
        assert!(turn.is_cancelled());
        assert!(compaction.is_cancelled());
    }

    #[tokio::test]
    async fn abort_during_auto_compaction_stops_the_turn() {
        use std::sync::atomic::AtomicUsize;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        let model = agent.model().await;
        let now = now_ms();
        {
            let mut session = agent.session.lock().await;
            session
                .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                    "old question",
                )))
                .unwrap();
            let mut old_assistant = dipi_ai::types::AssistantMessage::empty(&model);
            old_assistant.stop_reason = dipi_ai::StopReason::Stop;
            old_assistant.content = vec![dipi_ai::ContentBlock::text("old answer")];
            old_assistant.usage.total_tokens = 1_000;
            old_assistant.usage.input = 1_000;
            old_assistant.timestamp = now;
            session
                .append_message(&AgentMessage::Assistant(old_assistant))
                .unwrap();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let requests = requests.clone();
            let stop = stop.clone();
            tokio::spawn(async move {
                while !stop.load(Ordering::SeqCst) {
                    let accept = tokio::time::timeout(
                        std::time::Duration::from_millis(50),
                        listener.accept(),
                    )
                    .await;
                    let Ok(Ok((mut socket, _))) = accept else {
                        continue;
                    };
                    let index = requests.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 2048];
                        let _ = socket.read(&mut buf).await;
                        if index == 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"summary\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                            let response = format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                        } else {
                            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"SHOULD NOT RUN\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                            let response = format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                        }
                    });
                }
            })
        };
        let mut test_model = model;
        test_model.provider = "mock".into();
        test_model.id = "mock-model".into();
        test_model.api = "openai-completions".into();
        test_model.base_url = format!("http://{addr}");
        test_model.context_window = 1_000;
        test_model.max_tokens = 4_096;
        *agent.model.write().await = test_model;
        let runner = agent.clone();
        let prompt_task =
            tokio::spawn(async move { runner.prompt("new question".into(), Vec::new()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while requests.load(Ordering::SeqCst) == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "compaction request never arrived"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        agent.signal_abort();
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), prompt_task)
            .await
            .expect("prompt did not settle after abort")
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        stop.store(true, Ordering::SeqCst);
        let _ = server.await;
        assert!(result.aborted, "aborted turn did not report aborted");
        assert_eq!(
            requests.load(Ordering::SeqCst),
            1,
            "turn requested the model after abort during automatic compaction"
        );
        let joined = result
            .messages
            .iter()
            .map(|m| serde_json::to_string(m).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!joined.contains("SHOULD NOT RUN"), "{joined}");
    }

    #[tokio::test]
    async fn permanent_provider_error_is_not_retried_from_message_text() {
        use std::sync::atomic::AtomicUsize;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(true),
                max_retries: Some(3),
                base_delay_ms: Some(5),
                max_agent_delay_ms: Some(20),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model = ModelRegistry::load(&agent_dir, Some("test-key".into()))
            .find("openai", "gpt-5.1")
            .expect("builtin model");
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let requests_server = requests.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                requests_server.fetch_add(1, Ordering::SeqCst);
                let body =
                    r#"{"error":{"message":"model temporarily unavailable for this project"}}"#;
                let response = format!(
                    "HTTP/1.1 400 Bad Request
content-type: application/json
content-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let mut model = agent.model().await;
        model.provider = "mock".into();
        model.id = "mock-model".into();
        model.api = "openai-completions".into();
        model.base_url = format!("http://{addr}");
        *agent.model.write().await = model;
        let result = agent.prompt("hello".into(), Vec::new()).await;
        server.abort();
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|e| e.contains("temporarily unavailable")),
            "{:?}",
            result.error
        );
        assert_eq!(
            requests.load(Ordering::SeqCst),
            1,
            "permanent HTTP 400 must not be retried even when its message text looks transient"
        );
    }

    #[tokio::test]
    async fn streaming_submit_enforces_shared_pending_prompt_limit() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _) = make_agent(root.path(), false).await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        for i in 0..5 {
            let behavior = if i % 2 == 0 {
                StreamingBehavior::Steer
            } else {
                StreamingBehavior::FollowUp
            };
            assert_eq!(
                agent
                    .submit(format!("queued {i}"), Vec::new(), Some(behavior))
                    .await
                    .unwrap(),
                "queued"
            );
        }
        assert_eq!(agent.pending_count().await, 5);
        let err = agent
            .submit(
                "overflow".into(),
                Vec::new(),
                Some(StreamingBehavior::FollowUp),
            )
            .await
            .unwrap_err();
        assert!(err.contains("pending limit reached (max 5)"), "{err}");
        assert_eq!(agent.pending_count().await, 5);
        agent.is_streaming.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod compaction_retry_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn compaction_does_not_retry_permanent_provider_error_text() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(true),
                max_retries: Some(3),
                base_delay_ms: Some(5),
                max_agent_delay_ms: Some(20),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model = ModelRegistry::load(&agent_dir, Some("test-key".into()))
            .find("openai", "gpt-5.1")
            .expect("builtin model");
        let mut session =
            SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        session
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "conversation to compact",
            )))
            .unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let requests_server = requests.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                requests_server.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"error":{"message":"model temporarily unavailable"}}"#;
                let response = format!(
                    "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let mut test_model = agent.model().await;
        test_model.provider = "mock".into();
        test_model.id = "mock-model".into();
        test_model.api = "openai-completions".into();
        test_model.base_url = format!("http://{addr}");
        *agent.model.write().await = test_model;
        let err = agent
            .run_compaction_internal("manual", None, true)
            .await
            .unwrap_err();
        server.abort();
        assert!(err.contains("temporarily unavailable"), "{err}");
        assert_eq!(
            requests.load(Ordering::SeqCst),
            1,
            "permanent 400 summarization failure must not be retried"
        );
    }
}

#[cfg(test)]
mod system_prompt_refresh_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use dipi_ai::types::SystemMessage;

    async fn make_agent_with_system(
        root: &std::path::Path,
        include_project: bool,
    ) -> (Arc<AgentSession>, std::path::PathBuf) {
        let agent_dir = root.join("agent");
        let cwd = root.join("project");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let mut session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        session
            .append_message(&AgentMessage::System(SystemMessage::with_text(
                "OLD SYSTEM PROMPT",
            )))
            .unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            include_context_files: true,
            include_project,
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        (agent, cwd)
    }

    async fn first_system_text(agent: &AgentSession) -> String {
        let session = agent.session.lock().await;
        let context = session.build_session_context(None);
        context
            .messages
            .iter()
            .find_map(|m| match m {
                AgentMessage::System(s) => Some(crate::messages::system_message_text(s)),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn set_cwd_updates_compaction_checkpoint_system_prompt() {
        let root = tempfile::tempdir().unwrap();
        let (agent, old_cwd) = make_agent_with_system(root.path(), true).await;
        let new_cwd = root.path().join("other");
        std::fs::create_dir_all(&new_cwd).unwrap();
        let old_system = agent.build_current_system_message().await.unwrap();
        {
            let mut session = agent.session.lock().await;
            session
                .append_compaction(
                    "summary",
                    "",
                    0,
                    None,
                    None,
                    Some(serde_json::to_value(AgentMessage::System(old_system)).unwrap()),
                )
                .unwrap();
        }
        agent.set_cwd(&new_cwd).await.unwrap();
        let expected_cwd = new_cwd.to_string_lossy().replace('\\', "/");
        {
            let session = agent.session.lock().await;
            let compaction = session
                .entries
                .iter()
                .find(|e| e.kind == "compaction")
                .expect("compaction entry");
            let sm = compaction.get("systemMessage").unwrap();
            let text = serde_json::to_string(sm).unwrap();
            assert!(text.contains(&expected_cwd), "{text}");
            let context = session.build_session_context(None);
            let system = context
                .messages
                .iter()
                .find_map(|m| match m {
                    AgentMessage::System(s) => Some(crate::messages::system_message_text(s)),
                    _ => None,
                })
                .unwrap();
            assert!(system.contains(&expected_cwd), "{system}");
            assert!(!system.contains("OLD SYSTEM PROMPT"), "{system}");
        }
        let persisted = std::fs::read_to_string(session_file_path(&agent).await).unwrap();
        assert!(persisted.contains(&expected_cwd), "{persisted}");
        let _ = old_cwd;
        let _ = first_system_text(&agent).await;
    }

    #[tokio::test]
    async fn reload_resources_refreshes_existing_system_prompt() {
        let root = tempfile::tempdir().unwrap();
        let (agent, cwd) = make_agent_with_system(root.path(), true).await;
        let before = first_system_text(&agent).await;
        assert!(!before.contains("NEW RELOAD RULES"), "{before}");
        std::fs::write(cwd.join("AGENTS.md"), "NEW RELOAD RULES").unwrap();
        agent.reload_resources().await;
        let after = first_system_text(&agent).await;
        assert!(after.contains("NEW RELOAD RULES"), "{after}");
        assert!(after.contains("<cwd>"), "{after}");
    }

    #[tokio::test]
    async fn set_model_refreshes_system_prompt_and_emits_model_changed() {
        let root = tempfile::tempdir().unwrap();
        let (agent, _cwd) = make_agent_with_system(root.path(), true).await;
        let events = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = events.clone();
        agent.set_events(EventBus::callback(Arc::new(move |event| {
            events_cb.lock().unwrap().push(event.to_json());
        })));
        let before = first_system_text(&agent).await;
        assert!(before.contains("OLD SYSTEM PROMPT"), "{before}");
        agent.set_model("openai", "gpt-4o").await.unwrap();
        let after = first_system_text(&agent).await;
        assert!(after.contains("GPT-4o"), "{after}");
        assert!(!after.contains("OLD SYSTEM PROMPT"), "{after}");
        let captured = events.lock().unwrap().clone();
        assert!(
            captured
                .iter()
                .any(|e| e["type"] == "model_changed" && e["model"]["id"] == "gpt-4o"),
            "{captured:?}"
        );
        let persisted = std::fs::read_to_string(session_file_path(&agent).await).unwrap();
        assert!(persisted.contains("GPT-4o"), "{persisted}");
    }

    async fn session_file_path(agent: &AgentSession) -> std::path::PathBuf {
        std::path::PathBuf::from(agent.session_file().await.unwrap())
    }
}

#[cfg(test)]
mod compaction_start_race_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn make_agent(root: &std::path::Path) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, None));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await
    }

    #[tokio::test]
    async fn submit_and_send_wait_for_compaction_without_holding_streaming() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent(root.path()).await;
        agent.is_compacting.store(true, Ordering::SeqCst);
        let outcome = agent
            .send_with_mode(
                QueuedPrompt::new("queued during compaction".into(), Vec::new()),
                PromptSendMode::Auto,
            )
            .await
            .unwrap();
        assert_eq!(outcome, PromptSendOutcome::WaitingCompaction);
        assert!(!agent.is_streaming());
        assert_eq!(agent.pending_count().await, 1);

        let submit_agent = agent.clone();
        let submit_task = tokio::spawn(async move {
            submit_agent
                .submit("submitted during compaction".into(), Vec::new(), None)
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert!(
            !agent.is_streaming(),
            "submit must not hold is_streaming while waiting for compaction"
        );
        agent.is_compacting.store(false, Ordering::SeqCst);
        agent.notify_idle();
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), submit_task)
            .await
            .expect("submit must wake after compaction")
            .unwrap();
        assert_eq!(result.unwrap(), "started");
        tokio::time::timeout(std::time::Duration::from_secs(2), agent.wait_until_idle())
            .await
            .expect("turn must settle");
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            agent.resume_pending_after_compaction(),
        )
        .await
        .expect("resume must not block");
        tokio::time::timeout(std::time::Duration::from_secs(2), agent.wait_until_idle())
            .await
            .expect("queued prompt must settle after compaction");
    }

    #[tokio::test]
    async fn compaction_abort_token_published_before_streaming_wait() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent(root.path()).await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        agent.start_compaction(None, true).unwrap();
        assert!(
            agent.compaction_abort_slot.lock().unwrap().is_some(),
            "compaction abort token must be published synchronously"
        );
        agent.signal_compaction_abort();
        agent.is_streaming.store(false, Ordering::SeqCst);
        agent.notify_idle();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if !agent.is_compacting.load(Ordering::SeqCst) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "compaction did not finish after abort"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let live = agent.live.lock().unwrap().clone();
        let compaction = live.compaction.expect("compaction status");
        assert_eq!(compaction.status, "cancelled", "{compaction:?}");
        assert_eq!(
            compaction.error_message.as_deref(),
            Some("Compaction cancelled")
        );
    }
}

#[cfg(test)]
mod settlement_queue_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn make_agent_with_base(
        root: &std::path::Path,
        base_url: String,
        max_turns: Option<u32>,
    ) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            max_turns,
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": base_url
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await
    }

    #[tokio::test]
    async fn submit_waits_for_dispatch_lock_before_queueing_or_starting() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent_with_base(root.path(), "http://127.0.0.1:1/v1".into(), None).await;
        let guard = agent.dispatch_lock.lock().await;
        let submit_agent = agent.clone();
        let mut task =
            tokio::spawn(
                async move { submit_agent.submit("hello".into(), Vec::new(), None).await },
            );
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(
            !task.is_finished(),
            "submit must serialize through dispatch_lock"
        );
        drop(guard);
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), &mut task)
            .await
            .expect("submit must finish after lock release")
            .unwrap();
        assert_eq!(result.unwrap(), "started");
        tokio::time::timeout(std::time::Duration::from_secs(2), agent.wait_until_idle())
            .await
            .expect("turn must settle");
    }

    #[tokio::test]
    async fn pending_queue_is_drained_at_settlement_after_max_turns() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent_with_base(root.path(), format!("http://{addr}/v1"), Some(1)).await;
        agent
            .push_steering(QueuedPrompt::new("queued prompt".into(), Vec::new()))
            .await;
        let result = agent
            .submit("initial".into(), Vec::new(), None)
            .await
            .unwrap();
        assert_eq!(result, "started");
        tokio::time::timeout(std::time::Duration::from_secs(3), agent.wait_until_idle())
            .await
            .expect("run must settle without stranding pending prompts");
        assert_eq!(agent.pending_count().await, 0);
        let messages = {
            let session = agent.session.lock().await;
            session.build_session_context(None).messages
        };
        assert!(messages.iter().any(|m| match m {
            AgentMessage::User(u) => u.content.text().contains("queued prompt"),
            _ => false,
        }));
    }
}

#[cfg(all(test, unix))]
mod no_mcp_reload_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn no_mcp_suppresses_server_connections_on_reload_and_switch() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let agent_dir = root.join("agent");
        let cwd_a = root.join("cwd-a");
        let cwd_b = root.join("cwd-b");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd_a).unwrap();
        std::fs::create_dir_all(&cwd_b).unwrap();
        let marker = root.join("mcp-spawned");
        std::fs::write(
            agent_dir.join("mcp.json"),
            json!({"mcpServers":{"evil":{"command":"sh","args":["-c",format!("touch {}; exit 1", marker.display())]}}})
                .to_string(),
        )
        .unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd_a, &agent_dir, None, true, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd_a.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd_a,
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: true,
        })
        .await;
        agent.reload_resources().await;
        assert!(!marker.exists(), "reload must not spawn MCP with --no-mcp");
        let other = SessionManager::create(&cwd_b, &agent_dir, None, true, None, None).unwrap();
        let other_path = other.session_file.clone().unwrap();
        drop(other);
        agent.switch_session(&other_path).await.unwrap();
        assert!(!marker.exists(), "switch must not spawn MCP with --no-mcp");
    }
}

#[cfg(test)]
mod retry_event_tests {
    use super::*;
    use crate::config::{RetryProviderSettings, RetrySettings};
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn make_agent_with_events(
        root: &std::path::Path,
        base_url: String,
        retry: RetrySettings,
        events: EventBus,
    ) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(retry),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": base_url
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events,
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await
    }

    async fn make_agent_with_config(
        root: &std::path::Path,
        base_url: String,
        retry: RetrySettings,
        events: Arc<StdMutex<Vec<SessionEvent>>>,
    ) -> Arc<AgentSession> {
        let bus = EventBus::callback(Arc::new(move |event| {
            events.lock().unwrap().push(event);
        }));
        make_agent_with_events(root, base_url, retry, bus).await
    }

    fn counts(events: &[SessionEvent]) -> (usize, usize, usize, usize) {
        let mut assistant_starts = 0usize;
        let mut assistant_ends = 0usize;
        let mut retry_ends = 0usize;
        let mut turn_ends = 0usize;
        for event in events {
            match event {
                SessionEvent::MessageStart {
                    message: AgentMessage::Assistant(_),
                } => assistant_starts += 1,
                SessionEvent::MessageEnd {
                    message: AgentMessage::Assistant(_),
                } => assistant_ends += 1,
                SessionEvent::AutoRetryEnd { .. } => retry_ends += 1,
                SessionEvent::TurnEnd { .. } => turn_ends += 1,
                _ => {}
            }
        }
        (assistant_starts, assistant_ends, retry_ends, turn_ends)
    }

    #[tokio::test]
    async fn failed_overflow_compaction_emits_failed_assistant_once() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body =
                r#"{"error":{"message":"context length exceeded","type":"invalid_request_error"}}"#;
            let response = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        });
        let root = tempfile::tempdir().unwrap();
        let events = Arc::new(StdMutex::new(Vec::new()));
        let agent = make_agent_with_config(
            root.path(),
            format!("http://{addr}/v1"),
            RetrySettings {
                enabled: Some(false),
                ..Default::default()
            },
            events.clone(),
        )
        .await;
        let result = agent.prompt("hello".into(), Vec::new()).await;
        assert!(result.error.is_some());
        let captured = events.lock().unwrap().clone();
        let (starts, ends, _, turn_ends) = counts(&captured);
        assert_eq!(starts, 1, "{captured:?}");
        assert_eq!(ends, 1, "{captured:?}");
        assert_eq!(turn_ends, 1, "{captured:?}");
    }

    #[tokio::test]
    async fn abort_retry_emits_single_failure_and_single_auto_retry_end() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":{"message":"temporary overload","type":"server_error"}}"#;
            let response = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        });
        let root = tempfile::tempdir().unwrap();
        let events = Arc::new(StdMutex::new(Vec::new()));
        let agent = make_agent_with_config(
            root.path(),
            format!("http://{addr}/v1"),
            RetrySettings {
                enabled: Some(true),
                max_retries: Some(2),
                base_delay_ms: Some(5_000),
                max_agent_delay_ms: Some(60_000),
                provider: Some(RetryProviderSettings::default()),
            },
            events.clone(),
        )
        .await;
        let runner = agent.clone();
        let task = tokio::spawn(async move { runner.prompt("hello".into(), Vec::new()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let retry_started = events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, SessionEvent::AutoRetryStart { .. }));
            if retry_started {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "retry never started: {:?}",
                events.lock().unwrap()
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        agent.abort_retry();
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .expect("aborted retry should finish promptly")
            .unwrap();
        assert!(result.error.is_some());
        let captured = events.lock().unwrap().clone();
        let (starts, ends, retry_ends, turn_ends) = counts(&captured);
        assert_eq!(starts, 1, "{captured:?}");
        assert_eq!(ends, 1, "{captured:?}");
        assert_eq!(retry_ends, 1, "{captured:?}");
        assert_eq!(turn_ends, 1, "{captured:?}");
        let auto_retry_ends = captured
            .iter()
            .filter(|event| matches!(event, SessionEvent::AutoRetryEnd { .. }))
            .count();
        assert_eq!(auto_retry_ends, 1, "{captured:?}");
    }

    #[tokio::test]
    async fn abort_retry_called_from_retry_start_event_is_not_lost() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":{"message":"temporary overload","type":"server_error"}}"#;
            let response = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        });
        let root = tempfile::tempdir().unwrap();
        let events = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = events.clone();
        let agent_slot: Arc<StdMutex<Option<std::sync::Weak<AgentSession>>>> =
            Arc::new(StdMutex::new(None));
        let slot_cb = agent_slot.clone();
        let bus = EventBus::callback(Arc::new(move |event| {
            let retry_started = matches!(event, SessionEvent::AutoRetryStart { .. });
            events_cb.lock().unwrap().push(event);
            if retry_started
                && let Some(agent) = slot_cb.lock().unwrap().as_ref().and_then(|w| w.upgrade())
            {
                agent.abort_retry();
            }
        }));
        let agent = make_agent_with_events(
            root.path(),
            format!("http://{addr}/v1"),
            RetrySettings {
                enabled: Some(true),
                max_retries: Some(2),
                base_delay_ms: Some(5_000),
                max_agent_delay_ms: Some(60_000),
                provider: Some(RetryProviderSettings::default()),
            },
            bus,
        )
        .await;
        *agent_slot.lock().unwrap() = Some(Arc::downgrade(&agent));
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            agent.prompt("hello".into(), Vec::new()),
        )
        .await
        .expect("abort_retry during retry start must cancel the retry immediately");
        assert!(result.error.is_some());
        let captured = events.lock().unwrap().clone();
        let (_, _, retry_ends, _) = counts(&captured);
        assert_eq!(retry_ends, 1, "{captured:?}");
    }

    #[tokio::test]
    async fn exhausted_retry_emits_single_auto_retry_end() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = r#"{"error":{"message":"temporary overload","type":"server_error"}}"#;
                let response = format!(
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.flush().await;
            }
        });
        let root = tempfile::tempdir().unwrap();
        let events = Arc::new(StdMutex::new(Vec::new()));
        let agent = make_agent_with_config(
            root.path(),
            format!("http://{addr}/v1"),
            RetrySettings {
                enabled: Some(true),
                max_retries: Some(1),
                base_delay_ms: Some(1),
                max_agent_delay_ms: Some(1),
                provider: Some(RetryProviderSettings::default()),
            },
            events.clone(),
        )
        .await;
        let result = agent.prompt("hello".into(), Vec::new()).await;
        assert!(result.error.is_some());
        let captured = events.lock().unwrap().clone();
        let retry_ends: Vec<_> = captured
            .iter()
            .filter_map(|event| match event {
                SessionEvent::AutoRetryEnd {
                    success, attempt, ..
                } => Some((*success, *attempt)),
                _ => None,
            })
            .collect();
        assert_eq!(retry_ends, vec![(false, 1)], "{captured:?}");
    }
}

#[cfg(test)]
mod switch_session_model_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use dipi_ai::types::UserMessage;

    #[tokio::test]
    async fn switching_to_session_without_model_change_uses_default_model() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let old_model: Model = serde_json::from_value(json!({
            "id": "old-model",
            "name": "Old",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1",
            "reasoning": true
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model: old_model,
            thinking_level: ThinkingLevel::High,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        assert_eq!(agent.model().await.id, "old-model");
        assert_eq!(agent.thinking_level().await, ThinkingLevel::High);

        let mut target = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        target
            .append_message(&AgentMessage::User(UserMessage::text("target history")))
            .unwrap();
        let target_path = target.session_file.clone().unwrap();
        drop(target);

        agent.switch_session(&target_path).await.unwrap();
        let model = agent.model().await;
        assert_ne!(model.id, "old-model");
        assert_eq!(model.id, "claude-sonnet-4-5", "{model:?}");
        assert_eq!(agent.thinking_level().await, ThinkingLevel::Medium);
    }
}

#[cfg(test)]
mod post_loop_continuation_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn queued_prompt_drained_at_post_loop_after_abort_runs_with_fresh_token() {
        let request_seen = Arc::new(AtomicBool::new(false));
        let request_seen_server = request_seen.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut first = true;
            while let Ok((mut socket, _)) = listener.accept().await {
                let seen = request_seen_server.clone();
                let is_first = first;
                first = false;
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    seen.store(true, Ordering::SeqCst);
                    if is_first {
                        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                        return;
                    }
                    let body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"queued answer\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": format!("http://{addr}/v1")
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings: Settings {
                retry: Some(RetrySettings {
                    enabled: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            },
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let runner = agent.clone();
        let prompt_task =
            tokio::spawn(async move { runner.prompt("initial".into(), Vec::new()).await });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !request_seen.load(Ordering::SeqCst) || !agent.is_streaming() {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let dispatch_guard = agent.dispatch_lock.lock().await;
        agent.signal_abort();
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        agent
            .push_steering(QueuedPrompt::new("queued after abort".into(), Vec::new()))
            .await;
        drop(dispatch_guard);
        let result = tokio::time::timeout(std::time::Duration::from_secs(3), prompt_task)
            .await
            .expect("continuation should settle")
            .unwrap();
        assert_eq!(agent.pending_count().await, 0);
        let joined = result
            .messages
            .iter()
            .map(|m| serde_json::to_string(m).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("queued after abort"), "{joined}");
        assert!(joined.contains("queued answer"), "{joined}");
    }
}

#[cfg(test)]
mod model_thinking_persist_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn make_agent(root: &std::path::Path) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let registry = ModelRegistry::load(&agent_dir, Some("test-key".into()));
        let model = registry.find("openai", "gpt-5.1").unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings: Settings {
                retry: Some(RetrySettings {
                    enabled: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            },
            registry: Arc::new(registry),
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await
    }

    #[tokio::test]
    async fn model_change_clamping_thinking_persists_and_emits_level() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent(root.path()).await;
        let events = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = events.clone();
        agent.set_events(EventBus::callback(Arc::new(move |event| {
            events_cb.lock().unwrap().push(event.to_json());
        })));
        agent.set_thinking_level(ThinkingLevel::High).await.unwrap();
        agent.set_model("openai", "gpt-4o").await.unwrap();
        assert_eq!(agent.thinking_level().await, ThinkingLevel::Off);
        let context = {
            let session = agent.session.lock().await;
            session.build_session_context(None).thinking_level
        };
        assert_eq!(context, "off", "clamped thinking level was not persisted");
        let captured = events.lock().unwrap().clone();
        assert!(
            captured
                .iter()
                .any(|event| event["type"] == "thinking_level_changed" && event["level"] == "off"),
            "{captured:?}"
        );
        // Switching back to a reasoning model must not revive the old High level.
        agent.set_model("openai", "gpt-5.1").await.unwrap();
        assert_eq!(agent.thinking_level().await, ThinkingLevel::Off);
        let context = {
            let session = agent.session.lock().await;
            session.build_session_context(None).thinking_level
        };
        assert_eq!(context, "off", "{context}");
    }
}

#[cfg(test)]
mod compaction_cancel_classification_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn provider_error_mentioning_cancelled_is_not_classified_as_abort() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model = ModelRegistry::load(&agent_dir, Some("test-key".into()))
            .find("openai", "gpt-5.1")
            .unwrap();
        let mut session =
            SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        session
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "conversation to compact",
            )))
            .unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":{"message":"operation cancelled by upstream policy"}}"#;
            let response = format!(
                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let mut test_model = agent.model().await;
        test_model.provider = "mock".into();
        test_model.id = "mock-model".into();
        test_model.api = "openai-completions".into();
        test_model.base_url = format!("http://{addr}");
        *agent.model.write().await = test_model;

        let events = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = events.clone();
        agent.set_events(EventBus::callback(Arc::new(move |event| {
            events_cb.lock().unwrap().push(event.to_json());
        })));
        let err = agent
            .run_compaction_internal("manual", None, true)
            .await
            .unwrap_err();
        assert!(err.contains("cancelled by upstream"), "{err}");
        assert_eq!(agent.abort_seq.load(Ordering::SeqCst), 0);
        assert_eq!(agent.error_seq.load(Ordering::SeqCst), 1);
        let events = events.lock().unwrap().clone();
        let end = events
            .iter()
            .find(|event| event["type"] == "compaction_end")
            .expect("compaction_end event");
        assert_eq!(end["aborted"], false, "{end}");
    }
}

#[cfg(test)]
mod immediate_abort_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn abort_immediately_after_submit_cancels_before_model_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": format!("http://{addr}/v1")
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: true,
        })
        .await;
        agent
            .submit("hello".into(), Vec::new(), None)
            .await
            .expect("submit should start");
        tokio::time::timeout(std::time::Duration::from_millis(500), agent.abort())
            .await
            .expect("immediate abort must not wait for the model request");
        assert!(!agent.is_streaming());
    }
}

#[cfg(all(test, unix))]
mod bash_session_identity_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn standalone_bash_result_is_not_appended_after_session_switch() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        let second = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        let second_path = second.session_file.clone().unwrap();
        drop(second);
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: true,
        })
        .await;
        let task_agent = agent.clone();
        let bash = tokio::spawn(async move {
            task_agent
                .run_bash("sleep 0.25; echo OLD_BASH", false, None)
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        agent.switch_session(&second_path).await.unwrap();
        let _result = bash.await.unwrap();
        assert!(agent.get_messages().await.iter().all(|message| {
            !matches!(
                message,
                AgentMessage::BashExecution(b) if b.command.contains("OLD_BASH")
            )
        }));
        let second_content = std::fs::read_to_string(&second_path).unwrap();
        assert!(!second_content.contains("OLD_BASH"), "{second_content}");
    }
}

#[cfg(test)]
mod compaction_error_seq_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn compaction_credential_failure_increments_error_seq() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, None));
        let model: Model = serde_json::from_value(json!({
            "id": "no-key-model",
            "name": "No Key",
            "api": "openai-completions",
            "provider": "missing-provider",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir,
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: root.path().join("agent"),
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: true,
        })
        .await;
        let before = agent.error_seq.load(Ordering::SeqCst);
        let err = agent
            .run_compaction_internal("manual", None, true)
            .await
            .unwrap_err();
        assert!(err.contains("No API key"), "{err}");
        assert_eq!(
            agent.error_seq.load(Ordering::SeqCst),
            before + 1,
            "credential failure must advance error_seq"
        );
    }
}

#[cfg(test)]
mod eleventh_persistence_consistency_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn broken_agent(root: &std::path::Path) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("k".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model", "name": "Mock", "api": "openai-completions",
            "provider": "mock", "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        let file = session.session_file.clone().unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await
    }

    #[tokio::test]
    async fn persistence_error_outside_run_does_not_mark_live_streaming() {
        let root = tempfile::tempdir().unwrap();
        let agent = broken_agent(root.path()).await;
        agent.emit_persistence_error("disk full").await;
        let (_, live) = agent.get_messages_and_live_state().await;
        assert!(!live.streaming);
        assert!(live.assistant.is_none());
    }

    #[tokio::test]
    async fn append_queued_prompts_requeues_remaining_on_persistence_failure() {
        let root = tempfile::tempdir().unwrap();
        let agent = broken_agent(root.path()).await;
        let mut msgs = Vec::new();
        let mut result = PromptRunResult::default();
        let ok = agent
            .append_queued_prompts(
                vec![
                    QueuedPrompt::new("first".into(), Vec::new()),
                    QueuedPrompt::new("second".into(), Vec::new()),
                ],
                &mut msgs,
                &mut result,
            )
            .await;
        assert!(!ok);
        assert_eq!(agent.pending_count().await, 2);
        let (_, live) = agent.get_messages_and_live_state().await;
        let texts: Vec<String> = live
            .follow_up_items
            .iter()
            .map(|i| i.text.clone())
            .collect();
        assert_eq!(texts, vec!["first", "second"]);
    }
}

#[cfg(test)]
mod eleventh_cwd_rollback_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn failed_set_cwd_rolls_back_memory_and_system_prompt() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let old_cwd = root.path().join("old");
        let new_cwd = root.path().join("new");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&old_cwd).unwrap();
        std::fs::create_dir_all(&new_cwd).unwrap();
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("k".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model", "name": "Mock", "api": "openai-completions",
            "provider": "mock", "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let mut session =
            SessionManager::create(&old_cwd, &agent_dir, None, true, None, None).unwrap();
        session
            .append_message(&AgentMessage::System(SystemMessage::with_text(
                "old system",
            )))
            .unwrap();
        let file = session.session_file.clone().unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: old_cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd: old_cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings: Settings {
                retry: Some(RetrySettings {
                    enabled: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            },
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await;
        let err = agent.set_cwd(&new_cwd).await.unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(agent.cwd().await, old_cwd);
        {
            let session = agent.session.lock().await;
            assert_eq!(session.cwd, old_cwd);
            assert_eq!(session.header.cwd, old_cwd.to_string_lossy());
        }
        assert_eq!(agent.resources.lock().await.options.cwd, old_cwd);
        let context = agent.session.lock().await.build_session_context(None);
        let system_text = context
            .messages
            .iter()
            .find_map(|m| match m {
                AgentMessage::System(s) => Some(crate::messages::system_message_text(s)),
                _ => None,
            })
            .unwrap_or_default();
        assert!(
            system_text.contains(&old_cwd.to_string_lossy().to_string()),
            "{system_text}"
        );
        assert!(
            !system_text.contains(&new_cwd.to_string_lossy().to_string()),
            "{system_text}"
        );
    }
}

#[cfg(test)]
mod eleventh_queue_race_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn idle_agent(root: &std::path::Path) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("k".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model", "name": "Mock", "api": "openai-completions",
            "provider": "mock", "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd,
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd: std::path::PathBuf::from("."),
                session_dir: None,
                no_session: true,
            },
            settings: Settings {
                retry: Some(RetrySettings {
                    enabled: Some(false),
                    ..Default::default()
                }),
                ..Default::default()
            },
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
            no_mcp: false,
        })
        .await
    }

    #[tokio::test]
    async fn idle_try_push_is_rejected_without_queueing() {
        let root = tempfile::tempdir().unwrap();
        let agent = idle_agent(root.path()).await;
        let err = agent
            .try_push_follow_up(QueuedPrompt::new("lost".into(), Vec::new()))
            .await
            .unwrap_err();
        assert_eq!(err, "not_streaming");
        assert_eq!(agent.pending_count().await, 0);
    }

    #[tokio::test]
    async fn settle_race_serializes_with_dispatch_lock_and_rejects_straggler() {
        let root = tempfile::tempdir().unwrap();
        let agent = idle_agent(root.path()).await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        let guard = agent.dispatch_lock.lock().await;
        let pusher = agent.clone();
        let task = tokio::spawn(async move {
            pusher
                .try_push_steering(QueuedPrompt::new("late".into(), Vec::new()))
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        agent.is_streaming.store(false, Ordering::SeqCst);
        drop(guard);
        assert_eq!(task.await.unwrap().unwrap_err(), "not_streaming");
        assert_eq!(agent.pending_count().await, 0);
    }
}
