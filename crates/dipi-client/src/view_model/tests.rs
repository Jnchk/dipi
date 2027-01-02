use super::types::*;
use super::*;
use serde_json::json;

use dipi_ai::types::AssistantMessage;

#[test]
fn patch_sync_matches_authoritative_reducer() {
    let model = dipi_ai::models::builtin_models()
        .into_iter()
        .next()
        .unwrap();
    let mut server = SessionViewModel::new("s1");
    let mut client = SessionViewModel::new("s1");
    let mut revision = 0u64;
    let mut publish =
        |server: &mut SessionViewModel, client: &mut SessionViewModel, event: SessionEvent| {
            let (ops, effects) = server.record_event(&event);
            revision += 1;
            let patch = SessionPatch {
                protocol_version: VIEW_PROTOCOL_VERSION,
                session_id: "s1".into(),
                base_revision: client.revision,
                revision,
                ops,
                effects,
            };
            let _ = client.apply_patch(&patch).expect("patch applies");
            assert_eq!(model_fingerprint(server), model_fingerprint(client));
        };
    let mut assistant = AssistantMessage::empty(&model);
    assistant.content.push(ContentBlock::text(""));
    publish(&mut server, &mut client, SessionEvent::AgentStart);
    publish(
        &mut server,
        &mut client,
        SessionEvent::MessageStart {
            message: AgentMessage::User(dipi_ai::types::UserMessage::text("hi")),
        },
    );
    publish(
        &mut server,
        &mut client,
        SessionEvent::MessageStart {
            message: AgentMessage::Assistant(assistant.clone()),
        },
    );
    assistant.content = vec![ContentBlock::text("hello")];
    publish(
        &mut server,
        &mut client,
        SessionEvent::MessageUpdate {
            message: assistant.clone(),
            event: dipi_ai::types::AssistantStreamEvent::TextDelta {
                content_index: 0,
                delta: "hello".into(),
                partial: assistant.clone(),
            },
        },
    );
    publish(
        &mut server,
        &mut client,
        SessionEvent::MessageEnd {
            message: AgentMessage::Assistant(assistant),
        },
    );
    publish(
        &mut server,
        &mut client,
        SessionEvent::ToolExecutionStart {
            tool_call_id: "t1".into(),
            tool_name: "bash".into(),
            args: json!({"command": "echo hi"}),
        },
    );
    publish(
        &mut server,
        &mut client,
        SessionEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            tool_name: "bash".into(),
            args: json!({}),
            partial_result: tool_preview_json("h", false),
        },
    );
    publish(
        &mut server,
        &mut client,
        SessionEvent::ToolExecutionUpdate {
            tool_call_id: "t1".into(),
            tool_name: "bash".into(),
            args: json!({}),
            partial_result: tool_preview_json("hi", false),
        },
    );
    publish(
        &mut server,
        &mut client,
        SessionEvent::ToolExecutionEnd {
            tool_call_id: "t1".into(),
            tool_name: "bash".into(),
            result: tool_preview_json("hi", false),
            is_error: false,
            duration_ms: Some(2),
        },
    );
    assert!(server.last_tool_preview.is_empty());
    assert!(client.last_tool_preview.is_empty());
    // Revision gap is rejected.
    let bad = SessionPatch {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 0,
        revision: 99,
        ops: vec![],
        effects: vec![],
    };
    assert!(matches!(
        client.apply_patch(&bad),
        Err(PatchError::RevisionMismatch { .. })
    ));
}

