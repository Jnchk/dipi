use super::prelude::*;

#[test]
fn session_event_matching_filters_stale_session_ids() {
    assert!(session_event_matches("", Some("s1")));
    assert!(session_event_matches("s1", Some("s1")));
    assert!(!session_event_matches("s1", Some("s2")));
    // Embedded/local events without a session id always apply.
    assert!(session_event_matches("s1", None));
}
#[test]
fn sidebar_layout_helpers() {
    assert_eq!(sidebar_width_for(50), 0);
    assert_eq!(sidebar_width_for(70), 20);
    assert_eq!(sidebar_width_for(80), 24);
    assert_eq!(sidebar_width_for(120), 28);
    let viewport = build_transcript(&[], 40, false, &HashMap::new(), false);
    assert!(viewport.lines.is_empty());
}
#[test]
fn view_agent_settled_effect_advances_completion_counter() {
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
    let before = app.prompt_completion_seq;
    app.apply_view_effect(dipi_client::view_model::ViewEffect::AgentSettled { aborted: false });
    assert_eq!(app.prompt_completion_seq, before + 1);
}

#[test]
fn apply_commands_data_labels_skills_with_tag_and_skips_duplicate_template() {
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
    app.apply_commands_data(&serde_json::json!({
        "commands": [
            {"name": "ponytail-audit", "description": "Skill desc", "source": "skill"},
            {"name": "ponytail-audit", "description": "Template desc", "source": "prompt"},
        ]
    }));
    let items: Vec<_> = app
        .command_items
        .iter()
        .filter(|item| item.value == "ponytail-audit")
        .collect();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "ponytail-audit [skill]");
    assert_eq!(items[0].description, "Skill desc");
}
#[test]
fn selection_is_confined_to_sidebar_or_main_pane() {
    assert_eq!(selection_pane_bounds(5, 120), (1, 28));
    assert_eq!(selection_pane_bounds(29, 120), (30, 92));
    assert_eq!(selection_pane_bounds(35, 120), (30, 92));
    assert_eq!(selection_pane_bounds(5, 50), (1, 48));
    let sidebar = format!("{:<28}", "  session one");
    let frame = vec![
        format!("{sidebar}│main text here 中文"),
        format!("{:<28}│main second line", "  session two"),
    ];
    let sidebar_sel = TextSelection {
        anchor: ScreenPos { row: 1, col: 3 },
        focus: ScreenPos { row: 2, col: 27 },
        finished: false,
        min_col: 1,
        max_col: 28,
    };
    let sidebar_text = extract_selected_text(&frame, &sidebar_sel);
    assert_eq!(sidebar_text, "session one\n  session two");
    assert!(!sidebar_text.contains('│'));
    assert!(!sidebar_text.contains("main"));
    let main_sel = TextSelection {
        anchor: ScreenPos { row: 1, col: 30 },
        focus: ScreenPos { row: 2, col: 33 },
        finished: false,
        min_col: 30,
        max_col: 80,
    };
    let main_text = extract_selected_text(&frame, &main_sel);
    assert_eq!(main_text, "main text here 中文\nmain");
    assert!(!main_text.contains('│'));
    assert!(!main_text.contains("session"));
}
#[test]
fn session_drafts_attachments_and_history_navigation_restore_consistently() {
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
    app.current_session_id = "a".into();
    app.current_session_file = "/tmp/a.jsonl".into();
    app.editor.history = vec!["first prompt".into(), "second prompt".into()];
    app.editor.history_pos = Some(0);
    app.editor.history_draft = Some("unsaved history draft".into());
    app.editor.set_text("draft line1\nline two");
    app.editor.row = 1;
    app.editor.col = 4;
    app.pending_text_files.push(PendingTextFile {
        name: "note.txt".into(),
        content: "file body".into(),
        size: 9,
        truncated: false,
    });
    app.save_current_session_draft();

    // Session B starts blank and has its own independent draft.
    app.current_session_id = "b".into();
    app.current_session_file = "/tmp/b.jsonl".into();
    app.restore_current_session_draft();
    assert!(app.editor.is_empty());
    assert!(app.pending_text_files.is_empty());
    assert_eq!(app.editor.history.len(), 2);
    assert!(app.editor.history_pos.is_none());
    app.editor.set_text("session B draft");
    app.pending_images.push(PendingImage {
        name: "shot.png".into(),
        mime_type: "image/png".into(),
        data: "QUJD".into(),
        size: 3,
    });
    app.save_current_session_draft();

    // Switching back restores A's draft, cursor, attachments, and resets
    // history navigation while preserving prompt history entries.
    app.current_session_id = "a".into();
    app.current_session_file = "/tmp/a.jsonl".into();
    app.restore_current_session_draft();
    assert_eq!(app.editor.text(), "draft line1\nline two");
    assert_eq!((app.editor.row, app.editor.col), (1, 4));
    assert_eq!(app.pending_text_files.len(), 1);
    assert_eq!(app.pending_text_files[0].name, "note.txt");
    assert!(app.pending_images.is_empty());
    assert_eq!(app.editor.history.len(), 2);
    assert!(app.editor.history_pos.is_none());
    assert!(app.editor.history_draft.is_none());

    app.current_session_id = "b".into();
    app.current_session_file = "/tmp/b.jsonl".into();
    app.restore_current_session_draft();
    assert_eq!(app.editor.text(), "session B draft");
    assert_eq!(app.pending_images.len(), 1);
    assert!(app.pending_text_files.is_empty());
}
#[test]
fn load_history_restores_pending_steer_and_queue_from_live_snapshot() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, server) = tokio::io::duplex(4096);
    let remote = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let server_task = rt.spawn(async move {
        let (read_half, mut write_half) = tokio::io::split(server);
        let mut reader = tokio::io::BufReader::new(read_half);
        let mut line = String::new();
        let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        let id = request["id"].clone();
        let response = serde_json::json!({
            "type": "response",
            "id": id,
            "success": true,
            "data": {
                "messages": [],
                "liveState": {
                    "streaming": true,
                    "tools": [],
                    "steeringItems": [{"id": "s1", "text": "queued steer"}],
                    "followUpItems": [{"id": "q1", "text": "queued queue"}]
                },
                "isStreaming": true
            }
        });
        let line = serde_json::to_string(&response).unwrap() + "\n";
        let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
        let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
    });
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(remote),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    app.current_session_id = "s".into();
    rt.block_on(app.load_history());
    rt.block_on(server_task).unwrap();
    assert_eq!(
        app.pending_prompts,
        vec![
            PendingPrompt {
                id: "s1".into(),
                kind: QueueKind::Steer,
                text: "queued steer".into()
            },
            PendingPrompt {
                id: "q1".into(),
                kind: QueueKind::Queue,
                text: "queued queue".into()
            }
        ]
    );
    assert!(app.streaming);

    // A later reconnect-equivalent reload supplies updated empty queues.
    let (client2, server2) = tokio::io::duplex(4096);
    let remote2 = {
        let _guard = rt.enter();
        dipi_client::backend::RemoteSession::from_stream(client2)
    };
    let server_task2 = rt.spawn(async move {
        let (read_half, mut write_half) = tokio::io::split(server2);
        let mut reader = tokio::io::BufReader::new(read_half);
        let mut line = String::new();
        let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        let id = request["id"].clone();
        let response = serde_json::json!({
            "type": "response",
            "id": id,
            "success": true,
            "data": {"messages": [], "liveState": {"streaming": false, "tools": []}}
        });
        let line = serde_json::to_string(&response).unwrap() + "\n";
        let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
        let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
    });
    app.backend = SessionBackend::Remote(remote2);
    rt.block_on(app.load_history());
    rt.block_on(server_task2).unwrap();
    assert!(app.pending_prompts.is_empty());
}
#[test]
fn sidebar_operations_rename_delete_and_new_are_keyboard_reachable() {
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
    let make = |id: &str, path: &str| SessionChoice {
        path: PathBuf::from(path),
        id: id.into(),
        cwd: "/tmp".into(),
        name: Some(id.into()),
        workspace_name: None,
        message_count: 1,
        first_message: String::new(),
        created: String::new(),
        streaming: false,
    };
    app.current_session_id = "a".into();
    app.current_session_file = "/tmp/a.jsonl".into();
    app.sidebar_sessions = vec![make("a", "/tmp/a.jsonl"), make("b", "/tmp/b.jsonl")];

    // Ctrl+N is reachable while the sidebar is focused.
    app.handle_key(Key::CtrlB);
    app.handle_key(Key::CtrlN);
    assert!(matches!(
        app.pending_action.take(),
        Some(SidebarAction::NewSession)
    ));

    // Ctrl+R on the selected non-current session targets its path.
    app.handle_key(Key::CtrlB);
    app.handle_key(Key::Down);
    app.handle_key(Key::CtrlR);
    assert!(!app.sidebar_focused);
    assert_eq!(app.rename_target, Some(PathBuf::from("/tmp/b.jsonl")));
    assert_eq!(app.editor.text(), "/name ");

    // Delete opens a confirmation modal for the selected session; cancel by default.
    app.handle_key(Key::CtrlB);
    app.handle_key(Key::Down);
    app.handle_key(Key::Delete);
    let modal = app
        .delete_confirm_modal
        .as_ref()
        .expect("delete confirm modal");
    assert_eq!(modal.path, PathBuf::from("/tmp/b.jsonl"));
    assert_eq!(modal.selected, 0);
    app.handle_key(Key::Enter);
    assert!(app.delete_confirm_modal.is_none());
    assert!(app.pending_delete_session.is_none());

    // Confirming with 'y' queues deletion only after explicit confirmation.
    app.handle_key(Key::CtrlB);
    app.handle_key(Key::Down);
    app.handle_key(Key::Delete);
    app.handle_key(Key::Char('y'));
    assert_eq!(
        app.pending_delete_session,
        Some(PathBuf::from("/tmp/b.jsonl"))
    );
}
#[test]
fn next_attention_shortcut_cycles_unread_and_streaming_sessions() {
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
    let make = |id: &str, path: &str, streaming: bool| SessionChoice {
        path: PathBuf::from(path),
        id: id.into(),
        cwd: "/tmp".into(),
        name: Some(id.into()),
        workspace_name: None,
        message_count: 1,
        first_message: String::new(),
        created: String::new(),
        streaming,
    };
    app.current_session_id = "a".into();
    app.current_session_file = "/tmp/a.jsonl".into();
    app.sidebar_sessions = vec![
        make("a", "/tmp/a.jsonl", true),
        make("b", "/tmp/b.jsonl", false),
        make("c", "/tmp/c.jsonl", true),
        make("d", "/tmp/d.jsonl", false),
    ];
    app.unread_sessions.insert("id:b".into());
    app.handle_key(Key::CtrlU);
    match app.pending_action.take() {
        Some(SidebarAction::SwitchSession(path)) => {
            assert_eq!(path, PathBuf::from("/tmp/b.jsonl"));
        }
        other => panic!("expected unread b, got {other:?}"),
    }
    // From b, next is streaming c (skipping current a at wrap).
    app.current_session_id = "b".into();
    app.current_session_file = "/tmp/b.jsonl".into();
    app.handle_key(Key::CtrlU);
    match app.pending_action.take() {
        Some(SidebarAction::SwitchSession(path)) => {
            assert_eq!(path, PathBuf::from("/tmp/c.jsonl"));
        }
        other => panic!("expected streaming c, got {other:?}"),
    }
    // Only the current streaming session remains: no target.
    app.current_session_id = "c".into();
    app.current_session_file = "/tmp/c.jsonl".into();
    app.unread_sessions.clear();
    app.sidebar_sessions[0].streaming = false;
    app.handle_key(Key::CtrlU);
    assert!(app.pending_action.is_none());
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("No unread or streaming sessions"))
    );
}
#[test]
fn sidebar_filter_matches_name_cwd_path_and_navigates() {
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
    app.sidebar_sessions = vec![
        SessionChoice {
            path: PathBuf::from("/tmp/sessions/work/a.jsonl"),
            id: "a".into(),
            cwd: "/tmp/project-alpha".into(),
            name: Some("Alpha".into()),
            workspace_name: Some("WS-One".into()),
            message_count: 2,
            first_message: String::new(),
            created: String::new(),
            streaming: false,
        },
        SessionChoice {
            path: PathBuf::from("/tmp/sessions/other/b.jsonl"),
            id: "b".into(),
            cwd: "/work/beta".into(),
            name: Some("Beta".into()),
            workspace_name: None,
            message_count: 3,
            first_message: String::new(),
            created: String::new(),
            streaming: false,
        },
    ];
    assert!(session_matches_filter(&app.sidebar_sessions[0], "alpha"));
    assert!(session_matches_filter(&app.sidebar_sessions[0], "ws-one"));
    assert!(session_matches_filter(
        &app.sidebar_sessions[0],
        "project-alpha"
    ));
    assert!(session_matches_filter(&app.sidebar_sessions[1], "other"));
    assert!(!session_matches_filter(&app.sidebar_sessions[1], "alpha"));
    app.handle_key(Key::CtrlB);
    for c in "beta".chars() {
        app.handle_key(Key::Char(c));
    }
    assert_eq!(app.sidebar_filter, "beta");
    assert_eq!(app.sidebar_filtered().len(), 1);
    app.handle_key(Key::Enter);
    match app.pending_action.take() {
        Some(SidebarAction::SwitchSession(path)) => {
            assert_eq!(path, PathBuf::from("/tmp/sessions/other/b.jsonl"));
        }
        other => panic!("expected switch action, got {other:?}"),
    }
    assert!(!app.sidebar_focused);
    assert!(app.sidebar_filter.is_empty());
    app.handle_key(Key::CtrlB);
    app.handle_key(Key::Char('a'));
    app.handle_key(Key::Char('l'));
    app.handle_key(Key::Char('p'));
    assert_eq!(app.sidebar_filtered().len(), 1);
    app.handle_key(Key::Esc);
    assert!(app.sidebar_focused);
    assert!(app.sidebar_filter.is_empty());
    app.handle_key(Key::Esc);
    assert!(!app.sidebar_focused);
}
#[test]
fn sidebar_keyboard_navigation_focuses_selects_opens_and_returns() {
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
    app.sidebar_sessions = vec![
        SessionChoice {
            path: PathBuf::from("/tmp/a.jsonl"),
            id: "a".into(),
            cwd: "/tmp".into(),
            name: Some("Alpha".into()),
            workspace_name: None,
            message_count: 0,
            first_message: String::new(),
            created: String::new(),
            streaming: false,
        },
        SessionChoice {
            path: PathBuf::from("/tmp/b.jsonl"),
            id: "b".into(),
            cwd: "/tmp".into(),
            name: Some("Beta".into()),
            workspace_name: None,
            message_count: 0,
            first_message: String::new(),
            created: String::new(),
            streaming: false,
        },
    ];
    // Unattached TUI: keyboard sidebar navigation must not require a session.
    assert!(!app.has_session());
    app.handle_key(Key::CtrlB);
    assert!(app.sidebar_focused);
    assert_eq!(app.sidebar_keyboard_index, 0);
    app.handle_key(Key::Up);
    assert_eq!(app.sidebar_keyboard_index, 0);
    app.handle_key(Key::Down);
    assert_eq!(app.sidebar_keyboard_index, 1);
    app.handle_key(Key::Down);
    assert_eq!(app.sidebar_keyboard_index, 1);
    app.handle_key(Key::Enter);
    assert!(!app.sidebar_focused);
    match app.pending_action.take() {
        Some(SidebarAction::SwitchSession(path)) => {
            assert_eq!(path, PathBuf::from("/tmp/b.jsonl"));
        }
        other => panic!("expected switch action, got {other:?}"),
    }
    app.handle_key(Key::CtrlB);
    assert!(app.sidebar_focused);
    app.handle_key(Key::Esc);
    assert!(!app.sidebar_focused);
}
#[test]
fn reconnect_command_sets_pending_and_reports_unavailable_without_config() {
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
    app.handle_slash_command("/help");
    let help = format!("{:?}", app.entries);
    assert!(help.contains("/reconnect"), "{help}");
    assert!(
        dipi_client::presentation::command_list::builtin_commands()
            .iter()
            .any(|c| c.value == "reconnect"),
        "command list missing reconnect"
    );
    app.handle_slash_command("/reconnect");
    assert!(app.pending_reconnect);
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("Reconnecting")),
        "{:?}",
        app.notifications
    );
}
#[test]
fn sidebar_sessions_show_streaming_and_unread_markers_within_width() {
    let session = SessionChoice {
        path: PathBuf::from("/tmp/sessions/session.jsonl"),
        id: "abcdef123456".into(),
        cwd: "/tmp".into(),
        name: Some("A very long session title".into()),
        workspace_name: None,
        message_count: 3,
        first_message: "hello".into(),
        created: String::new(),
        streaming: true,
    };
    let flags = "⠋ •";
    let (streaming_unread, _) = sidebar_session_text(&session, 28, false, true, "⠋", false);
    assert_eq!(display_width(&streaming_unread), 28, "{streaming_unread:?}");
    assert!(streaming_unread.starts_with(" ○ "), "{streaming_unread:?}");
    assert!(
        streaming_unread.ends_with(&format!("{flags}  ")),
        "{streaming_unread:?}"
    );
    assert!(
        !streaming_unread.contains("[streaming]"),
        "{streaming_unread:?}"
    );
    let spinner_col = display_width(&streaming_unread[..streaming_unread.find('⠋').unwrap()]);
    assert_eq!(spinner_col, 28 - 2 - display_width(flags));

    let short = SessionChoice {
        name: Some("Hi".into()),
        ..session.clone()
    };
    let (short_text, _) = sidebar_session_text(&short, 28, false, true, "⠋", false);
    assert!(short_text.starts_with(" ○ Hi "), "{short_text:?}");
    assert!(!short_text.contains("Hi⠋"), "{short_text:?}");
    assert!(
        short_text.ends_with(&format!("{flags}  ")),
        "{short_text:?}"
    );
    let short_spinner_col = display_width(&short_text[..short_text.find('⠋').unwrap()]);
    assert_eq!(short_spinner_col, 28 - 2 - display_width(flags));
    let labeled = SessionChoice {
        name: Some("Work".into()),
        workspace_name: Some("backend".into()),
        ..session.clone()
    };
    let (labeled_text, _) = sidebar_session_text(&labeled, 28, false, false, "⠋", false);
    assert!(
        labeled_text.starts_with(" ○ Work [backend] "),
        "{labeled_text:?}"
    );
    assert_eq!(display_width(&labeled_text), 28);
    let (unlabeled_text, _) = sidebar_session_text(&short, 28, false, false, "⠋", false);
    assert!(!unlabeled_text.contains('['), "{unlabeled_text:?}");

    let (stream_only, _) = sidebar_session_text(&session, 28, false, false, "⠋", false);
    assert!(stream_only.ends_with("⠋  "), "{stream_only:?}");
    assert_eq!(
        display_width(&stream_only[..stream_only.find('⠋').unwrap()]),
        28 - 2 - 1
    );
    let (unread_only, _) = sidebar_session_text(&session, 28, false, true, "⠋", false);
    assert!(unread_only.ends_with("•  "), "{unread_only:?}");
    assert_eq!(
        display_width(&unread_only[..unread_only.find('•').unwrap()]),
        28 - 2 - 1
    );

    let (narrow, _) = sidebar_session_text(&session, 8, false, true, "⠋", false);
    assert_eq!(display_width(&narrow), 8, "{narrow:?}");
    assert!(narrow.contains('⠋') && narrow.contains('•'), "{narrow:?}");

    let current = SessionChoice {
        streaming: false,
        ..session.clone()
    };
    let (current_text, _) = sidebar_session_text(&current, 28, true, false, "⠋", false);
    assert_eq!(display_width(&current_text), 28, "{current_text:?}");
    assert!(current_text.starts_with(" ● "), "{current_text:?}");
    assert!(!current_text.contains('⠋'), "{current_text:?}");
    assert!(!current_text.contains("[streaming]"), "{current_text:?}");
    assert!(!current_text.contains('•'), "{current_text:?}");
    let (_, hovered_style) = sidebar_session_text(&current, 28, false, false, "⠋", true);
    assert_eq!(hovered_style, SIDEBAR_HOVER_STYLE);
    let (_, current_hovered_style) = sidebar_session_text(&current, 28, true, false, "⠋", true);
    assert_eq!(current_hovered_style, SIDEBAR_CURRENT_HOVER_STYLE);
    let (_, unread_hovered_style) = sidebar_session_text(&session, 28, false, true, "⠋", true);
    assert_eq!(unread_hovered_style, SIDEBAR_UNREAD_HOVER_STYLE);

    let parsed: SessionChoice = serde_json::from_value(json!({
        "path": "/tmp/sessions/s.jsonl",
        "id": "s1",
        "isStreaming": true
    }))
    .unwrap();
    assert!(parsed.streaming);
    assert_eq!(SIDEBAR_SESSION_ITEM_HEIGHT, 2);
    assert_eq!(SIDEBAR_SESSIONS_TOP, 3);
    // A session title row plus its following blank separator row are both
    // clickable (terminal rows are 1-based + header offset 2).
    assert_eq!(sidebar_session_hit_rows(3, 20), vec![5, 6]);
    // The bottom edge clips the separator row if it falls outside the body.
    assert_eq!(sidebar_session_hit_rows(3, 4), vec![5]);
    // Heading has Sessions on the left and a precise right-aligned + button
    // kept clear of the draggable divider hit zone (last two columns).
    let (heading, hit) = render_sidebar_heading(28, false);
    assert_eq!(display_width(&strip_ansi_sequences(&heading)), 28);
    assert!(strip_ansi_sequences(&heading).starts_with(" Sessions"));
    assert!(strip_ansi_sequences(&heading).contains('+'));
    let (start, end) = hit.unwrap();
    assert!(start > 1 && end <= 26, "hit cols {start}..{end}");
    assert!(strip_ansi_sequences(&heading)[start - 1..end].contains('+'));
    let (hovered_heading, _) = render_sidebar_heading(28, true);
    assert!(hovered_heading.contains("48;5;238"));
    let (narrow, narrow_hit) = render_sidebar_heading(8, false);
    assert_eq!(display_width(&strip_ansi_sequences(&narrow)), 8);
    let (narrow_start, narrow_end) = narrow_hit.unwrap();
    assert!(
        narrow_end <= 6,
        "narrow hit cols {narrow_start}..{narrow_end}"
    );
}
#[test]
fn unattached_center_lists_title_and_session_shortcuts() {
    let lines = unattached_center_lines("/home/jinchk/project");
    let text = lines
        .iter()
        .map(|(line, _)| line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("No session selected"), "{text}");
    assert!(
        text.contains("Ctrl+N  New session (cwd ~/project)"),
        "{text}"
    );
    assert!(text.contains("Ctrl+R  Resume latest session"), "{text}");
    assert!(
        text.contains("Click a session in the sidebar to open it"),
        "{text}"
    );
}
#[test]
fn empty_unnamed_session_title_uses_creation_time_not_id_prefix() {
    let session = SessionChoice {
        path: PathBuf::from("/tmp/sessions/session.jsonl"),
        id: "01a2adad-7a44-7301-9af8-ad73758ae6da".into(),
        cwd: "/tmp".into(),
        name: None,
        workspace_name: None,
        message_count: 0,
        first_message: "(no messages)".into(),
        created: "2026-12-25T14:17:52.429Z".into(),
        streaming: false,
    };
    let title = session_display_title(&session);
    assert!(title.starts_with("Session "), "{title}");
    assert!(!title.contains("01a2adad"), "{title}");
    let (text, _) = sidebar_session_text(&session, 40, true, false, "", false);
    assert!(text.contains("Session "), "{text:?}");
    assert!(!text.contains("01a2adad"), "{text:?}");
}
#[test]
fn streaming_spinner_makes_full_braille_revolution() {
    let frames: Vec<&str> = (0..10).map(streaming_spinner).collect();
    assert_eq!(
        frames,
        vec!["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
    );
    assert_eq!(streaming_spinner(10), "⠋");
}
#[test]
fn sidebar_spinner_uses_footer_amber_without_changing_glyph_or_width() {
    let session = SessionChoice {
        path: PathBuf::from("/tmp/sessions/session.jsonl"),
        id: "abcdef123456".into(),
        cwd: "/tmp".into(),
        name: Some("Streaming session".into()),
        workspace_name: None,
        message_count: 2,
        first_message: "hello".into(),
        created: String::new(),
        streaming: true,
    };
    let spinner = "⠋";
    let (text, style) = sidebar_session_text(&session, 28, false, false, spinner, false);
    let styled = styled_sidebar_session_text(&text, style, spinner);
    assert_eq!(strip_ansi_sequences(&styled), text);
    assert!(
        styled.contains(&format!("{}{}", ACTIVITY_TRAIL_STYLES[0], spinner)),
        "{styled:?}"
    );
    assert_eq!(display_width(&strip_ansi_sequences(&styled)), 28);
    assert_eq!(SIDEBAR_SPINNER_TICK_FRAMES, 4);
    assert_eq!(
        SIDEBAR_SPINNER_TICK_FRAMES * ACTIVITY_FRAME_MS as usize,
        160
    );

    // Current rows use reverse video; the spinner must stay amber dots rather
    // than becoming a yellow cell with dark dots.
    let (current_text, current_style) =
        sidebar_session_text(&session, 28, true, false, spinner, false);
    assert_eq!(current_style, REVERSE);
    let current_styled = styled_sidebar_session_text(&current_text, current_style, spinner);
    assert_eq!(strip_ansi_sequences(&current_styled), current_text);
    assert!(
        current_styled.contains(&format!("\x1b[48;5;172m{spinner}")),
        "{current_styled:?}"
    );
    assert!(
        !current_styled.contains(&format!("{}{}", ACTIVITY_TRAIL_STYLES[0], spinner)),
        "{current_styled:?}"
    );
    let (hovered_current_text, hovered_current_style) =
        sidebar_session_text(&session, 28, true, false, spinner, true);
    assert_eq!(hovered_current_style, SIDEBAR_CURRENT_HOVER_STYLE);
    let hovered_current_styled =
        styled_sidebar_session_text(&hovered_current_text, hovered_current_style, spinner);
    assert!(
        hovered_current_styled.contains(&format!("\x1b[48;5;172m{spinner}")),
        "{hovered_current_styled:?}"
    );

    // Non-streaming rows never gain the spinner color escape.
    let idle = SessionChoice {
        streaming: false,
        ..session
    };
    let (idle_text, idle_style) = sidebar_session_text(&idle, 28, false, false, spinner, false);
    let idle_styled = if idle.streaming {
        styled_sidebar_session_text(&idle_text, idle_style, spinner)
    } else {
        fixed_style(idle_style, &idle_text, 28)
    };
    assert!(
        !idle_styled.contains(ACTIVITY_TRAIL_STYLES[0]),
        "{idle_styled:?}"
    );
}
#[test]
fn unread_marks_other_sessions_on_new_messages_and_stream_finish() {
    let make = |id: &str, message_count: usize, streaming: bool| SessionChoice {
        path: PathBuf::from(format!("/tmp/sessions/{id}.jsonl")),
        id: id.into(),
        cwd: "/tmp".into(),
        name: None,
        workspace_name: None,
        message_count,
        first_message: "hello".into(),
        created: String::new(),
        streaming,
    };
    let mut unread = HashSet::new();
    let mut seen_counts = HashMap::new();
    let mut seen_streaming = HashMap::new();
    let initial = vec![make("a", 1, false), make("b", 2, false)];
    assert!(!observe_session_unread(
        &initial,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(
        unread.is_empty(),
        "initial load must not mark sessions unread"
    );

    let b_new_message = vec![make("a", 1, false), make("b", 3, false)];
    assert!(observe_session_unread(
        &b_new_message,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(unread.contains("id:b"), "unread={unread:?}");

    // Viewing the session clears its unread mark.
    assert!(observe_session_unread(
        &b_new_message,
        "b",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(!unread.contains("id:b"), "unread={unread:?}");

    // A session in the middle of streaming must not become unread when its
    // message count grows across internal state transitions.
    let b_streaming = vec![make("a", 1, false), make("b", 3, true)];
    assert!(!observe_session_unread(
        &b_streaming,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(!unread.contains("id:b"));
    let b_streaming_more = vec![make("a", 1, false), make("b", 5, true)];
    assert!(!observe_session_unread(
        &b_streaming_more,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(
        !unread.contains("id:b"),
        "streaming progress must not mark unread: {unread:?}"
    );
    let b_finished = vec![make("a", 1, false), make("b", 6, false)];
    assert!(observe_session_unread(
        &b_finished,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(unread.contains("id:b"), "unread={unread:?}");
}
#[test]
fn next_active_session_after_delete_picks_most_recent_other_session() {
    let make = |id: &str| SessionChoice {
        path: PathBuf::from(format!("/tmp/sessions/{id}.jsonl")),
        id: id.into(),
        cwd: "/tmp".into(),
        name: None,
        workspace_name: None,
        message_count: 1,
        first_message: "hello".into(),
        created: String::new(),
        streaming: false,
    };
    // list_sessions order is newest-first.
    let sessions = vec![make("c"), make("b"), make("a")];
    assert_eq!(
        next_active_session_after_delete(&sessions, "c", "").map(|s| s.id),
        Some("b".into())
    );
    assert_eq!(
        next_active_session_after_delete(&sessions, "a", "").map(|s| s.id),
        Some("c".into())
    );
    assert!(next_active_session_after_delete(&[make("a")], "a", "").is_none());
}
#[test]
fn delete_confirm_modal_defaults_to_cancel_and_lists_both_choices() {
    let mut modal = DeleteConfirmModal {
        path: PathBuf::from("/tmp/sessions/example.jsonl"),
        label: "My session".into(),
        selected: 0,
    };
    let rows = build_delete_confirm_modal_rows(&modal, 80);
    let plain = rows
        .iter()
        .map(|(line, _, _)| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(plain.contains("Delete current session?"), "{plain}");
    assert!(plain.contains("My session"), "{plain}");
    assert!(plain.contains("/tmp/sessions/example.jsonl"), "{plain}");
    assert!(plain.contains("[ Cancel ]"), "{plain}");
    assert!(plain.contains("[ Delete session ]"), "{plain}");
    let button_row = rows
        .iter()
        .find(|(_, _, hits)| !hits.is_empty())
        .expect("button row");
    assert_eq!(button_row.2.len(), 2);
    assert_eq!(button_row.2[0].2, 0);
    assert_eq!(button_row.2[1].2, 1);
    assert!(button_row.2[0].1 < button_row.2[1].0);
    assert!(
        button_row.0.contains("48;5;81"),
        "selected cancel: {:?}",
        button_row.0
    );
    assert!(
        button_row.0.contains("38;5;203"),
        "delete danger color: {:?}",
        button_row.0
    );

    modal.selected = 1;
    let rows = build_delete_confirm_modal_rows(&modal, 80);
    let button_row = rows
        .iter()
        .find(|(_, _, hits)| !hits.is_empty())
        .expect("button row");
    assert!(
        button_row.0.contains("48;5;203"),
        "selected delete: {:?}",
        button_row.0
    );
    assert!(
        button_row.0.contains("38;5;250"),
        "unselected cancel: {:?}",
        button_row.0
    );
    let plain = strip_ansi_sequences(&button_row.0);
    assert!(plain.contains("[ Cancel ]") && plain.contains("[ Delete session ]"));
    assert!(
        plain.contains("←→ select")
            || rows
                .iter()
                .any(|(line, _, _)| strip_ansi_sequences(line).contains("←→ select"))
    );
}
#[test]
fn ctrl_e_queues_follow_up_while_streaming() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (client, server) = tokio::io::duplex(4096);
        let remote = dipi_client::backend::RemoteSession::from_stream(client);
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        let (tx, _rx) = mpsc::unbounded_channel();
        app.out_tx = Some(tx);
        app.current_session_id = "s".into();
        app.streaming = true;
        app.editor.set_text("queued prompt");
        app.handle_key(Key::CtrlE);
        assert_eq!(app.editor.text(), "");
        let (read_half, _write_half) = tokio::io::split(server);
        let mut reader = tokio::io::BufReader::new(read_half);
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
        )
        .await
        .expect("request written")
        .unwrap();
        let frame: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(frame["type"], "session_send");
        assert_eq!(frame["sessionId"], "s");
        assert_eq!(frame["message"], "queued prompt");
        assert_eq!(frame["mode"], "follow_up");
    });
}
#[test]
fn stale_compaction_rpc_response_from_other_session_is_ignored() {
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
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-new".into(),
        revision: 0,
        items: vec![],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s-new".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    });
    let mut server = SessionViewModel::new("s-new");
    let (ops, effects) = server.record_event(&SessionEvent::CompactionStart {
        reason: "manual".into(),
    });
    server.revision = 1;
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-new".into(),
        base_revision: 0,
        revision: 1,
        ops,
        effects,
    });
    assert!(app.is_compacting());

    // A delayed get_state response from the previously compacted session
    // must not overwrite the new session's running compaction status or
    // append a failure entry to its transcript.
    app.handle_rpc_result(
        "compaction#1",
        Ok(json!({
            "sessionId": "s-old",
            "compaction": {
                "id": "old-compaction",
                "reason": "manual",
                "status": "error",
                "tokensBefore": null,
                "tokensAfter": null,
                "errorMessage": "Compaction failed: Nothing to compact (session too small)"
            }
        })),
    );
    app.handle_rpc_result(
        "compaction#2",
        Ok(json!({
            "sessionId": "s-old",
            "compaction": {
                "id": "old-compaction",
                "reason": "manual",
                "status": "done",
                "tokensBefore": 1000,
                "tokensAfter": 100,
                "errorMessage": null
            }
        })),
    );
    assert!(app.is_compacting());
    let status = app.compaction_status.as_ref().expect("running status");
    assert_eq!(status.status, "running");
    assert!(
        !app.entries
            .iter()
            .any(|entry| matches!(entry, Entry::CompactionFailure { .. })),
        "stale response leaked a compaction failure into the new session"
    );
}
#[test]
fn stale_stats_and_files_rpc_responses_from_other_session_are_ignored() {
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
    app.current_session_id = "s-new".into();
    app.workspace_cwd = "/tmp".into();
    app.bg_context.insert("stats#1".into(), "s-old".into());
    app.handle_rpc_result(
        "stats#1",
        Ok(json!({
            "sessionId": "s-old",
            "contextUsage": {"tokens": 999, "contextWindow": 1000, "percent": 99.9}
        })),
    );
    assert_eq!(app.context_usage.tokens, 0);
    app.bg_context.insert("files#1".into(), "s-old".into());
    app.handle_rpc_result(
        "files#1",
        Ok(json!({
            "cwd": "/old",
            "dirs": ["old-dir"],
            "files": ["old-file"]
        })),
    );
    assert_eq!(app.workspace_cwd, "/tmp");
    assert!(app.workspace_files.is_empty());
    app.bg_context.insert("stats#2".into(), "s-new".into());
    app.handle_rpc_result(
        "stats#2",
        Ok(json!({
            "sessionId": "s-new",
            "contextUsage": {"tokens": 50, "contextWindow": 1000, "percent": 5.0}
        })),
    );
    assert_eq!(app.context_usage.tokens, 50);
}
#[test]
fn view_snapshot_and_patch_update_model_and_thinking_meta() {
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
    app.active_skills.push(ActiveSkillInfo {
        name: "stale-skill".into(),
        description: String::new(),
    });
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-model".into(),
        revision: 0,
        items: Vec::new(),
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s-model".into(),
            cwd: "/tmp".into(),
            session_name: Some("Named session".into()),
            model: Some(json!({
                "provider": "openai-go",
                "id": "gpt-x",
                "name": "GPT X"
            })),
            thinking_level: Some("high".into()),
            ..Default::default()
        },
    });
    assert_eq!(app.current_model_label, "GPT X");
    assert_eq!(app.current_thinking, "high");
    assert_eq!(app.current_session_label, "Named session");
    app.current_session_file = "old-file".into();
    app.current_session_label = "Old label".into();
    app.view.meta.session_file.clear();
    app.view.meta.session_name = None;
    app.apply_view_meta(false, None);
    assert!(app.current_session_file.is_empty());
    assert!(app.current_session_label.is_empty());
    assert_eq!(app.current_session_id, "s-model");
    assert!(
        app.active_skills.is_empty(),
        "session switch must clear stale right-panel skills before state refresh"
    );
    // Stale state responses from a previous session must not overwrite it.
    app.handle_rpc_result(
        "state#1",
        Ok(json!({
            "sessionId": "other-session",
            "model": {"provider": "x", "id": "wrong"},
            "thinkingLevel": "low"
        })),
    );
    assert_eq!(app.current_session_id, "s-model");
    assert_eq!(app.current_model_label, "GPT X");
    // Matching state refreshes right-panel aggregates.
    app.handle_rpc_result(
        "state#2",
        Ok(json!({
            "sessionId": "s-model",
            "model": {"provider": "openai-go", "id": "gpt-x", "name": "GPT X"},
            "thinkingLevel": "high",
            "sessionCreated": "2026-12-30T00:00:00Z",
            "activeSkills": [{"name": "real-skill", "description": "d"}],
            "activeMcp": [{"name": "mcp-1", "toolCount": 2}]
        })),
    );
    assert_eq!(app.active_skills.len(), 1);
    assert_eq!(app.active_skills[0].name, "real-skill");
    assert_eq!(app.active_mcp.len(), 1);
    assert_eq!(app.active_mcp[0].name, "mcp-1");
    app.render(&mut String::new());
    let frame = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(frame.contains("GPT X"), "{frame}");
    assert!(frame.contains("high"), "{frame}");

    let next_meta = dipi_client::view_model::ViewMeta {
        session_id: "s-model".into(),
        cwd: "/tmp".into(),
        model: Some(json!({
            "provider": "opencode-go",
            "id": "deepseek-v4.1-flash"
        })),
        thinking_level: Some("off".into()),
        ..Default::default()
    };
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-model".into(),
        base_revision: 0,
        revision: 1,
        ops: vec![ViewOp::SetMeta { meta: next_meta }],
        effects: Vec::new(),
    });
    assert_eq!(app.current_model_label, "opencode-go/deepseek-v4.1-flash");
    assert_eq!(app.current_thinking, "off");
}
#[test]
fn view_snapshot_patch_streaming_and_optimistic_reconciliation() {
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
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        revision: 0,
        items: vec![dipi_client::view_model::ViewItem {
            id: "m:1".into(),
            version: 1,
            kind: ViewItemKind::User {
                text: "existing".into(),
                image_count: 0,
                client_op_id: None,
            },
        }],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s1".into(),
            cwd: "/tmp".into(),
            streaming: false,
            ..Default::default()
        },
    };
    app.apply_view_snapshot(snapshot);
    assert_eq!(app.entries.len(), 1);
    assert_eq!(app.current_session_id, "s1");

    // Local optimistic entry is reconciled with the authoritative patch.
    app.optimistic_pending
        .push(("op-1".into(), "new prompt".into()));
    app.entries.push(Entry::User {
        text: "new prompt".into(),
        image_count: 0,
    });
    let patch = SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 0,
        revision: 1,
        ops: vec![
            ViewOp::Upsert {
                item: dipi_client::view_model::ViewItem {
                    id: "m:2".into(),
                    version: 1,
                    kind: ViewItemKind::User {
                        text: "new prompt".into(),
                        image_count: 0,
                        client_op_id: None,
                    },
                },
            },
            ViewOp::Upsert {
                item: dipi_client::view_model::ViewItem {
                    id: "m:3".into(),
                    version: 1,
                    kind: ViewItemKind::Assistant {
                        blocks: vec![ContentBlock::text("")],
                        stop_reason: StopReason::Pending,
                        error_message: None,
                        streaming: true,
                        tokens: 0,
                    },
                },
            },
        ],
        effects: vec![],
    };
    app.apply_view_patch(patch);
    assert!(app.optimistic_pending.is_empty());
    assert_eq!(
        app.entries
            .iter()
            .filter(|e| matches!(e, Entry::User { text, .. } if text == "new prompt"))
            .count(),
        1
    );
    assert_eq!(app.entries.len(), 3);

    let patch2 = SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 1,
        revision: 2,
        ops: vec![ViewOp::AppendText {
            item_id: "m:3".into(),
            content_index: 0,
            text: "hello".into(),
        }],
        effects: vec![],
    };
    app.apply_view_patch(patch2);
    assert!(matches!(
        &app.entries[2],
        Entry::Assistant { blocks, streaming: true, .. }
            if blocks[0].as_text() == Some("hello")
    ));
    assert_eq!(app.view.item("m:3").unwrap().version, 2);

    // Revision gap requests a fresh snapshot rather than applying.
    let gap = SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 1,
        revision: 5,
        ops: vec![],
        effects: vec![],
    };
    app.apply_view_patch(gap);
    assert!(app.needs_snapshot);

    // Patches for another session are ignored.
    app.needs_snapshot = false;
    let stale = SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "other".into(),
        base_revision: 2,
        revision: 3,
        ops: vec![ViewOp::Remove {
            item_id: "m:1".into(),
        }],
        effects: vec![],
    };
    app.apply_view_patch(stale);
    assert_eq!(app.view.items.len(), 3);
    assert!(!app.needs_snapshot);
}
#[test]
fn production_slash_commands_use_explicit_v2_names_and_session_id() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (client, server) = tokio::io::duplex(4096);
        let remote = dipi_client::backend::RemoteSession::from_stream(client);
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        let (tx, _rx) = mpsc::unbounded_channel();
        app.out_tx = Some(tx);
        app.current_session_id = "sess-v2".into();
        app.handle_slash_command("/context");
        app.handle_slash_command("/session");
        app.handle_slash_command("/models");
        let (read_half, _write_half) = tokio::io::split(server);
        let mut reader = tokio::io::BufReader::new(read_half);
        let mut seen = Vec::new();
        for _ in 0..3 {
            let mut line = String::new();
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
            )
            .await
            .expect("request written")
            .unwrap();
            let frame: Value = serde_json::from_str(line.trim()).unwrap();
            seen.push((
                frame["type"].as_str().unwrap_or("").to_string(),
                frame["sessionId"].as_str().unwrap_or("").to_string(),
            ));
        }
        seen.sort();
        let mut expected = vec![
            ("session_stats".to_string(), "sess-v2".to_string()),
            ("session_inspect".to_string(), "sess-v2".to_string()),
            ("session_models".to_string(), "sess-v2".to_string()),
        ];
        expected.sort();
        assert_eq!(seen, expected);
    });
}
#[test]
fn reconnect_opens_once_and_subscribes_to_returned_session_id() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        // Mode A: reconnect with only a session file -> one open + subscribe
        // with returned id (no duplicate open or empty id subscription).
        let (client, server) = tokio::io::duplex(4096);
        let remote = dipi_client::backend::RemoteSession::from_stream(client);
        let backend = SessionBackend::Remote(remote);
        let server_task = tokio::spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(server);
            let mut reader = tokio::io::BufReader::new(read_half);
            let mut requests = Vec::new();
            for _ in 0..2 {
                let mut line = String::new();
                let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
                let frame: Value = serde_json::from_str(line.trim()).unwrap();
                requests.push(frame.clone());
                let data = if frame["type"] == "session_open" {
                    json!({"sessionId": "canonical-file-sid", "state": {"sessionId": "canonical-file-sid"}})
                } else {
                    json!({"subscribed": true})
                };
                let response = json!({
                    "type": "response",
                    "id": frame["id"],
                    "success": true,
                    "data": data
                });
                let line = serde_json::to_string(&response).unwrap() + "\n";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
                let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
            }
            requests
        });
        let opened =
            open_and_subscribe_after_reconnect(&backend, "", "/tmp/session-a.jsonl")
                .await
                .unwrap();
        assert_eq!(opened, "canonical-file-sid");
        let requests = server_task.await.unwrap();
        assert_eq!(requests[0]["type"], "session_open");
        assert_eq!(requests[0]["sessionPath"], "/tmp/session-a.jsonl");
        assert_eq!(requests[1]["type"], "session_view_subscribe");
        assert_eq!(requests[1]["sessionId"], "canonical-file-sid");

        // Mode B: session id open fails, path fallback succeeds; subscribe
        // uses the canonical id returned by the fallback response.
        let (client, server) = tokio::io::duplex(4096);
        let remote = dipi_client::backend::RemoteSession::from_stream(client);
        let backend = SessionBackend::Remote(remote);
        let server_task = tokio::spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(server);
            let mut reader = tokio::io::BufReader::new(read_half);
            let mut requests = Vec::new();
            for idx in 0..3 {
                let mut line = String::new();
                let _ = tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await;
                let frame: Value = serde_json::from_str(line.trim()).unwrap();
                requests.push(frame.clone());
                let response = if idx == 0 {
                    json!({
                        "type": "response",
                        "id": frame["id"],
                        "success": false,
                        "error": "Session not found"
                    })
                } else if frame["type"] == "session_open" {
                    json!({
                        "type": "response",
                        "id": frame["id"],
                        "success": true,
                        "data": {"sessionId": "canonical-fallback-sid"}
                    })
                } else {
                    json!({
                        "type": "response",
                        "id": frame["id"],
                        "success": true,
                        "data": {"subscribed": true}
                    })
                };
                let line = serde_json::to_string(&response).unwrap() + "\n";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut write_half, line.as_bytes()).await;
                let _ = tokio::io::AsyncWriteExt::flush(&mut write_half).await;
            }
            requests
        });
        let opened = open_and_subscribe_after_reconnect(
            &backend,
            "requested-prefix",
            "/tmp/session-b.jsonl",
        )
        .await
        .unwrap();
        assert_eq!(opened, "canonical-fallback-sid");
        let requests = server_task.await.unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0]["type"], "session_open");
        assert_eq!(requests[0]["sessionId"], "requested-prefix");
        assert_eq!(requests[1]["type"], "session_open");
        assert_eq!(requests[1]["sessionPath"], "/tmp/session-b.jsonl");
        assert_eq!(requests[2]["type"], "session_view_subscribe");
        assert_eq!(requests[2]["sessionId"], "canonical-fallback-sid");
    });
}

