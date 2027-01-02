use super::prelude::*;

#[test]
fn layout_prefs_resize_both_dividers_and_persist_roundtrip() {
    let mut prefs = TuiLayoutPrefs::default();
    let defaults = layout_metrics(180, &prefs);
    assert_eq!(
        defaults,
        LayoutMetrics {
            sidebar_w: 28,
            main_w: 119,
            right_w: 32
        }
    );
    // Vertical divider hit zones expand only into the non-main side:
    // sidebar border (29) + 2 sidebar columns; right border (149) + 2 right
    // panel columns. Main columns right next to a border never resize.
    assert_eq!(
        divider_hit_at(29, 10, 180, 40, 2, 0, 0, &prefs),
        Some(ResizeHandle::Sidebar)
    );
    assert_eq!(
        divider_hit_at(27, 10, 180, 40, 2, 0, 0, &prefs),
        Some(ResizeHandle::Sidebar)
    );
    assert_eq!(divider_hit_at(31, 10, 180, 40, 2, 0, 0, &prefs), None);
    assert_eq!(divider_hit_at(25, 10, 180, 40, 2, 0, 0, &prefs), None);
    assert_eq!(
        divider_hit_at(149, 10, 180, 40, 2, 0, 0, &prefs),
        Some(ResizeHandle::Right)
    );
    assert_eq!(divider_hit_at(147, 10, 180, 40, 2, 0, 0, &prefs), None);
    assert_eq!(
        divider_hit_at(151, 10, 180, 40, 2, 0, 0, &prefs),
        Some(ResizeHandle::Right)
    );
    assert_eq!(divider_hit_at(50, 10, 180, 40, 2, 0, 0, &prefs), None);
    // Horizontal input separator is hittable only on its exact visual row so
    // adjacent editor lines / pending-prompt rows remain clickable/copyable.
    let sep_y = transcript_height_for(40, 3, 0, 0) + 2;
    assert_eq!(
        divider_hit_at(100, sep_y, 180, 40, 3, 0, 0, &prefs),
        Some(ResizeHandle::Input)
    );
    let sep_y_with_pending = transcript_height_for(40, 3, 0, 2) + 2 + 2;
    assert_eq!(
        divider_hit_at(100, sep_y_with_pending, 180, 40, 3, 0, 2, &prefs),
        Some(ResizeHandle::Input)
    );
    assert_eq!(
        divider_hit_at(100, sep_y_with_pending - 1, 180, 40, 3, 0, 2, &prefs),
        None
    );
    assert_eq!(
        divider_hit_at(100, sep_y - 1, 180, 40, 3, 0, 0, &prefs),
        None
    );
    assert_eq!(
        divider_hit_at(100, sep_y + 1, 180, 40, 3, 0, 0, &prefs),
        None
    );

    prefs.sidebar_width = Some(40);
    prefs.right_width = Some(20);
    let metrics = layout_metrics(180, &prefs);
    assert_eq!(metrics.sidebar_w, 40);
    assert_eq!(metrics.right_w, 20);
    assert_eq!(metrics.main_w, 180 - 41 - 20);
    assert_eq!(
        divider_hit_at(41, 10, 180, 40, 2, 0, 0, &prefs),
        Some(ResizeHandle::Sidebar)
    );
    assert_eq!(
        divider_hit_at(161, 10, 180, 40, 2, 0, 0, &prefs),
        Some(ResizeHandle::Right)
    );

    // Sidebar still clamps, but the right panel may now grow beyond default 32
    // while keeping the 64-column main content floor when space allows.
    prefs.sidebar_width = Some(999);
    prefs.right_width = Some(999);
    let clamped = layout_metrics(180, &prefs);
    assert_eq!(clamped.sidebar_w, SIDEBAR_MAX_WIDTH);
    assert_eq!(clamped.right_w, 55);
    assert_eq!(clamped.main_w, 64);
    prefs.sidebar_width = Some(1);
    prefs.right_width = Some(0);
    let clamped = layout_metrics(180, &prefs);
    assert_eq!(clamped.sidebar_w, SIDEBAR_MIN_WIDTH);
    assert_eq!(clamped.right_w, 1);
    prefs.sidebar_width = None;
    prefs.right_width = Some(80);
    let wide_right = layout_metrics(200, &prefs);
    assert_eq!(wide_right.right_w, 80);
    assert_eq!(wide_right.sidebar_w, 28);
    assert_eq!(wide_right.main_w, 200 - 29 - 80);

    let dir = std::env::temp_dir().join(format!(
        "dipi-tui-prefs-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("tui-state.json");
    let saved = TuiLayoutPrefs {
        sidebar_width: Some(36),
        right_width: Some(64),
        input_rows: Some(5),
    };
    let state = TuiState {
        layout: saved.clone(),
        ..Default::default()
    };
    save_tui_state_to(&path, &state).unwrap();
    let loaded = load_tui_state_from(&path).layout;
    assert_eq!(loaded.sidebar_width, Some(36));
    assert_eq!(loaded.right_width, Some(64));
    assert_eq!(loaded.input_rows, Some(5));
    // Selection bounds follow the resized panes and exclude both borders
    // plus the rightmost transcript scrollbar gutter column.
    let metrics = layout_metrics(180, &loaded);
    let main_start = metrics.sidebar_w + 2;
    let main_end = metrics.sidebar_w + metrics.main_w;
    assert_eq!(
        selection_pane_bounds_with(main_start, 180, &loaded),
        (main_start, main_end)
    );
    assert_eq!(
        selection_pane_bounds_with(5, 180, &loaded),
        (1, metrics.sidebar_w)
    );
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn tui_state_file_roundtrip_and_defaults() {
    let dir = std::env::temp_dir().join(format!(
        "dipi-tui-state-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("tui-state.json");
    let mut state = TuiState::default();
    state.sessions.insert(
        "id:a".into(),
        TuiSessionState {
            seen_messages: 4,
            unread: true,
        },
    );
    state.sessions.insert(
        "id:b".into(),
        TuiSessionState {
            seen_messages: 7,
            unread: false,
        },
    );
    state.layout = TuiLayoutPrefs {
        sidebar_width: Some(36),
        right_width: Some(64),
        input_rows: Some(5),
    };
    save_tui_state_to(&path, &state).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("\"version\": 1"), "{raw}");
    assert!(raw.contains("\"seenMessages\": 4"), "{raw}");
    assert!(raw.contains("\"unread\": true"), "{raw}");
    assert!(raw.contains("\"layout\""), "{raw}");
    assert!(raw.contains("\"sidebarWidth\": 36"), "{raw}");
    assert!(raw.contains("\"rightWidth\": 64"), "{raw}");
    assert!(raw.contains("\"inputRows\": 5"), "{raw}");
    assert_eq!(load_tui_state_from(&path), state);
    // Older state files without `layout` still load with default prefs.
    std::fs::write(&path, "{\"version\":1,\"sessions\":{}}").unwrap();
    let legacy_state = load_tui_state_from(&path);
    assert_eq!(legacy_state.sessions, BTreeMap::new());
    assert_eq!(legacy_state.layout, TuiLayoutPrefs::default());
    assert_eq!(
        load_tui_state_from(&dir.join("missing.json")),
        TuiState::default()
    );
    std::fs::write(&path, "not valid json").unwrap();
    assert_eq!(load_tui_state_from(&path), TuiState::default());
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn persisted_tui_state_restores_unread_and_tracks_seen_cursor() {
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
    let mut state = TuiState::default();
    state.sessions.insert(
        "id:a".into(),
        TuiSessionState {
            seen_messages: 1,
            unread: false,
        },
    );
    state.sessions.insert(
        "id:b".into(),
        TuiSessionState {
            seen_messages: 1,
            unread: false,
        },
    );
    let (mut unread, mut seen_counts) = sidebar_maps_from_state(&state);
    assert!(unread.is_empty());
    assert_eq!(seen_counts.get("id:b"), Some(&1));
    let mut seen_streaming = HashMap::new();
    let sessions = vec![make("a", 1, false), make("b", 3, false)];
    // Simulate restart: b grew from 1 to 3 messages while the TUI was closed.
    assert!(observe_session_unread(
        &sessions,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(unread.contains("id:b"));
    assert!(sync_tui_state_with_sessions(
        &mut state, &sessions, "a", "", &unread
    ));
    assert_eq!(state.sessions["id:b"].seen_messages, 1);
    assert!(state.sessions["id:b"].unread);

    // Another restart must restore the persisted unread flag even before any
    // new message-count change is observed.
    let (mut restored_unread, mut restored_counts) = sidebar_maps_from_state(&state);
    assert!(restored_unread.contains("id:b"));
    assert_eq!(restored_counts["id:b"], 1);
    let mut restored_streaming = HashMap::new();
    assert!(!observe_session_unread(
        &sessions,
        "a",
        "",
        &mut restored_unread,
        &mut restored_counts,
        &mut restored_streaming
    ));
    assert!(restored_unread.contains("id:b"));

    // Viewing b clears unread and advances its persisted seen cursor.
    let mut viewing_unread = restored_unread;
    let mut viewing_counts = restored_counts;
    let mut viewing_streaming = HashMap::new();
    assert!(observe_session_unread(
        &sessions,
        "b",
        "",
        &mut viewing_unread,
        &mut viewing_counts,
        &mut viewing_streaming
    ));
    assert!(!viewing_unread.contains("id:b"));
    assert!(sync_tui_state_with_sessions(
        &mut state,
        &sessions,
        "b",
        "",
        &viewing_unread
    ));
    assert_eq!(state.sessions["id:b"].seen_messages, 3);
    assert!(!state.sessions["id:b"].unread);

    // A brand-new session with no persisted entry is baselined as read.
    let mut fresh = TuiState::default();
    let fresh_sessions = vec![make("c", 2, false)];
    let fresh_unread = HashSet::new();
    assert!(sync_tui_state_with_sessions(
        &mut fresh,
        &fresh_sessions,
        "",
        "",
        &fresh_unread
    ));
    assert_eq!(fresh.sessions["id:c"].seen_messages, 2);
    assert!(!fresh.sessions["id:c"].unread);
}
#[test]
fn persisted_tui_state_marks_streaming_finish_after_restart() {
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
    let mut state = TuiState::default();
    state.sessions.insert(
        "id:a".into(),
        TuiSessionState {
            seen_messages: 1,
            unread: false,
        },
    );
    state.sessions.insert(
        "id:b".into(),
        TuiSessionState {
            seen_messages: 2,
            unread: false,
        },
    );
    let (mut unread, mut seen_counts) = sidebar_maps_from_state(&state);
    let mut seen_streaming = HashMap::new();
    let streaming = vec![make("a", 1, false), make("b", 4, true)];
    assert!(!observe_session_unread(
        &streaming,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(!unread.contains("id:b"));
    assert!(!sync_tui_state_with_sessions(
        &mut state, &streaming, "a", "", &unread
    ));
    assert_eq!(state.sessions["id:b"].seen_messages, 2);
    assert!(!state.sessions["id:b"].unread);

    let finished = vec![make("a", 1, false), make("b", 5, false)];
    assert!(observe_session_unread(
        &finished,
        "a",
        "",
        &mut unread,
        &mut seen_counts,
        &mut seen_streaming
    ));
    assert!(unread.contains("id:b"));
    assert!(sync_tui_state_with_sessions(
        &mut state, &finished, "a", "", &unread
    ));
    assert_eq!(state.sessions["id:b"].seen_messages, 2);
    assert!(state.sessions["id:b"].unread);
}
#[test]
fn session_draft_restore_keeps_editor_lines_and_cursor() {
    let mut editor = Editor::new();
    editor.set_text("first line\nsecond line");
    editor.row = 1;
    editor.col = 6;
    let lines = editor.lines.clone();
    let row = editor.row;
    let col = editor.col;

    editor.set_text("temporary draft");
    restore_editor_state(&mut editor, lines, row, col);
    assert_eq!(editor.text(), "first line\nsecond line");
    assert_eq!((editor.row, editor.col), (1, 6));
    assert!(editor.history_pos.is_none());
    assert!(editor.history_draft.is_none());

    restore_editor_state(&mut editor, Vec::new(), 99, 99);
    assert_eq!(editor.text(), "");
    assert_eq!((editor.row, editor.col), (0, 0));
}

#[test]
fn tui_state_saves_atomically_and_is_owner_private() {
    let dir = std::env::temp_dir().join(format!(
        "dipi-tui-state-atomic-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("tui-state.json");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let mut handles = Vec::new();
    for i in 0..4u64 {
        let barrier = barrier.clone();
        let path = path.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            for round in 0..25 {
                let mut state = TuiState::default();
                state.layout.sidebar_width = Some((i * 100 + round) as usize);
                save_tui_state_to(&path, &state).expect("concurrent save");
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    let loaded = load_tui_state_from(&path);
    assert!(loaded.layout.sidebar_width.is_some());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