#[test]
fn compaction_events_update_meta_and_add_full_summary_item() {
    let mut view = SessionViewModel::new("s3");
    let (ops, effects) = view.record_event(&SessionEvent::CompactionStart {
        reason: "manual".into(),
    });
    assert!(view.meta.is_compacting);
    assert_eq!(
        view.meta.compaction.as_ref().map(|c| c.status.as_str()),
        Some("running")
    );
    assert!(ops.iter().any(|op| matches!(op, ViewOp::SetMeta { .. })));
    assert_eq!(effects, vec![ViewEffect::CompactionChanged]);

    let result = dipi_core::compaction::CompactionResult {
        summary: "## Goal\nkeep the full summary text".into(),
        first_kept_entry_id: "e1".into(),
        tokens_before: 12_000,
        estimated_tokens_after: Some(900),
        usage: None,
        details: None,
        context_messages: Vec::new(),
    };
    let (ops, effects) = view.record_event(&SessionEvent::CompactionEnd {
        reason: "manual".into(),
        result: Some(result),
        aborted: false,
        will_retry: false,
        error_message: None,
    });
    assert!(!view.meta.is_compacting);
    let status = view.meta.compaction.as_ref().unwrap();
    assert_eq!(status.status, "done");
    assert_eq!(status.tokens_before, Some(12_000));
    assert_eq!(status.tokens_after, Some(900));
    assert_eq!(effects, vec![ViewEffect::CompactionChanged]);
    let item = view
        .items
        .iter()
        .rev()
        .find(|item| matches!(item.kind, ViewItemKind::CompactionSummary { .. }))
        .expect("compaction summary item");
    match &item.kind {
        ViewItemKind::CompactionSummary {
            summary,
            tokens_before,
            tokens_after,
        } => {
            assert!(summary.contains("keep the full summary text"));
            assert_eq!(*tokens_before, 12_000);
            assert_eq!(*tokens_after, Some(900));
        }
        _ => unreachable!(),
    }
    assert!(ops.iter().any(|op| matches!(op, ViewOp::Upsert { .. })));
}

#[test]
fn compaction_replaces_view_items_with_projected_context() {
    let model = dipi_ai::models::builtin_models()
        .into_iter()
        .next()
        .unwrap();
    let mut view = SessionViewModel::new("s-trim");
    view.record_event(&SessionEvent::MessageStart {
        message: AgentMessage::User(dipi_ai::types::UserMessage::text("old question")),
    });
    let mut old_assistant = dipi_ai::types::AssistantMessage::empty(&model);
    old_assistant.content.push(ContentBlock::text("old answer"));
    view.record_event(&SessionEvent::MessageEnd {
        message: AgentMessage::Assistant(old_assistant),
    });
    view.record_event(&SessionEvent::CompactionStart {
        reason: "manual".into(),
    });
    let context = vec![
        AgentMessage::CompactionSummary(dipi_ai::types::CompactionSummaryMessage {
            summary: "## Goal\ncompact summary".into(),
            tokens_before: 12_000,
            timestamp: 1,
        }),
        AgentMessage::User(dipi_ai::types::UserMessage::text("kept question")),
    ];
    let result = dipi_core::compaction::CompactionResult {
        summary: "## Goal\ncompact summary".into(),
        first_kept_entry_id: "e1".into(),
        tokens_before: 12_000,
        estimated_tokens_after: Some(900),
        usage: None,
        details: None,
        context_messages: context,
    };
    let (ops, _) = view.record_event(&SessionEvent::CompactionEnd {
        reason: "manual".into(),
        result: Some(result),
        aborted: false,
        will_retry: false,
        error_message: None,
    });
    assert_eq!(view.items.len(), 2);
    assert!(
        !view
            .items
            .iter()
            .any(|i| matches!(&i.kind, ViewItemKind::User { text, .. } if text == "old question"))
    );
    assert!(matches!(
        &view.items[0].kind,
        ViewItemKind::CompactionSummary {
            tokens_before: 12000,
            tokens_after: Some(900),
            summary,
        } if summary.contains("compact summary")
    ));
    assert!(matches!(
        &view.items[1].kind,
        ViewItemKind::User { text, .. } if text == "kept question"
    ));
    // Old item removals and replacement upserts are both shipped.
    assert!(ops.iter().any(|op| matches!(op, ViewOp::Remove { .. })));
    let mut client = SessionViewModel::from_snapshot(SessionSnapshot {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s-trim".into(),
        revision: 0,
        items: vec![
            ViewItem {
                id: "m:1".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "old question".into(),
                    image_count: 0,
                    client_op_id: None,
                },
            },
            ViewItem {
                id: "m:2".into(),
                version: 1,
                kind: ViewItemKind::Info { text: "old".into() },
            },
        ],
        meta: ViewMeta::default(),
    })
    .unwrap();
    view.revision = 1;
    let patch = SessionPatch {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s-trim".into(),
        base_revision: 0,
        revision: 1,
        ops,
        effects: Vec::new(),
    };
    client.apply_patch(&patch).unwrap();
    assert_eq!(model_fingerprint(&view), model_fingerprint(&client));
}