#[test]
fn failed_normal_prompt_clears_streaming_and_restores_draft() {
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
    app.current_session_id = "s".into();
    app.streaming = true;
    app.entries.push(Entry::User {
        text: "hello".into(),
        image_count: 0,
    });
    app.optimistic_pending.push(("op-1".into(), "hello".into()));
    app.bg_context.insert(
        "prompt#1".into(),
        json!({"op_id": "op-1", "text": "hello", "delivery": "normal"}).to_string(),
    );
    app.bg_session.insert("prompt#1".into(), "s".into());
    app.handle_rpc_result("prompt#1", Err("send failed".into()));
    assert!(!app.streaming);
    assert!(app.optimistic_pending.is_empty());
    assert!(
        !app.entries
            .iter()
            .any(|entry| matches!(entry, Entry::User { .. }))
    );
    assert_eq!(app.editor.text(), "hello");
    assert!(app.needs_snapshot);
}

#[test]
fn compaction_rebuild_clears_optimistic_prompt_state() {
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
    app.current_session_id = "s".into();
    app.entries.push(Entry::User {
        text: "optimistic".into(),
        image_count: 0,
    });
    app.optimistic_pending
        .push(("op-1".into(), "optimistic".into()));
    app.optimistic_entry_indices.insert("op-1".into(), 0);
    app.handle_event(SessionEvent::CompactionEnd {
        reason: "manual".into(),
        result: Some(dipi_core::compaction::CompactionResult {
            summary: "summary".into(),
            first_kept_entry_id: "e".into(),
            tokens_before: 100,
            estimated_tokens_after: Some(10),
            usage: None,
            details: None,
            context_messages: vec![AgentMessage::CompactionSummary(
                dipi_ai::types::CompactionSummaryMessage {
                    summary: "summary".into(),
                    tokens_before: 100,
                    timestamp: 1,
                },
            )],
        }),
        aborted: false,
        will_retry: false,
        error_message: None,
    });
    assert!(app.optimistic_pending.is_empty());
    assert!(app.optimistic_entry_indices.is_empty());
    assert_eq!(app.entries.len(), 1);
    assert!(matches!(app.entries[0], Entry::CompactionSummary { .. }));
}

