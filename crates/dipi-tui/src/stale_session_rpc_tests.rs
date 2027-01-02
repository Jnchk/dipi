use crate::app::TuiApp;
use dipi_client::backend::SessionBackend;
use serde_json::json;
use std::path::PathBuf;

#[test]
fn stale_session_slash_responses_do_not_mutate_new_session_ui() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, _server) = tokio::io::duplex(64);
    let remote = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(remote),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    app.current_session_id = "session-new".into();
    app.current_model_label = "mock/new-model".into();
    app.current_thinking = "low".into();
    app.bg_session
        .insert("slash_set_model#1".into(), "session-old".into());
    app.handle_rpc_result(
        "slash_set_model#1",
        Ok(json!({"provider": "mock", "id": "old-model", "name": "Old"})),
    );
    assert_eq!(app.current_model_label, "mock/new-model");
    app.bg_session
        .insert("slash_set_thinking#2".into(), "session-old".into());
    app.bg_context
        .insert("slash_set_thinking#2".into(), "high".into());
    app.handle_rpc_result("slash_set_thinking#2", Ok(json!({"level": "high"})));
    assert_eq!(app.current_thinking, "low");
    // Matching-session responses still apply.
    app.bg_session
        .insert("slash_set_model#3".into(), "session-new".into());
    app.handle_rpc_result(
        "slash_set_model#3",
        Ok(json!({"provider": "mock", "id": "new-model", "name": "New"})),
    );
    assert_eq!(app.current_model_label, "New");
}

#[test]
fn stale_prompt_failure_does_not_mutate_new_session_ui() {
    use crate::transcript::Entry;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, _server) = tokio::io::duplex(64);
    let remote = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(remote),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    app.current_session_id = "session-new".into();
    app.editor.set_text("new session draft");
    app.entries.push(Entry::User {
        text: "old prompt".into(),
        image_count: 0,
    });
    app.streaming = true;
    app.bg_session
        .insert("prompt#1".into(), "session-old".into());
    app.bg_context.insert(
        "prompt#1".into(),
        json!({"op_id": "op-old", "text": "old prompt", "delivery": "normal"}).to_string(),
    );
    app.handle_rpc_result("prompt#1", Err("target closed".into()));
    assert_eq!(app.editor.text(), "new session draft");
    assert!(app.streaming);
    assert!(matches!(
        app.entries.as_slice(),
        [Entry::User { text, .. }] if text == "old prompt"
    ));
}

#[test]
fn stale_async_attachment_restores_to_originating_session_draft_only() {
    use dipi_client::presentation::attachments::{LoadedAttachment, PendingImage};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, _server) = tokio::io::duplex(64);
    let remote = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(remote),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    app.current_session_id = "session-old".into();
    app.editor.set_text("old draft");
    let old_key = app.current_session_key();
    app.save_current_session_draft();
    app.current_session_id = "session-new".into();
    app.editor.set_text("new draft");
    app.pending_images.clear();
    app.apply_attachment_result_for_session(
        &old_key,
        Ok(LoadedAttachment::Image(PendingImage {
            name: "late.png".into(),
            mime_type: "image/png".into(),
            data: "QUJD".into(),
            size: 3,
        })),
    );
    assert!(app.pending_images.is_empty());
    assert_eq!(app.editor.text(), "new draft");
    app.current_session_id = "session-old".into();
    app.restore_current_session_draft();
    assert_eq!(app.pending_images.len(), 1);
    assert_eq!(app.pending_images[0].name, "late.png");
    assert_eq!(app.editor.text(), "old draft");
}