#[test]
fn snapshot_roundtrip_preserves_items_and_meta() {
    let model = dipi_ai::models::builtin_models()
        .into_iter()
        .next()
        .unwrap();
    let mut view = SessionViewModel::new("s2");
    view.record_event(&SessionEvent::MessageStart {
        message: AgentMessage::User(dipi_ai::types::UserMessage::text("hello")),
    });
    let snapshot = view.snapshot();
    let restored = SessionViewModel::from_snapshot(snapshot).unwrap();
    assert_eq!(restored.items.len(), 1);
    assert_eq!(restored.session_id, "s2");
    let _ = model;
}

#[test]
fn model_changed_event_updates_view_meta_patch() {
    let model = dipi_ai::models::builtin_models()
        .into_iter()
        .find(|m| m.id == "gpt-4o")
        .unwrap();
    let mut server = SessionViewModel::new("s1");
    let mut client = SessionViewModel::from_snapshot(server.snapshot()).unwrap();
    let (ops, effects) = server.record_event(&SessionEvent::ModelChanged {
        model: model.clone(),
    });
    let patch = SessionPatch {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: client.revision,
        revision: 1,
        ops,
        effects,
    };
    client.apply_patch(&patch).unwrap();
    assert_eq!(client.meta.model.as_ref().unwrap()["id"], "gpt-4o");
    assert_eq!(client.meta.model.as_ref().unwrap()["provider"], "openai");
}

#[test]
fn message_to_view_item_preserves_user_client_op_id_from_source() {
    let user = AgentMessage::User(dipi_ai::types::UserMessage {
        content: MessageContent::Text("expanded".into()),
        timestamp: 1,
        source: Some(json!({"clientOpId": "op-123"})),
    });
    let item = message_to_view_item(&user, 1).unwrap();
    assert!(matches!(
        item.kind,
        ViewItemKind::User {
            client_op_id: Some(ref id),
            ..
        } if id == "op-123"
    ));
}

#[test]
fn eleventh_patch_bounds_and_saturation() {
    use super::*;
    let mut view = SessionViewModel::new("s");
    let item = ViewItem {
        id: "m:1".into(),
        version: u64::MAX,
        kind: ViewItemKind::Assistant {
            blocks: vec![ContentBlock::text("a")],
            stop_reason: dipi_ai::types::StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        },
    };
    view.items.push(item);
    let patch = SessionPatch {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s".into(),
        base_revision: 0,
        revision: 1,
        ops: vec![
            ViewOp::AppendText {
                item_id: "m:1".into(),
                content_index: 1_000_000,
                text: "far".into(),
            },
            ViewOp::AppendThinking {
                item_id: "m:1".into(),
                content_index: 2_000_000,
                text: "far".into(),
            },
            ViewOp::AppendToolArgs {
                item_id: "m:1".into(),
                content_index: 3_000_000,
                delta: "far".into(),
            },
        ],
        effects: vec![],
    };
    view.apply_patch(&patch).unwrap();
    let item = view.item("m:1").unwrap();
    assert_eq!(item.version, u64::MAX);
    assert!(matches!(&item.kind, ViewItemKind::Assistant { blocks, .. } if blocks.len() == 1));

    let snapshot = SessionSnapshot {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s".into(),
        revision: 1,
        items: vec![ViewItem {
            id: format!("m:{}", u64::MAX),
            version: 1,
            kind: ViewItemKind::Info { text: "x".into() },
        }],
        meta: ViewMeta::default(),
    };
    let mut loaded = SessionViewModel::from_snapshot(snapshot).unwrap();
    let id = loaded.alloc_id();
    assert!(id.starts_with("m:"));
}