#[test]
fn unread_cursor_rebaselines_downward_after_compaction() {
    let make = |id: &str, message_count: usize| SessionChoice {
        path: PathBuf::from(format!("/tmp/sessions/{id}.jsonl")),
        id: id.into(),
        cwd: "/tmp".into(),
        name: None,
        workspace_name: None,
        message_count,
        first_message: "hello".into(),
        created: String::new(),
        streaming: false,
    };
    let mut unread = HashSet::new();
    let mut seen_counts = HashMap::new();
    let mut seen_streaming = HashMap::new();
    let initial = vec![make("a", 1), make("b", 10)];
    assert!(!observe_session_unread(
        &initial,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert_eq!(seen_counts["id:b"], 10);

    // Compaction rewrites b with fewer entries; cursor must drop and must not
    // mark the session unread by itself.
    let compacted = vec![make("a", 1), make("b", 2)];
    assert!(!observe_session_unread(
        &compacted,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert_eq!(seen_counts["id:b"], 2);
    assert!(!unread.contains("id:b"));

    // A later new message above the rebaselined cursor marks it unread again.
    let grown = vec![make("a", 1), make("b", 3)];
    assert!(observe_session_unread(
        &grown,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(unread.contains("id:b"));
}

#[test]
fn optimistic_prompt_with_text_attachment_reconciles() {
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
    app.current_session_id = "s1".into();
    let (tx, _rx) = mpsc::unbounded_channel::<crate::events::TuiMsg>();
    app.out_tx = Some(tx);
    app.pending_text_files.push(PendingTextFile {
        name: "notes.txt".into(),
        content: "secret\n".into(),
        size: 7,
        truncated: false,
    });
    {
        let _guard = rt.enter();
        app.spawn_prompt("hello".into(), PromptDelivery::Normal);
    }
    assert_eq!(app.entries.len(), 1);
    assert!(matches!(
        &app.entries[0],
        Entry::User { text, .. } if text == "hello"
    ));
    assert_eq!(app.optimistic_pending.len(), 1);
    let authoritative = "<file name=\"notes.txt\">\nsecret\n\n</file>\nhello";
    assert_eq!(app.optimistic_pending[0].1, authoritative);
    assert!(app.reconcile_optimistic_user(authoritative));
    assert!(app.entries.is_empty());
    assert!(app.optimistic_pending.is_empty());
    assert!(app.optimistic_entry_indices.is_empty());
}

#[test]
fn failed_prompt_restores_drained_attachments() {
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
    app.current_session_id = "s1".into();
    let (tx, _rx) = mpsc::unbounded_channel::<crate::events::TuiMsg>();
    app.out_tx = Some(tx);
    app.pending_text_files.push(PendingTextFile {
        name: "notes.txt".into(),
        content: "content".into(),
        size: 7,
        truncated: false,
    });
    app.pending_images.push(PendingImage {
        name: "pic.png".into(),
        mime_type: "image/png".into(),
        data: "QUJD".into(),
        size: 3,
    });
    {
        let _guard = rt.enter();
        app.spawn_prompt("hello".into(), PromptDelivery::Normal);
    }
    assert!(app.pending_text_files.is_empty());
    assert!(app.pending_images.is_empty());
    assert_eq!(app.prompt_draft_backups.len(), 1);
    let context = app.bg_context.get("prompt#1").cloned().unwrap();
    let parsed: Value = serde_json::from_str(&context).unwrap();
    let op_id = parsed["op_id"].as_str().unwrap();
    assert!(app.prompt_draft_backups.contains_key(op_id));
    app.handle_rpc_result("prompt#1", Err("send failed".into()));
    assert_eq!(app.editor.text(), "hello");
    assert_eq!(app.pending_text_files.len(), 1);
    assert_eq!(app.pending_text_files[0].name, "notes.txt");
    assert_eq!(app.pending_images.len(), 1);
    assert_eq!(app.pending_images[0].data, "QUJD");
    assert!(app.prompt_draft_backups.is_empty());
    assert!(app.editor.text() == "hello");
}

#[test]
fn delete_confirm_modal_hit_columns_are_main_pane_absolute() {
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
    app.current_session_id = "s1".into();
    app.layout_prefs.sidebar_width = Some(24);
    app.delete_confirm_modal = Some(DeleteConfirmModal {
        path: PathBuf::from("/tmp/sessions/example.jsonl"),
        label: "My session".into(),
        selected: 0,
    });
    let mut out = String::new();
    app.render(&mut out);
    let (row, start, end, _idx) = app
        .delete_confirm_hit_rows
        .iter()
        .copied()
        .find(|(_, _, _, idx)| *idx == 0)
        .expect("cancel hit");
    let line = strip_ansi_sequences(&app.prev_frame[row - 1]);
    let byte = line.find("[ Cancel ]").expect("visible cancel button");
    let visible_col = display_width(&line[..byte]) + 1;
    assert_eq!(
        (start, end),
        (visible_col, visible_col + display_width("[ Cancel ]") - 1),
        "hit row {row} line {line:?}"
    );
    app.handle_click(visible_col, row);
    assert!(app.delete_confirm_modal.is_none());
    assert!(app.pending_delete_session.is_none());
}

#[test]
fn modal_consumes_mouse_events_without_underlying_selection_or_drag() {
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
    app.current_session_id = "s1".into();
    app.layout_prefs.sidebar_width = Some(24);
    app.delete_confirm_modal = Some(DeleteConfirmModal {
        path: PathBuf::from("/tmp/sessions/example.jsonl"),
        label: "My session".into(),
        selected: 0,
    });
    app.render(&mut String::new());
    app.handle_key(Key::MouseDown { x: 40, y: 6 });
    assert!(app.selection.is_none(), "modal must block selection start");
    app.handle_key(Key::MouseDrag { x: 48, y: 8 });
    assert!(app.selection.is_none(), "modal must block selection drag");
    assert!(app.resize_drag.is_none(), "modal must block divider drag");

    let (row, start, end, _idx) = app
        .delete_confirm_hit_rows
        .iter()
        .copied()
        .find(|(_, _, _, idx)| *idx == 0)
        .expect("cancel hit");
    app.handle_key(Key::MouseUp {
        x: (start + end) / 2,
        y: row,
    });
    assert!(app.delete_confirm_modal.is_none());
    assert!(app.pending_delete_session.is_none());
}

#[test]
fn zero_session_index_is_rejected_for_resume_and_delete() {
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
    app.current_session_id = "s1".into();
    let (tx, mut rx) = mpsc::unbounded_channel::<crate::events::TuiMsg>();
    app.out_tx = Some(tx);
    app.session_choices.push(SessionChoice {
        path: PathBuf::from("/tmp/sessions/first.jsonl"),
        id: "first".into(),
        cwd: "/tmp".into(),
        name: None,
        workspace_name: None,
        message_count: 1,
        first_message: "hello".into(),
        created: String::new(),
        streaming: false,
    });
    app.handle_slash_command("/resume 0");
    assert!(app.current_session_id == "s1");
    assert!(rx.try_recv().is_err(), "resume 0 must not send RPC");
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("Invalid session number: 0")),
        "{:?}",
        app.notifications
    );
    app.notifications.clear();
    app.handle_slash_command("/delete 0");
    assert!(app.delete_confirm_modal.is_none());
    assert!(app.pending_delete_session.is_none());
    assert!(rx.try_recv().is_err(), "delete 0 must not send RPC");
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("Invalid session number: 0")),
        "{:?}",
        app.notifications
    );
}

#[test]
fn accept_autocomplete_replaces_whole_token_from_cursor_middle() {
    use dipi_client::presentation::command_list::{AutocompleteItem, AutocompleteKind};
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
    app.editor.set_text("@src/main.rs");
    app.editor.col = 5;
    app.set_autocomplete(
        AutocompleteKind::File,
        0,
        "src/",
        vec![AutocompleteItem {
            value: "src/main.rs".into(),
            label: "main.rs".into(),
            description: "src/main.rs".into(),
            is_dir: false,
        }],
    );
    app.accept_autocomplete();
    assert_eq!(app.editor.text(), "src/main.rs ");
    assert_eq!(app.editor.col, "src/main.rs ".chars().count());

    app.editor.set_text("/command arg");
    app.editor.col = 4;
    app.set_autocomplete(
        AutocompleteKind::Slash,
        0,
        "com",
        vec![AutocompleteItem {
            value: "command".into(),
            label: "command".into(),
            description: String::new(),
            is_dir: false,
        }],
    );
    app.accept_autocomplete();
    assert_eq!(app.editor.text(), "/command arg");
    assert_eq!(app.editor.col, "/command ".chars().count());
}

#[test]
fn autocomplete_accept_and_tab_each_create_one_undo_step() {
    use dipi_client::presentation::command_list::{AutocompleteItem, AutocompleteKind};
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
    app.current_session_id = "s1".into();
    app.editor.set_text("/he");
    app.set_autocomplete(
        AutocompleteKind::Slash,
        0,
        "he",
        vec![AutocompleteItem {
            value: "help".into(),
            label: "help".into(),
            description: String::new(),
            is_dir: false,
        }],
    );
    app.accept_autocomplete();
    assert_eq!(app.editor.text(), "/help ");
    assert!(app.editor.undo());
    assert_eq!(app.editor.text(), "/he");

    app.editor.clear();
    app.editor.set_text("a");
    app.handle_key(Key::Tab);
    assert_eq!(app.editor.text(), "a  ");
    assert!(app.editor.undo());
    assert_eq!(app.editor.text(), "a");
}

#[test]
fn autocomplete_overlay_clicks_outside_main_pane_do_not_accept() {
    use dipi_client::presentation::command_list::{AutocompleteItem, AutocompleteKind};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = {
        let _guard = rt.enter();
        let (client, _server) = tokio::io::duplex(64);
        dipi_client::backend::RemoteSession::from_stream(client)
    };
    let dir = tempfile::tempdir().unwrap();
    let mut app = TuiApp::new(
        SessionBackend::Remote(client),
        PathBuf::from("/tmp"),
        dir.path().to_path_buf(),
    );
    app.current_session_id = "s1".into();
    app.layout_prefs.sidebar_width = Some(20);
    app.editor.set_text("/he");
    app.set_autocomplete(
        AutocompleteKind::Slash,
        0,
        "he",
        vec![AutocompleteItem {
            value: "help".into(),
            label: "help".into(),
            description: "Show help".into(),
            is_dir: false,
        }],
    );
    app.render(&mut String::new());
    let (y, _) = app
        .autocomplete_hit_rows
        .iter()
        .next()
        .map(|(row, idx)| (*row, *idx))
        .expect("autocomplete overlay row");
    app.handle_click(1, y);
    assert_eq!(app.editor.text(), "/he");
    assert!(!app.autocomplete_items.is_empty());
    let (cols, _) = terminal_size();
    let (sidebar_w, main_w) = app.layout_widths(cols.max(20));
    let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
    app.handle_click(main_x + 1, y);
    let _ = main_w;
    assert_eq!(app.editor.text(), "/help ");
    assert!(app.autocomplete_items.is_empty());
}

#[test]
fn modal_and_fold_hits_ignore_clicks_outside_main_pane() {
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
    app.current_session_id = "s1".into();
    app.layout_prefs.sidebar_width = Some(20);
    app.question_modal = Some(QuestionModal {
        question_id: "q1".into(),
        question: "Choose?".into(),
        options: vec!["A".into(), "B".into()],
        selected: 0,
        input_mode: false,
        input: String::new(),
    });
    app.render(&mut String::new());
    let (row, idx) = app
        .question_hit_rows
        .iter()
        .find(|(_, idx)| **idx == 0)
        .map(|(row, idx)| (*row, *idx))
        .expect("question option hit");
    app.handle_click(1, row);
    assert!(app.pending_question_answer.is_none());
    assert!(app.question_modal.is_some());
    let (cols, _) = terminal_size();
    let (_, main_w) = app.layout_widths(cols.max(20));
    let main_x = 20 + 1;
    app.handle_click(main_x + 2, row);
    let answer = app
        .pending_question_answer
        .as_ref()
        .expect("question answer queued");
    assert_eq!(answer.question_id, "q1");
    assert_eq!(
        answer.answer.as_deref(),
        Some(app.question_modal.as_ref().unwrap().options[idx].as_str())
    );

    app.question_modal = None;
    app.question_hit_rows.clear();
    app.pending_question_answer = None;
    app.fold_hit_rows.insert(row, 99);
    app.handle_click(1, row);
    assert!(!app.fold_overrides.contains_key(&99));
    app.handle_click(main_x + 2, row);
    assert_eq!(app.fold_overrides.get(&99), Some(&true));
    let _ = main_w;
}

#[test]
fn session_switch_clears_stale_autocomplete_state() {
    use dipi_client::presentation::command_list::{AutocompleteItem, AutocompleteKind};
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
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        revision: 0,
        items: vec![],
        meta: ViewMeta {
            session_id: "s1".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    });
    app.editor.set_text("@src/");
    app.set_autocomplete(
        AutocompleteKind::File,
        0,
        "src/",
        vec![AutocompleteItem {
            value: "src/main.rs".into(),
            label: "main.rs".into(),
            description: "src/main.rs".into(),
            is_dir: false,
        }],
    );
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: "s2".into(),
        revision: 1,
        items: vec![],
        meta: ViewMeta {
            session_id: "s2".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    });
    assert!(app.autocomplete_items.is_empty());
    assert_eq!(app.autocomplete_selected, 0);
    assert_eq!(app.autocomplete_start, 0);
    assert_eq!(app.current_session_id, "s2");
    let _ = rt.enter();
}

