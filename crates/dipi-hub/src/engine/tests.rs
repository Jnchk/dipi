use super::*;

use crate::store::{GroupRecord, RequestRecord, StoreState};
use dipi_session_api::{NotifyMode, SessionControlPolicy};

fn request(id: &str, group: &str, status: &str) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        group_id: group.into(),
        owner_session_id: Some("owner".into()),
        target_session_id: format!("target-{id}"),
        status: status.into(),
        slot_active: status == "active",
        seq: 1,
        created_at: now_ms(),
        deadline: now_ms() + 10_000,
        ..Default::default()
    }
}

fn group(id: &str, mode: &str, quorum: Option<usize>, ids: &[&str]) -> GroupRecord {
    GroupRecord {
        group_id: id.into(),
        owner_session_id: Some("owner".into()),
        mode: mode.into(),
        quorum,
        notify: NotifyMode::None,
        request_ids: ids.iter().map(|s| s.to_string()).collect(),
        status: "pending".into(),
        created_at: now_ms(),
        deadline: now_ms() + 10_000,
        ..Default::default()
    }
}

#[test]
fn group_aggregation_modes_and_cancellation() {
    let policy = SessionControlPolicy::default();
    // all: one completed + one error -> partialFailure with inbox.
    let mut state = StoreState::default();
    state
        .groups
        .insert("g-all".into(), group("g-all", "all", None, &["r1", "r2"]));
    state
        .requests
        .insert("r1".into(), request("r1", "g-all", "completed"));
    state
        .requests
        .insert("r2".into(), request("r2", "g-all", "error"));
    aggregate_group_in_state(&mut state, &policy, "g-all");
    assert_eq!(state.groups["g-all"].status, "partialFailure");
    assert!(state.groups["g-all"].inbox_id.is_some());
    assert_eq!(state.inbox.len(), 1);

    // any: first completed -> completed and other queued cancelled.
    let mut state = StoreState::default();
    state
        .groups
        .insert("g-any".into(), group("g-any", "any", None, &["r1", "r2"]));
    state
        .requests
        .insert("r1".into(), request("r1", "g-any", "completed"));
    state
        .requests
        .insert("r2".into(), request("r2", "g-any", "queued"));
    aggregate_group_in_state(&mut state, &policy, "g-any");
    assert_eq!(state.groups["g-any"].status, "completed");
    assert_eq!(state.requests["r2"].status, "cancelled");
    assert!(!state.requests["r2"].slot_active);

    // quorum: 2/3 reached with a failed target -> partialFailure.
    let mut state = StoreState::default();
    state.groups.insert(
        "g-q".into(),
        group("g-q", "quorum", Some(2), &["r1", "r2", "r3"]),
    );
    state
        .requests
        .insert("r1".into(), request("r1", "g-q", "completed"));
    state
        .requests
        .insert("r2".into(), request("r2", "g-q", "completed"));
    state
        .requests
        .insert("r3".into(), request("r3", "g-q", "aborted"));
    aggregate_group_in_state(&mut state, &policy, "g-q");
    assert_eq!(state.groups["g-q"].status, "partialFailure");

    // quorum impossible: cancel remaining queued requests.
    let mut state = StoreState::default();
    state.groups.insert(
        "g-qi".into(),
        group("g-qi", "quorum", Some(3), &["r1", "r2", "r3"]),
    );
    state
        .requests
        .insert("r1".into(), request("r1", "g-qi", "completed"));
    state
        .requests
        .insert("r2".into(), request("r2", "g-qi", "error"));
    state
        .requests
        .insert("r3".into(), request("r3", "g-qi", "queued"));
    aggregate_group_in_state(&mut state, &policy, "g-qi");
    assert_eq!(state.groups["g-qi"].status, "failed");
    assert_eq!(state.requests["r3"].status, "cancelled");

    // fail_fast on failure cancels the remaining queued target.
    let mut state = StoreState::default();
    let mut g = group("g-ff", "all", None, &["r1", "r2"]);
    g.on_target_error = Some("fail_fast".into());
    state.groups.insert("g-ff".into(), g);
    state
        .requests
        .insert("r1".into(), request("r1", "g-ff", "error"));
    state
        .requests
        .insert("r2".into(), request("r2", "g-ff", "queued"));
    aggregate_group_in_state(&mut state, &policy, "g-ff");
    assert_eq!(state.groups["g-ff"].status, "failed");
    assert_eq!(state.requests["r2"].status, "cancelled");
}

