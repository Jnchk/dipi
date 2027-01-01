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