#[test]
fn optimistic_prompt_reconciles_by_client_op_id_when_expanded_text_differs() {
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
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        revision: 0,
        items: vec![],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s1".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    };
    app.apply_view_snapshot(snapshot);
    app.entries.push(Entry::User {
        text: "/skill args".into(),
        image_count: 0,
    });
    app.optimistic_pending
        .push(("op-skill".into(), "/skill args".into()));
    app.optimistic_entry_indices.insert("op-skill".into(), 0);
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 0,
        revision: 1,
        ops: vec![ViewOp::Upsert {
            item: dipi_client::view_model::ViewItem {
                id: "m:1".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "<skill>expanded skill body</skill> args".into(),
                    image_count: 0,
                    client_op_id: Some("op-skill".into()),
                },
            },
        }],
        effects: vec![],
    });
    assert!(app.optimistic_pending.is_empty());
    assert!(app.optimistic_entry_indices.is_empty());
    let users: Vec<_> = app
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, vec!["<skill>expanded skill body</skill> args"]);
}

#[test]
fn clear_hides_old_view_items_until_next_snapshot() {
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
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        revision: 0,
        items: vec![
            dipi_client::view_model::ViewItem {
                id: "m:1".into(),
                version: 1,
                kind: ViewItemKind::Assistant {
                    blocks: vec![ContentBlock::text("partial")],
                    stop_reason: StopReason::Pending,
                    error_message: None,
                    streaming: true,
                    tokens: 0,
                },
            },
            dipi_client::view_model::ViewItem {
                id: "tool:t1".into(),
                version: 1,
                kind: ViewItemKind::Tool {
                    tool_call_id: "t1".into(),
                    name: "bash".into(),
                    args: json!({"command": "sleep"}),
                    status: "running".into(),
                    output: String::new(),
                    duration_ms: None,
                },
            },
        ],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s1".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    });
    assert_eq!(app.entries.len(), 2);
    app.current_session_id = "s1".into();
    app.handle_slash_command("/clear");
    assert!(app.entries.is_empty());
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 0,
        revision: 1,
        ops: vec![
            ViewOp::AppendText {
                item_id: "m:1".into(),
                content_index: 0,
                text: " more".into(),
            },
            ViewOp::SetToolEnd {
                item_id: "tool:t1".into(),
                status: "done".into(),
                output: "ok".into(),
                duration_ms: Some(1),
            },
        ],
        effects: vec![],
    });
    assert!(app.entries.is_empty(), "old cleared items must stay hidden");
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        base_revision: 1,
        revision: 2,
        ops: vec![ViewOp::Upsert {
            item: dipi_client::view_model::ViewItem {
                id: "m:2".into(),
                version: 1,
                kind: ViewItemKind::User {
                    text: "new after clear".into(),
                    image_count: 0,
                    client_op_id: None,
                },
            },
        }],
        effects: vec![],
    });
    assert_eq!(app.entries.len(), 1);
    assert!(matches!(
        &app.entries[0],
        Entry::User { text, .. } if text == "new after clear"
    ));
    // The next authoritative snapshot resets the cleared baseline.
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s1".into(),
        revision: 3,
        items: vec![dipi_client::view_model::ViewItem {
            id: "m:1".into(),
            version: 2,
            kind: ViewItemKind::Assistant {
                blocks: vec![ContentBlock::text("restored")],
                stop_reason: StopReason::Stop,
                error_message: None,
                streaming: false,
                tokens: 0,
            },
        }],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s1".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    });
    assert_eq!(app.entries.len(), 1);
    assert!(app.cleared_view_item_ids.is_empty());
}