#[test]
fn optimistic_prompts_reconcile_repeated_text_without_dropping_confirmed_messages() {
    use crate::transcript::Entry;
    use dipi_client::view_model::{
        SessionPatch, SessionSnapshot, VIEW_PROTOCOL_VERSION, ViewItem, ViewItemKind, ViewMeta,
        ViewOp,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, _server) = tokio::io::duplex(64);
    let remote = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(remote),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    let snapshot = SessionSnapshot {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        revision: 0,
        items: vec![ViewItem {
            id: "m:1".into(),
            version: 1,
            kind: ViewItemKind::User {
                text: "same".into(),
                image_count: 0,
                client_op_id: None,
            },
        }],
        meta: ViewMeta {
            session_id: "s1".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    };
    app.apply_view_snapshot(snapshot);
    // Two local optimistic entries with identical text are registered in order.
    for (op, idx) in [("op-1", 1usize), ("op-2", 2usize)] {
        app.entries.push(Entry::User {
            text: "same".into(),
            image_count: 0,
        });
        app.optimistic_pending.push((op.into(), "same".into()));
        app.optimistic_entry_indices.insert(op.into(), idx);
    }
    let mut revision = 0u64;
    for item_id in ["m:2", "m:3"] {
        revision += 1;
        app.apply_view_patch(SessionPatch {
            protocol_version: VIEW_PROTOCOL_VERSION,
            session_id: "s1".into(),
            base_revision: revision - 1,
            revision,
            ops: vec![ViewOp::Upsert {
                item: ViewItem {
                    id: item_id.into(),
                    version: 1,
                    kind: ViewItemKind::User {
                        text: "same".into(),
                        image_count: 0,
                        client_op_id: None,
                    },
                },
            }],
            effects: vec![],
        });
    }
    assert!(app.optimistic_pending.is_empty());
    assert_eq!(app.entries.len(), 3);
    assert!(
        app.entries
            .iter()
            .all(|e| matches!(e, Entry::User { text, .. } if text == "same"))
    );
    assert_eq!(app.view_entry_indices.len(), 3);

    // A stale optimistic marker without a matching optimistic entry must not
    // remove a confirmed matching message.
    app.optimistic_pending.push(("stale".into(), "same".into()));
    app.apply_view_patch(SessionPatch {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 2,
        revision: 3,
        ops: vec![ViewOp::Upsert {
            item: ViewItem {
                id: "m:4".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "same".into(),
                    image_count: 0,
                    client_op_id: None,
                },
            },
        }],
        effects: vec![],
    });
    assert_eq!(app.entries.len(), 4);
}

#[test]
fn view_snapshot_clears_stale_optimistic_prompt_state() {
    use dipi_client::view_model::{SessionSnapshot, VIEW_PROTOCOL_VERSION, ViewMeta};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, _server) = tokio::io::duplex(64);
    let remote = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(remote),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    app.optimistic_pending
        .push(("op-old".into(), "old prompt".into()));
    app.optimistic_entry_indices.insert("op-old".into(), 0);
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s2".into(),
        revision: 1,
        items: vec![],
        meta: ViewMeta {
            session_id: "s2".into(),
            ..Default::default()
        },
    });
    assert!(app.optimistic_pending.is_empty());
    assert!(app.optimistic_entry_indices.is_empty());
}

#[test]
fn compact_rpc_failure_is_reported_and_stale_result_is_ignored() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, _server) = tokio::io::duplex(64);
    let remote = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(remote),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    app.current_session_id = "session-a".into();
    app.bg_session
        .insert("slash_compact#1".into(), "session-a".into());
    app.handle_rpc_result(
        "slash_compact#1",
        Err("already_compacting: Compaction already in progress".into()),
    );
    let notification = app
        .notifications
        .iter()
        .find(|n| n.key == crate::notifications::NotificationKey::Action)
        .expect("compact failure notification");
    assert!(
        notification
            .text
            .contains("Compaction failed to start: already_compacting"),
        "{}",
        notification.text
    );
    assert_eq!(
        notification.level,
        crate::notifications::NotificationLevel::Error
    );

    app.notifications.clear();
    app.bg_session
        .insert("slash_compact#2".into(), "session-old".into());
    app.handle_rpc_result("slash_compact#2", Ok(json!({"started": true})));
    assert!(
        app.notifications.is_empty(),
        "stale compact response should not notify: {:?}",
        app.notifications
    );
}