#[test]
fn cancelled_members_are_not_counted_as_success() {
    let policy = SessionControlPolicy::default();
    let mut state = StoreState::default();
    state.groups.insert(
        "g-partial".into(),
        group("g-partial", "all", None, &["r1", "r2"]),
    );
    state
        .requests
        .insert("r1".into(), request("r1", "g-partial", "completed"));
    state
        .requests
        .insert("r2".into(), request("r2", "g-partial", "cancelled"));
    aggregate_group_in_state(&mut state, &policy, "g-partial");
    assert_eq!(state.groups["g-partial"].status, "partialFailure");

    let mut state = StoreState::default();
    state
        .groups
        .insert("g-none".into(), group("g-none", "all", None, &["r1", "r2"]));
    state
        .requests
        .insert("r1".into(), request("r1", "g-none", "cancelled"));
    state
        .requests
        .insert("r2".into(), request("r2", "g-none", "cancelled"));
    aggregate_group_in_state(&mut state, &policy, "g-none");
    assert_eq!(state.groups["g-none"].status, "cancelled");
    assert!(state.groups["g-none"].cancelled);
}

#[tokio::test]
async fn recovery_cancels_ephemeral_requests_without_dispatch() {
    let root = tempfile::tempdir().unwrap();
    let agent_dir = root.path().join("agent");
    {
        let store = crate::store::ControlStore::open(&agent_dir).unwrap();
        let now = now_ms();
        store
            .mutate(|state| {
                state.requests.insert(
                    "ask-ephemeral".into(),
                    RequestRecord {
                        request_id: "ask-ephemeral".into(),
                        group_id: "ask-group".into(),
                        target_session_id: "target".into(),
                        status: "active".into(),
                        slot_active: true,
                        ephemeral: true,
                        prompt_written: false,
                        seq: 1,
                        created_at: now,
                        deadline: now + 10_000,
                        ..Default::default()
                    },
                );
                state.groups.insert(
                    "ask-group".into(),
                    GroupRecord {
                        group_id: "ask-group".into(),
                        request_ids: vec!["ask-ephemeral".into()],
                        status: "pending".into(),
                        mode: "all".into(),
                        created_at: now,
                        deadline: now + 10_000,
                        ..Default::default()
                    },
                );
                state.requests.insert(
                    "durable-queued".into(),
                    RequestRecord {
                        request_id: "durable-queued".into(),
                        group_id: "durable-group".into(),
                        target_session_id: "target".into(),
                        status: "active".into(),
                        slot_active: true,
                        prompt_written: false,
                        seq: 2,
                        created_at: now,
                        deadline: now + 10_000,
                        ..Default::default()
                    },
                );
                state.groups.insert(
                    "durable-group".into(),
                    GroupRecord {
                        group_id: "durable-group".into(),
                        request_ids: vec!["durable-queued".into()],
                        status: "pending".into(),
                        mode: "all".into(),
                        created_at: now,
                        deadline: now + 10_000,
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .unwrap();
    }
    let hub = crate::Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir),
        ..Default::default()
    })
    .await
    .unwrap();
    let snap = hub.control_store().snapshot();
    let ephemeral = &snap.requests["ask-ephemeral"];
    assert_eq!(ephemeral.status, "cancelled");
    assert!(!ephemeral.slot_active);
    assert_eq!(
        ephemeral.failure_reason.as_deref(),
        Some("server_restarted")
    );
    assert_eq!(snap.groups["ask-group"].status, "cancelled");
    let durable = &snap.requests["durable-queued"];
    assert_eq!(durable.status, "queued");
    assert!(!durable.slot_active);
    assert_eq!(snap.groups["durable-group"].status, "pending");
    hub.shutdown();
}

#[tokio::test]
async fn request_result_uses_matching_origin_summary_not_latest_run() {
    use dipi_core::agent::LastRunSummary;
    let root = tempfile::tempdir().unwrap();
    let agent_dir = root.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let hub = crate::HubBuilder::new()
        .agent_dir(Some(agent_dir))
        .build()
        .await
        .unwrap();
    let (entry, state, _) = hub
        .create_session(json!({}), root.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let sid = state["sessionId"].as_str().unwrap().to_string();
    *entry.session.last_run.lock().unwrap() = LastRunSummary {
        last_assistant_text: "WRONG later run".into(),
        finished: true,
        ..Default::default()
    };
    entry.session.request_summaries.lock().unwrap().push_back((
        "req-1".into(),
        LastRunSummary {
            last_assistant_text: "RIGHT request answer".into(),
            finished: true,
            origin_request_id: Some("req-1".into()),
            ..Default::default()
        },
    ));
    let now = now_ms();
    hub.control_store()
        .mutate(|store| {
            store.requests.insert(
                "req-1".into(),
                RequestRecord {
                    request_id: "req-1".into(),
                    group_id: "g1".into(),
                    target_session_id: sid,
                    status: "active".into(),
                    slot_active: true,
                    created_at: now,
                    deadline: now + 10_000,
                    ..Default::default()
                },
            );
            store.groups.insert(
                "g1".into(),
                GroupRecord {
                    group_id: "g1".into(),
                    mode: "all".into(),
                    request_ids: vec!["req-1".into()],
                    status: "pending".into(),
                    created_at: now,
                    deadline: now + 10_000,
                    ..Default::default()
                },
            );
            Ok(())
        })
        .unwrap();
    process_requests(&hub.inner).await.unwrap();
    let snap = hub.control_store().snapshot();
    assert_eq!(snap.requests["req-1"].status, "completed");
    assert_eq!(
        snap.requests["req-1"].result_text.as_deref(),
        Some("RIGHT request answer")
    );
    assert!(entry.session.request_summaries.lock().unwrap().is_empty());
    hub.shutdown();
    drop(hub);
}

#[test]
fn any_and_quorum_all_cancelled_finalize_as_cancelled_with_result_and_inbox() {
    let policy = SessionControlPolicy::default();
    for (mode, quorum, ids) in [
        ("any", None, vec!["r1", "r2"]),
        ("quorum", Some(2), vec!["r1", "r2"]),
    ] {
        let mut state = StoreState::default();
        state
            .groups
            .insert("g".into(), group("g", mode, quorum, &ids));
        for id in &ids {
            state
                .requests
                .insert((*id).into(), request(id, "g", "cancelled"));
        }
        aggregate_group_in_state(&mut state, &policy, "g");
        let g = &state.groups["g"];
        assert_eq!(g.status, "cancelled", "{mode}: {g:?}");
        assert!(g.cancelled, "{mode}");
        assert!(g.result.is_some(), "{mode}");
        assert!(g.result_text.is_some(), "{mode}");
        assert!(g.inbox_id.is_some(), "{mode}");
        assert_eq!(state.inbox.len(), 1, "{mode}");
    }
}

#[tokio::test]
async fn active_timeout_keeps_slot_until_target_settles_and_cleanup_clears_slot() {
    let root = tempfile::tempdir().unwrap();
    let agent_dir = root.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let hub = crate::HubBuilder::new()
        .agent_dir(Some(agent_dir))
        .build()
        .await
        .unwrap();
    let (entry, state, _) = hub
        .create_session(json!({}), root.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let sid = state["sessionId"].as_str().unwrap().to_string();
    entry
        .session
        .is_streaming
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let now = now_ms();
    hub.control_store()
        .mutate(|store| {
            store.requests.insert(
                "req-timeout".into(),
                RequestRecord {
                    request_id: "req-timeout".into(),
                    group_id: "g-timeout".into(),
                    target_session_id: sid.clone(),
                    status: "active".into(),
                    slot_active: true,
                    created_at: now - 1_000,
                    deadline: now - 1,
                    ..Default::default()
                },
            );
            store.groups.insert(
                "g-timeout".into(),
                GroupRecord {
                    group_id: "g-timeout".into(),
                    mode: "all".into(),
                    request_ids: vec!["req-timeout".into()],
                    status: "pending".into(),
                    created_at: now - 1_000,
                    deadline: now - 1,
                    ..Default::default()
                },
            );
            Ok(())
        })
        .unwrap();
    process_requests(&hub.inner).await.unwrap();
    let snap = hub.control_store().snapshot();
    assert_eq!(snap.requests["req-timeout"].status, "timed_out");
    assert!(
        snap.requests["req-timeout"].slot_active,
        "active timeout must keep the target slot while the target is still streaming"
    );
    entry
        .session
        .is_streaming
        .store(false, std::sync::atomic::Ordering::SeqCst);
    process_requests(&hub.inner).await.unwrap();
    let snap = hub.control_store().snapshot();
    assert!(!snap.requests["req-timeout"].slot_active);

    hub.control_store()
        .mutate(|store| {
            store.requests.insert(
                "req-cleanup".into(),
                RequestRecord {
                    request_id: "req-cleanup".into(),
                    group_id: "g-cleanup".into(),
                    target_session_id: "deleted-session".into(),
                    target_session_file: Some("deleted.jsonl".into()),
                    status: "active".into(),
                    slot_active: true,
                    created_at: now,
                    deadline: now + 10_000,
                    ..Default::default()
                },
            );
            store.groups.insert(
                "g-cleanup".into(),
                GroupRecord {
                    group_id: "g-cleanup".into(),
                    mode: "all".into(),
                    request_ids: vec!["req-cleanup".into()],
                    status: "pending".into(),
                    created_at: now,
                    deadline: now + 10_000,
                    ..Default::default()
                },
            );
            Ok(())
        })
        .unwrap();
    cleanup_session_control(hub.inner.as_ref(), "", Some("deleted.jsonl")).await;
    let snap = hub.control_store().snapshot();
    assert_eq!(snap.requests["req-cleanup"].status, "closed");
    assert!(
        !snap.requests["req-cleanup"].slot_active,
        "deleted-target cleanup must clear the target slot"
    );
    hub.shutdown();
    drop(hub);
    let _ = std::fs::remove_dir_all(root.path());
}

#[tokio::test]
async fn wake_on_resume_false_holds_offline_inbox_as_unread_only() {
    use crate::store::InboxRecord;
    let root = tempfile::tempdir().unwrap();
    let agent_dir = root.path().join("agent");
    let cwd = root.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let hub = crate::HubBuilder::new()
        .agent_dir(Some(agent_dir))
        .policy(SessionControlPolicy {
            wake_on_resume: Some(false),
            ..Default::default()
        })
        .build()
        .await
        .unwrap();
    let now = now_ms();
    hub.control_store()
        .mutate(|state| {
            state.inbox.push(InboxRecord {
                inbox_id: "inbox-offline".into(),
                message_id: "msg-offline".into(),
                owner_session_id: Some("owner-future".into()),
                kind: "reply".into(),
                status: "completed".into(),
                preview: "offline reply".into(),
                result_text: "offline reply".into(),
                unread: true,
                delivered: false,
                delivery_status: "pending".into(),
                notify: NotifyMode::Auto,
                created_at: now,
                expires_at: now + 60_000,
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
    let mut deferred = false;
    for _ in 0..100 {
        if hub
            .control_store()
            .snapshot()
            .inbox
            .iter()
            .any(|m| m.inbox_id == "inbox-offline" && m.deferred_offline)
        {
            deferred = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(deferred, "offline inbox record was not marked deferred");
    let options = serde_json::json!({"session_id": "owner-future", "no_session": true});
    hub.create_session(options, cwd.to_string_lossy().into_owned())
        .await
        .unwrap();
    let mut held = false;
    for _ in 0..100 {
        let snap = hub.control_store().snapshot();
        if let Some(msg) = snap.inbox.iter().find(|m| m.inbox_id == "inbox-offline")
            && msg.delivery_status == "held"
        {
            held = true;
            assert!(!msg.delivered, "{msg:?}");
            assert!(msg.unread, "{msg:?}");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(held, "offline inbox message was not held after resume");
    let entry = hub.resolve_live("owner-future").await.unwrap().0;
    let (messages, _) = entry.session.get_messages_and_live_state().await;
    assert!(
        messages.is_empty(),
        "held inbox message must not wake model: {messages:?}"
    );
    hub.shutdown();
}

#[test]
fn inbox_delivery_busy_errors_are_retryable() {
    assert!(super::inbox::inbox_delivery_retryable("queue_full"));
    assert!(super::inbox::inbox_delivery_retryable("busy_compacting"));
    assert!(super::inbox::inbox_delivery_retryable("busy_streaming"));
    assert!(super::inbox::inbox_delivery_retryable("already_streaming"));
    assert!(!super::inbox::inbox_delivery_retryable("storage_error"));
}

#[tokio::test]
async fn busy_compacting_inbox_delivery_retries_instead_of_failing() {
    use crate::store::InboxRecord;
    let root = tempfile::tempdir().unwrap();
    let agent_dir = root.path().join("agent");
    let cwd = root.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let hub = crate::HubBuilder::new()
        .agent_dir(Some(agent_dir))
        .build()
        .await
        .unwrap();
    let (entry, state, _) = hub
        .create_session(serde_json::json!({}), cwd.to_string_lossy().into_owned())
        .await
        .unwrap();
    let owner = state["sessionId"].as_str().unwrap().to_string();
    entry
        .session
        .is_compacting
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let now = now_ms();
    hub.control_store()
        .mutate(|store| {
            store.inbox.push(InboxRecord {
                inbox_id: "inbox-busy".into(),
                message_id: "msg-busy".into(),
                owner_session_id: Some(owner.clone()),
                kind: "watch_notice".into(),
                status: "satisfied".into(),
                preview: "busy notice".into(),
                result_text: "busy notice".into(),
                unread: true,
                delivered: false,
                delivery_status: "pending".into(),
                notify: NotifyMode::Steer,
                created_at: now,
                expires_at: now + 60_000,
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
    let mut retried = false;
    for _ in 0..100 {
        let snap = hub.control_store().snapshot();
        if let Some(msg) = snap.inbox.iter().find(|m| m.inbox_id == "inbox-busy")
            && msg.delivery_status == "pending_delivery"
        {
            retried = true;
            assert!(!msg.delivered, "{msg:?}");
            assert!(msg.delivery_attempts >= 1, "{msg:?}");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(retried, "busy compacting should leave delivery retryable");
    entry
        .session
        .is_compacting
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let mut delivered = false;
    for _ in 0..100 {
        let snap = hub.control_store().snapshot();
        if let Some(msg) = snap.inbox.iter().find(|m| m.inbox_id == "inbox-busy")
            && msg.delivered
            && msg.delivery_status == "delivered"
        {
            delivered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(delivered, "retried inbox message was not delivered later");
    hub.shutdown();
}

#[test]
fn inbox_prompt_uses_bounded_preview_and_read_hint_when_truncated() {
    use crate::store::InboxRecord;
    let base = InboxRecord {
        inbox_id: "inbox-large".into(),
        owner_session_id: Some("owner".into()),
        kind: "group_reply".into(),
        group_id: Some("group-1".into()),
        from_session_id: Some("target-1".into()),
        status: "completed".into(),
        preview: "short preview".into(),
        result_text: "x".repeat(200_000),
        truncated: true,
        notify: NotifyMode::Auto,
        ..Default::default()
    };
    let prompt = super::inbox::inbox_prompt(&base);
    assert!(prompt.text.contains("short preview"), "{}", prompt.text);
    assert!(
        prompt.text.contains("session_inbox_read") && prompt.text.contains("inbox-large"),
        "{}",
        prompt.text
    );
    assert!(
        prompt.text.len() < 1000,
        "prompt too large: {}",
        prompt.text.len()
    );

    let small = InboxRecord {
        preview: "small result".into(),
        result_text: "small result".into(),
        truncated: false,
        ..base
    };
    let prompt = super::inbox::inbox_prompt(&small);
    assert!(prompt.text.contains("small result"), "{}", prompt.text);
    assert!(!prompt.text.contains("session_inbox_read"));
}

#[tokio::test]
async fn watch_cleanup_preserves_terminal_history_and_marks_target_closed_for_multi_target() {
    use crate::store::{WatchRecord, WatchTargetRecord};
    let root = tempfile::tempdir().unwrap();
    let hub = crate::Hub::new(crate::HubConfig {
        default_agent_dir: Some(root.path().join("agent")),
        ..Default::default()
    })
    .await
    .unwrap();
    let target = |sid: &str, file: &str, status: &str| WatchTargetRecord {
        session_id: sid.into(),
        session_file: Some(file.into()),
        status: status.into(),
        ..Default::default()
    };
    hub.control_store()
        .mutate(|state| {
            state.watches.insert(
                "terminal".into(),
                WatchRecord {
                    watch_id: "terminal".into(),
                    owner_session_id: Some("owner".into()),
                    targets: vec![target("dead", "deleted.jsonl", "satisfied")],
                    status: "satisfied".into(),
                    ..Default::default()
                },
            );
            state.watches.insert(
                "pending".into(),
                WatchRecord {
                    watch_id: "pending".into(),
                    owner_session_id: Some("owner".into()),
                    targets: vec![
                        target("dead", "deleted.jsonl", "active"),
                        target("alive", "alive.jsonl", "active"),
                    ],
                    status: "pending".into(),
                    ..Default::default()
                },
            );
            state.watches.insert(
                "owned".into(),
                WatchRecord {
                    watch_id: "owned".into(),
                    owner_session_id: Some("dead".into()),
                    targets: vec![target("other", "other.jsonl", "active")],
                    status: "pending".into(),
                    ..Default::default()
                },
            );
            Ok(())
        })
        .unwrap();
    cleanup_session_control(hub.inner.as_ref(), "dead", Some("deleted.jsonl")).await;
    let snapshot = hub.control_store().snapshot();
    assert_eq!(snapshot.watches["terminal"].status, "satisfied");
    assert!(snapshot.watches["terminal"].result.is_none());
    assert_eq!(snapshot.watches["owned"].status, "cancelled");
    let pending = &snapshot.watches["pending"];
    assert_eq!(pending.status, "pending");
    assert_eq!(pending.targets[0].status, "targetClosed");
    assert_eq!(pending.targets[1].status, "active");
    hub.shutdown();
    hub.release_store_lock();
    drop(hub);
    let _ = std::fs::remove_dir_all(root.path());
}