#[test]
fn model_lookup_prefers_exact_id_over_earlier_substring_match() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (client, mut server) = tokio::io::duplex(4096);
        let remote = dipi_client::backend::RemoteSession::from_stream(client);
        let dir = tempfile::tempdir().unwrap();
        let mut app = TuiApp::new(
            SessionBackend::Remote(remote),
            PathBuf::from("/tmp"),
            dir.path().to_path_buf(),
        );
        let (tx, _rx) = mpsc::unbounded_channel::<crate::events::TuiMsg>();
        app.out_tx = Some(tx);
        app.current_session_id = "s1".into();
        app.bg_context
            .insert("slash_model_find#1".into(), "gpt-5.1".into());
        app.handle_rpc_result(
            "slash_model_find#1",
            Ok(json!({
                "models": [
                    {"provider": "openai", "id": "gpt-5.1-codex", "name": "Codex"},
                    {"provider": "openai", "id": "gpt-5.1", "name": "GPT-5.1"}
                ]
            })),
        );
        tokio::task::yield_now().await;
        let mut reader = tokio::io::BufReader::new(&mut server);
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line),
        )
        .await
        .unwrap()
        .unwrap();
        let frame: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(frame["type"], "session_set_model");
        assert_eq!(frame["modelId"], "gpt-5.1", "{frame}");
        assert_eq!(frame["provider"], "openai");
    });
}

