use super::*;

#[cfg(test)]
mod concurrency_tests {
    use super::*;
    use dipi_session_api::{NotifyMode, RequestSpec, RequestTarget, SessionControlPolicy};
    use std::sync::Arc;

    async fn test_hub(policy: SessionControlPolicy) -> (Arc<Hub>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .policy(policy)
            .build()
            .await
            .unwrap();
        (hub, root)
    }

    async fn create_live(hub: &Arc<Hub>, cwd: &std::path::Path) -> String {
        let (entry, state, _) = hub
            .create_session(serde_json::json!({}), cwd.to_string_lossy().into_owned())
            .await
            .unwrap();
        let _ = entry;
        state["sessionId"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn concurrent_request_idempotency_returns_same_group_without_duplicate_error() {
        let (hub, root) = test_hub(SessionControlPolicy::default()).await;
        let target = create_live(&hub, root.path()).await;
        let requester = create_live(&hub, root.path()).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let hub = hub.clone();
            let requester = requester.clone();
            let target = target.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                hub.request(
                    &Requester::agent(requester),
                    RequestSpec {
                        requests: vec![RequestTarget {
                            session_id: target,
                            message: "hello".into(),
                        }],
                        mode: dipi_session_api::AggregateMode::All,
                        quorum: None,
                        timeout_ms: Some(5_000),
                        notify: NotifyMode::None,
                        on_target_error: None,
                        idempotency_key: Some("same-key".into()),
                        owner_session_id: None,
                    },
                )
                .await
            }));
        }
        let mut group_ids = Vec::new();
        for task in tasks {
            let result = task
                .await
                .unwrap()
                .expect("idempotent request should succeed");
            group_ids.push(result.group_id);
        }
        assert!(group_ids.windows(2).all(|w| w[0] == w[1]), "{group_ids:?}");
        assert_eq!(hub.control_store().snapshot().groups.len(), 1);
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn concurrent_watch_creation_enforces_global_limit() {
        let policy = SessionControlPolicy {
            max_watches_global: Some(1),
            ..Default::default()
        };
        let (hub, root) = test_hub(policy).await;
        let target = create_live(&hub, root.path()).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let hub = hub.clone();
            let target = target.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                hub.watch(
                    &Requester::User,
                    WatchRequest {
                        targets: vec![TargetSpec {
                            session_id: target,
                            since_revision: None,
                            since_message_count: None,
                        }],
                        mode: dipi_session_api::AggregateMode::All,
                        quorum: None,
                        until: dipi_session_api::WaitUntil::RevisionChanged,
                        timeout_ms: Some(5_000),
                        notify: NotifyMode::None,
                        on_target_error: None,
                        owner_session_id: None,
                    },
                )
                .await
            }));
        }
        let mut ok = 0usize;
        let mut limited = 0usize;
        for task in tasks {
            match task.await.unwrap() {
                Ok(result) if result.watch_id.is_some() => ok += 1,
                Err(e) if e.code == "watch_limit" => limited += 1,
                other => panic!("unexpected watch result: {other:?}"),
            }
        }
        assert_eq!(ok, 1, "only one active watch should be allowed");
        assert_eq!(limited, 7);
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn cancelling_last_member_aggregates_request_group() {
        use crate::store::{GroupRecord, RequestRecord};
        let (hub, root) = test_hub(SessionControlPolicy::default()).await;
        let now = crate::store::now_ms();
        hub.control_store()
            .mutate(|state| {
                state.groups.insert(
                    "g".into(),
                    GroupRecord {
                        group_id: "g".into(),
                        mode: "all".into(),
                        request_ids: vec!["r1".into(), "r2".into()],
                        status: "pending".into(),
                        created_at: now,
                        deadline: now + 10_000,
                        ..Default::default()
                    },
                );
                state.requests.insert(
                    "r1".into(),
                    RequestRecord {
                        request_id: "r1".into(),
                        group_id: "g".into(),
                        target_session_id: "t1".into(),
                        status: "completed".into(),
                        result_text: Some("done".into()),
                        created_at: now,
                        deadline: now + 10_000,
                        finished_at: Some(now),
                        ..Default::default()
                    },
                );
                state.requests.insert(
                    "r2".into(),
                    RequestRecord {
                        request_id: "r2".into(),
                        group_id: "g".into(),
                        target_session_id: "t2".into(),
                        status: "queued".into(),
                        created_at: now,
                        deadline: now + 10_000,
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .unwrap();
        hub.request_cancel(
            &Requester::User,
            RequestStatusQuery {
                request_id: Some("r2".into()),
                group_id: None,
            },
        )
        .await
        .unwrap();
        let snap = hub.control_store().snapshot();
        assert_eq!(snap.requests["r2"].status, "cancelled");
        assert_eq!(
            snap.groups["g"].status, "partialFailure",
            "one completed + one cancelled must not report completed: {:?}",
            snap.groups["g"]
        );
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn session_reply_enforces_session_control_policy() {
        let (hub, root) = test_hub(SessionControlPolicy {
            enabled: Some(false),
            ..Default::default()
        })
        .await;
        let caller = create_live(&hub, root.path()).await;
        let err = hub
            .reply(
                &Requester::agent(caller.clone()),
                ReplySubmission {
                    request_id: "missing".into(),
                    result: json!({"ok": true}),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "forbidden", "{err:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());

        let (hub, root) = test_hub(SessionControlPolicy {
            allowed_actions: vec!["request".into()],
            ..Default::default()
        })
        .await;
        let caller = create_live(&hub, root.path()).await;
        let err = hub
            .reply(
                &Requester::agent(caller.clone()),
                ReplySubmission {
                    request_id: "missing".into(),
                    result: json!({"ok": true}),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "forbidden", "{err:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());

        let (hub, root) = test_hub(SessionControlPolicy {
            allowed_actions: vec!["reply".into()],
            ..Default::default()
        })
        .await;
        let caller = create_live(&hub, root.path()).await;
        let err = hub
            .reply(
                &Requester::agent(caller),
                ReplySubmission {
                    request_id: "missing".into(),
                    result: json!({"ok": true}),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "request_not_found", "{err:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn cancelling_sole_request_finalizes_group_with_result_inbox() {
        let (hub, root) = test_hub(SessionControlPolicy::default()).await;
        let target = create_live(&hub, root.path()).await;
        let owner = create_live(&hub, root.path()).await;
        let receipt = hub
            .request(
                &Requester::User,
                RequestSpec {
                    requests: vec![RequestTarget {
                        session_id: target,
                        message: "delegate".into(),
                    }],
                    mode: dipi_session_api::AggregateMode::Any,
                    quorum: None,
                    timeout_ms: Some(5_000),
                    notify: NotifyMode::None,
                    on_target_error: None,
                    idempotency_key: None,
                    owner_session_id: Some(owner),
                },
            )
            .await
            .unwrap();
        let request_id = receipt.requests[0].request_id.clone();
        hub.request_cancel(
            &Requester::User,
            RequestStatusQuery {
                request_id: Some(request_id),
                group_id: None,
            },
        )
        .await
        .unwrap();
        let snapshot = hub.control_store().snapshot();
        let group = &snapshot.groups[&receipt.group_id];
        assert_eq!(group.status, "cancelled");
        assert!(group.result.is_some());
        assert!(group.result_text.is_some());
        let inbox_id = group.inbox_id.clone().expect("group inbox record");
        assert!(snapshot.inbox.iter().any(|m| {
            m.inbox_id == inbox_id
                && m.kind == "group_reply"
                && m.status == "cancelled"
                && m.delivery_status == "none"
        }));
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn notify_none_abnormal_watches_record_durable_inbox_notices() {
        let (hub, root) = test_hub(SessionControlPolicy::default()).await;
        let target = create_live(&hub, root.path()).await;
        let target2 = create_live(&hub, root.path()).await;
        let owner = create_live(&hub, root.path()).await;
        let watch = hub
            .watch(
                &Requester::User,
                WatchRequest {
                    targets: vec![TargetSpec {
                        session_id: target.clone(),
                        since_revision: None,
                        since_message_count: None,
                    }],
                    mode: dipi_session_api::AggregateMode::All,
                    quorum: None,
                    until: dipi_session_api::WaitUntil::RevisionChanged,
                    timeout_ms: Some(5_000),
                    notify: NotifyMode::None,
                    on_target_error: None,
                    owner_session_id: Some(owner.clone()),
                },
            )
            .await
            .unwrap();
        let watch_id = watch.watch_id.expect("persisted watch id");
        let (entry, _) = hub.resolve_live(&target).await.unwrap();
        entry
            .session
            .error_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::engine::evaluate_watch(&hub.inner, &watch_id)
            .await
            .unwrap();
        let snapshot = hub.control_store().snapshot();
        let notices: Vec<_> = snapshot
            .inbox
            .iter()
            .filter(|m| {
                m.kind == "watch_notice" && m.watch_id.as_deref() == Some(watch_id.as_str())
            })
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].delivery_status, "none");
        assert_eq!(notices[0].notify, NotifyMode::None);
        assert_eq!(notices[0].status, "targetError");
        assert!(
            snapshot.watches[&watch_id]
                .inbox_id
                .as_deref()
                .is_some_and(|id| id == notices[0].inbox_id)
        );

        // Continue mode also records a durable abnormal notice with notify=none.
        let watch2 = hub
            .watch(
                &Requester::User,
                WatchRequest {
                    targets: vec![
                        TargetSpec {
                            session_id: target.clone(),
                            since_revision: None,
                            since_message_count: None,
                        },
                        TargetSpec {
                            session_id: target2.clone(),
                            since_revision: None,
                            since_message_count: None,
                        },
                    ],
                    mode: dipi_session_api::AggregateMode::All,
                    quorum: None,
                    until: dipi_session_api::WaitUntil::RevisionChanged,
                    timeout_ms: Some(5_000),
                    notify: NotifyMode::None,
                    on_target_error: Some(dipi_session_api::OnTargetError::Continue),
                    owner_session_id: Some(owner.clone()),
                },
            )
            .await
            .unwrap();
        let watch2_id = watch2.watch_id.expect("persisted watch2 id");
        let (entry2, _) = hub.resolve_live(&target2).await.unwrap();
        entry2
            .session
            .error_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::engine::evaluate_watch(&hub.inner, &watch2_id)
            .await
            .unwrap();
        let snapshot = hub.control_store().snapshot();
        assert!(snapshot.inbox.iter().any(|m| {
            m.kind == "watch_notice"
                && m.watch_id.as_deref() == Some(watch2_id.as_str())
                && m.status == "targetError"
                && m.delivery_status == "none"
        }));
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn idle_pending_watch_does_not_rewrite_control_store() {
        let policy = SessionControlPolicy {
            watch_poll_interval_ms: Some(50),
            ..Default::default()
        };
        let (hub, root) = test_hub(policy).await;
        let target = create_live(&hub, root.path()).await;
        let result = hub
            .watch(
                &Requester::User,
                WatchRequest {
                    targets: vec![TargetSpec {
                        session_id: target,
                        since_revision: None,
                        since_message_count: None,
                    }],
                    mode: dipi_session_api::AggregateMode::All,
                    quorum: None,
                    until: dipi_session_api::WaitUntil::RevisionChanged,
                    timeout_ms: Some(5_000),
                    notify: NotifyMode::None,
                    on_target_error: None,
                    owner_session_id: None,
                },
            )
            .await
            .unwrap();
        assert!(result.watch_id.is_some());
        let state_path = hub.control_store().state_path().to_path_buf();
        let before = std::fs::metadata(&state_path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(350));
        let after = std::fs::metadata(&state_path).unwrap().modified().unwrap();
        assert_eq!(before, after, "idle watch evaluation rewrote control state");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }

    #[tokio::test]
    async fn wait_deduplicates_targets_before_quorum_and_aggregation() {
        let (hub, root) = test_hub(SessionControlPolicy::default()).await;
        let target = create_live(&hub, root.path()).await;
        let spec = TargetSpec {
            session_id: target.clone(),
            since_revision: None,
            since_message_count: None,
        };
        let err = hub
            .wait(
                &Requester::User,
                WaitRequest {
                    targets: vec![spec.clone(), spec.clone()],
                    mode: dipi_session_api::AggregateMode::Quorum,
                    quorum: Some(2),
                    until: dipi_session_api::WaitUntil::Idle,
                    timeout_ms: Some(1_000),
                    on_target_error: None,
                },
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_argument", "{err:?}");
        let result = hub
            .wait(
                &Requester::User,
                WaitRequest {
                    targets: vec![spec.clone(), spec],
                    mode: dipi_session_api::AggregateMode::All,
                    quorum: None,
                    until: dipi_session_api::WaitUntil::Idle,
                    timeout_ms: Some(1_000),
                    on_target_error: None,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.status, "satisfied");
        assert_eq!(result.targets.len(), 1);
        assert_eq!(result.satisfied_count, 1);
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod request_policy_tests {
    use super::*;
    use dipi_session_api::{RequestStatusQuery, SessionControlPolicy};
    use std::sync::Arc;

    async fn test_hub(policy: SessionControlPolicy) -> (Arc<Hub>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .policy(policy)
            .build()
            .await
            .unwrap();
        (hub, root)
    }

    #[tokio::test]
    async fn request_status_and_cancel_enforce_action_policy() {
        let (hub, root) = test_hub(SessionControlPolicy {
            enabled: Some(false),
            ..Default::default()
        })
        .await;
        let requester = Requester::agent("caller");
        let query = RequestStatusQuery {
            request_id: Some("missing".into()),
            group_id: None,
        };
        let err = hub
            .request_status(&requester, query.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "forbidden", "{err:?}");
        let err = hub
            .request_cancel(&requester, query.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "forbidden", "{err:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());

        let (hub, root) = test_hub(SessionControlPolicy {
            allowed_actions: vec!["watch".into()],
            ..Default::default()
        })
        .await;
        let err = hub
            .request_status(&requester, query.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "forbidden", "{err:?}");
        let err = hub
            .request_cancel(&requester, query.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "forbidden", "{err:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());

        let (hub, root) = test_hub(SessionControlPolicy {
            allowed_actions: vec!["request_status".into(), "request_cancel".into()],
            ..Default::default()
        })
        .await;
        let err = hub
            .request_status(&requester, query.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "request_not_found", "{err:?}");
        let err = hub.request_cancel(&requester, query).await.unwrap_err();
        assert_eq!(err.code, "request_not_found", "{err:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod watch_owner_policy_tests {
    use super::*;
    use dipi_session_api::{NotifyMode, SessionControlPolicy, TargetSpec, WaitUntil, WatchRequest};

    #[tokio::test]
    async fn agent_watch_allowed_target_is_not_rejected_for_self_owner() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let target_mgr = dipi_session::SessionManager::create(
            &cwd,
            &agent_dir,
            None,
            true,
            Some("target1"),
            None,
        )
        .unwrap();
        let target_file = target_mgr.session_file.clone().unwrap();
        drop(target_mgr);
        let caller_mgr = dipi_session::SessionManager::create(
            &cwd,
            &agent_dir,
            None,
            true,
            Some("caller1"),
            None,
        )
        .unwrap();
        let caller_file = caller_mgr.session_file.clone().unwrap();
        drop(caller_mgr);
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .policy(SessionControlPolicy {
                allowed_targets: vec!["target1".into()],
                ..Default::default()
            })
            .build()
            .await
            .unwrap();
        hub.create_session(
            serde_json::json!({"session": target_file.to_string_lossy()}),
            cwd.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
        hub.create_session(
            serde_json::json!({"session": caller_file.to_string_lossy()}),
            cwd.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
        let result = hub
            .watch(
                &Requester::agent("caller1"),
                WatchRequest {
                    targets: vec![TargetSpec {
                        session_id: "target1".into(),
                        since_revision: None,
                        since_message_count: None,
                    }],
                    mode: dipi_session_api::AggregateMode::All,
                    quorum: None,
                    until: WaitUntil::Idle,
                    timeout_ms: Some(1_000),
                    notify: NotifyMode::None,
                    on_target_error: None,
                    owner_session_id: None,
                },
            )
            .await;
        assert!(result.is_ok(), "{result:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod idempotent_replay_tests {
    use super::*;
    use dipi_session_api::{
        AggregateMode, NotifyMode, RequestSpec, RequestTarget, SessionControlPolicy,
    };

    #[tokio::test]
    async fn idempotent_request_replay_succeeds_after_target_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .policy(SessionControlPolicy::default())
            .build()
            .await
            .unwrap();
        let create = |cwd: &std::path::Path| {
            let hub = hub.clone();
            let cwd = cwd.to_string_lossy().into_owned();
            async move {
                let (_, state, _) = hub
                    .create_session(serde_json::json!({}), cwd)
                    .await
                    .unwrap();
                state["sessionId"].as_str().unwrap().to_string()
            }
        };
        let target = create(root.path()).await;
        let requester = create(root.path()).await;
        let spec = RequestSpec {
            requests: vec![RequestTarget {
                session_id: target.clone(),
                message: "hello".into(),
            }],
            mode: AggregateMode::All,
            quorum: None,
            timeout_ms: Some(5_000),
            notify: NotifyMode::None,
            on_target_error: None,
            idempotency_key: Some("replay-key".into()),
            owner_session_id: None,
        };
        let first = hub
            .request(&Requester::agent(requester.clone()), spec.clone())
            .await
            .expect("initial request");
        hub.delete_live_by_session(&target).await;
        assert!(hub.resolve_live(&target).await.is_none());
        // A replay with a different requested mode must return the recorded
        // group's original mode rather than echoing the new spec.
        let mut replay_spec = spec;
        replay_spec.mode = AggregateMode::Any;
        let replay = hub
            .request(&Requester::agent(requester), replay_spec)
            .await
            .expect("replay after target removal");
        assert_eq!(replay.group_id, first.group_id);
        assert_eq!(replay.mode, first.mode);
        assert_eq!(replay.mode, AggregateMode::All);
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod prompt_source_header_tests {
    use super::*;
    use dipi_ai::types::AgentMessage;
    use dipi_session_api::{OutgoingMessage, SendMode, TargetSpec};

    #[tokio::test]
    async fn user_prompts_stay_verbatim_while_agent_messages_keep_source_header() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .build()
            .await
            .unwrap();
        let create = |cwd: &std::path::Path| {
            let hub = hub.clone();
            let cwd = cwd.to_string_lossy().into_owned();
            async move {
                let (_, state, _) = hub
                    .create_session(serde_json::json!({}), cwd)
                    .await
                    .unwrap();
                state["sessionId"].as_str().unwrap().to_string()
            }
        };
        let target = create(root.path()).await;
        let sender = create(root.path()).await;
        let target_spec = TargetSpec {
            session_id: target.clone(),
            since_revision: None,
            since_message_count: None,
        };
        hub.send(
            &Requester::User,
            &target_spec,
            OutgoingMessage {
                message: "local hello".into(),
                images: Vec::new(),
                client_op_id: Some("op-local".into()),
            },
            SendMode::Auto,
        )
        .await
        .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let (user_text, user_source) = loop {
            let entry = hub.resolve_live(&target).await.unwrap().0;
            if !entry.session.is_streaming() {
                let (messages, _) = entry.session.get_messages_and_live_state().await;
                if let Some((text, source)) = messages.iter().find_map(|m| match m {
                    AgentMessage::User(u) => Some((u.content.text(), u.source.clone())),
                    _ => None,
                }) {
                    break (text, source);
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("user message was not persisted");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert_eq!(user_text, "local hello");
        assert!(!user_text.contains("[dipi session message from user]"));
        assert_eq!(
            user_source
                .as_ref()
                .and_then(|source| source.get("clientOpId"))
                .and_then(serde_json::Value::as_str),
            Some("op-local")
        );

        hub.send(
            &Requester::agent(sender.clone()),
            &target_spec,
            OutgoingMessage {
                message: "agent hello".into(),
                images: Vec::new(),
                client_op_id: None,
            },
            SendMode::Auto,
        )
        .await
        .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let agent_text = loop {
            let entry = hub.resolve_live(&target).await.unwrap().0;
            if !entry.session.is_streaming() {
                let (messages, _) = entry.session.get_messages_and_live_state().await;
                if let Some(text) = messages.iter().rev().find_map(|m| match m {
                    AgentMessage::User(u) => Some(u.content.text()),
                    _ => None,
                }) && text.contains("agent hello")
                {
                    break text;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("agent message was not persisted");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert!(
            agent_text.contains("[dipi session message from "),
            "{agent_text}"
        );
        assert!(agent_text.contains("agent hello"), "{agent_text}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod ask_quota_tests {
    use super::*;
    use dipi_session_api::{OutgoingMessage, SessionControlPolicy, TargetSpec};

    #[tokio::test]
    async fn agent_ask_enforces_pending_request_quota() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .policy(SessionControlPolicy {
                max_pending_requests_per_session: Some(1),
                ..Default::default()
            })
            .build()
            .await
            .unwrap();
        let create = |cwd: &std::path::Path| {
            let hub = hub.clone();
            let cwd = cwd.to_string_lossy().into_owned();
            async move {
                let (_, state, _) = hub
                    .create_session(serde_json::json!({}), cwd)
                    .await
                    .unwrap();
                state["sessionId"].as_str().unwrap().to_string()
            }
        };
        let caller = create(&cwd).await;
        let target = create(&cwd).await;
        let now = crate::store::now_ms();
        hub.control_store()
            .mutate(|state| {
                state.requests.insert(
                    "active-r".into(),
                    crate::store::RequestRecord {
                        request_id: "active-r".into(),
                        group_id: "g".into(),
                        requester_session_id: Some(caller.clone()),
                        target_session_id: target.clone(),
                        status: "active".into(),
                        created_at: now,
                        deadline: now + 60_000,
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .unwrap();
        let err = hub
            .ask(
                &Requester::agent(caller),
                &TargetSpec {
                    session_id: target,
                    since_revision: None,
                    since_message_count: None,
                },
                OutgoingMessage {
                    message: "quota question".into(),
                    images: Vec::new(),
                    client_op_id: None,
                },
                Some(1000),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "request_limit", "{err:?}");
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod eleventh_idempotency_tests {
    use super::*;
    use dipi_session_api::{NotifyMode, RequestSpec, RequestTarget, SessionControlPolicy};
    use std::sync::Arc;

    async fn test_hub() -> (Arc<Hub>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        let hub = crate::HubBuilder::new()
            .agent_dir(Some(agent_dir))
            .policy(SessionControlPolicy::default())
            .build()
            .await
            .unwrap();
        (hub, root)
    }

    async fn create_live(hub: &Arc<Hub>, cwd: &std::path::Path) -> String {
        let (entry, state, _) = hub
            .create_session(serde_json::json!({}), cwd.to_string_lossy().into_owned())
            .await
            .unwrap();
        let _ = entry;
        state["sessionId"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn empty_and_whitespace_idempotency_keys_do_not_alias_requests() {
        let (hub, root) = test_hub().await;
        let requester = create_live(&hub, root.path()).await;
        let target = create_live(&hub, root.path()).await;
        let first = hub
            .request(
                &Requester::agent(requester),
                RequestSpec {
                    requests: vec![RequestTarget {
                        session_id: target.clone(),
                        message: "one".into(),
                    }],
                    mode: AggregateMode::All,
                    quorum: None,
                    timeout_ms: Some(5_000),
                    notify: NotifyMode::None,
                    on_target_error: None,
                    idempotency_key: Some(String::new()),
                    owner_session_id: None,
                },
            )
            .await
            .unwrap();
        let second = hub
            .request(
                &Requester::User,
                RequestSpec {
                    requests: vec![RequestTarget {
                        session_id: target,
                        message: "two".into(),
                    }],
                    mode: AggregateMode::All,
                    quorum: None,
                    timeout_ms: Some(5_000),
                    notify: NotifyMode::None,
                    on_target_error: None,
                    idempotency_key: Some("   ".into()),
                    owner_session_id: None,
                },
            )
            .await
            .unwrap();
        assert_ne!(first.group_id, second.group_id);
        assert_eq!(hub.control_store().snapshot().groups.len(), 2);
        hub.shutdown();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}