#[test]
fn new_session_request_args_inherit_current_model_thinking_and_cwd() {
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
    app.workspace_cwd = "/work/current".into();
    app.current_thinking = "high".into();
    app.view.meta.model = Some(json!({
        "provider": "openai",
        "id": "gpt-5.1",
        "name": "GPT-5.1"
    }));
    let args = app.new_session_request_args(None);
    assert_eq!(args["cwd"], "/work/current");
    assert_eq!(args["options"]["provider"], "openai");
    assert_eq!(args["options"]["model"], "gpt-5.1");
    assert_eq!(args["options"]["thinking"], "high");
    let override_args = app.new_session_request_args(Some("/elsewhere".into()));
    assert_eq!(override_args["cwd"], "/elsewhere");
}

#[test]
fn delete_current_fallback_session_inherits_request_args() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (client, server) = tokio::io::duplex(8192);
        let backend =
            SessionBackend::Remote(dipi_client::backend::RemoteSession::from_stream(client));
        let server_task = tokio::spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(server);
            let mut reader = tokio::io::BufReader::new(read_half);
            let mut frames = Vec::new();
            for idx in 0..4 {
                let mut line = String::new();
                tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line)
                    .await
                    .unwrap();
                let frame: Value = serde_json::from_str(line.trim()).unwrap();
                frames.push(frame.clone());
                let data = match idx {
                    0 => json!({"sessions": []}),
                    1 => json!({"sessionId": "new-sid", "state": {"sessionId": "new-sid"}}),
                    _ => json!({}),
                };
                let response = json!({
                    "type": "response",
                    "id": frame["id"],
                    "success": true,
                    "data": data
                });
                tokio::io::AsyncWriteExt::write_all(
                    &mut write_half,
                    format!("{}\n", response).as_bytes(),
                )
                .await
                .unwrap();
            }
            frames
        });
        let new_session_args = json!({
            "cwd": "/work/current",
            "options": {"provider": "openai", "model": "gpt-5.1", "thinking": "high"}
        });
        crate::runtime::run_delete_current_session_flow(
            backend,
            "/sessions/old.jsonl".into(),
            false,
            "old-sid".into(),
            new_session_args,
        )
        .await
        .unwrap();
        let frames = server_task.await.unwrap();
        assert_eq!(frames[1]["type"], "session_create");
        assert_eq!(frames[1]["cwd"], "/work/current");
        assert_eq!(frames[1]["options"]["provider"], "openai");
        assert_eq!(frames[1]["options"]["model"], "gpt-5.1");
        assert_eq!(frames[1]["options"]["thinking"], "high");
        assert_eq!(frames[2]["type"], "session_view_subscribe");
        assert_eq!(frames[3]["type"], "session_delete");
    });
}

#[test]
fn eleventh_delete_target_ambiguity_and_stale_rename_clear() {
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
    let make = |id: &str, path: &str| SessionChoice {
        path: PathBuf::from(path),
        id: id.into(),
        cwd: "/tmp".into(),
        name: Some(id.into()),
        workspace_name: None,
        message_count: 1,
        first_message: String::new(),
        created: String::new(),
        streaming: false,
    };
    app.sidebar_sessions = vec![
        make("abc123", "/tmp/abc123.jsonl"),
        make("abc999", "/tmp/abc999.jsonl"),
    ];
    let err = app.resolve_delete_target("abc").unwrap_err();
    assert!(err.contains("Ambiguous"), "{err}");
    assert_eq!(
        app.resolve_delete_target("abc123").unwrap(),
        Some(PathBuf::from("/tmp/abc123.jsonl"))
    );
    assert_eq!(app.resolve_delete_target("missing"), Ok(None));

    app.rename_target = Some(PathBuf::from("/tmp/abc123.jsonl"));
    app.start_new_session(None);
    assert!(app.rename_target.is_none());

    app.rename_target = Some(PathBuf::from("/tmp/abc999.jsonl"));
    let snapshot = dipi_client::view_model::SessionSnapshot {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "new-session".into(),
        revision: 1,
        items: Vec::new(),
        meta: dipi_client::view_model::ViewMeta {
            session_id: "new-session".into(),
            ..Default::default()
        },
    };
    app.apply_view_snapshot(snapshot);
    assert!(app.rename_target.is_none());
}

#[test]
fn eleventh_sidebar_filter_row_uses_ansi_style() {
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
    app.sidebar_filter = "foo".into();
    let (lines, _, _) = app.build_sidebar_lines(28, 10);
    assert!(lines[0].contains("\x1b[38;5;215m"), "{:?}", lines[0]);
    assert!(
        !lines[0].contains(" \x1b[38;5;215m38;5;215"),
        "{:?}",
        lines[0]
    );
    let stripped = crate::selection::strip_ansi_sequences(&lines[0]);
    assert!(!stripped.contains("38;5;215"), "{stripped:?}");
}
