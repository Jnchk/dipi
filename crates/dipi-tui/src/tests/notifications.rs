use super::prelude::*;

#[test]
fn action_feedback_uses_notification_center_not_transcript_info() {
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
    app.notify_action("Session named: work", "success");
    assert!(
        app.entries.is_empty(),
        "action feedback must not enter transcript"
    );
    assert_eq!(app.notifications.len(), 1);
    assert_eq!(app.notifications[0].key, NotificationKey::Action);
    assert_eq!(app.notifications[0].text, "Session named: work");
    assert_eq!(app.notifications[0].level, NotificationLevel::Success);
    let notification_count = app.notifications.len();
    app.apply_compaction_status(&CompactionStatus {
        id: "c1".into(),
        reason: "manual".into(),
        status: "running".into(),
        tokens_before: None,
        tokens_after: None,
        error_message: None,
    });
    app.apply_compaction_status(&CompactionStatus {
        id: "c1".into(),
        reason: "manual".into(),
        status: "done".into(),
        tokens_before: Some(100),
        tokens_after: Some(20),
        error_message: None,
    });
    assert_eq!(
        app.notifications.len(),
        notification_count,
        "compaction status must not use notifications"
    );
    assert!(app.entries.is_empty());
    app.notify_keyed(NotificationKey::Retry, "Retrying", "warning");
    assert_eq!(app.notifications[0].key, NotificationKey::Retry);
    assert_eq!(app.notifications[0].level, NotificationLevel::Warning);
    app.handle_connection_closed("dipi serve connection closed".into());
    assert!(app.connection_lost);
    assert!(
        app.notifications.iter().any(|n| n
            .text
            .contains("Connection lost: dipi serve connection closed")
            && n.level == NotificationLevel::Error),
        "{:?}",
        app.notifications
    );
    // Historical Entry::Info still renders in the transcript for compatibility.
    let mut lines = Vec::new();
    render_entry(
        &Entry::Info {
            text: "historical info".into(),
            level: "info",
        },
        60,
        true,
        &mut lines,
    );
    assert!(
        lines
            .iter()
            .any(|line| line.plain_text().contains("historical info"))
    );
}
#[test]
fn copied_notice_is_english_and_overlay_renders_right_aligned() {
    assert_eq!(COPIED_NOTICE, "Copied selected content");
    let now = std::time::Instant::now();
    let mut list = Vec::new();
    upsert_notification_item(
        &mut list,
        Notification {
            key: NotificationKey::Status,
            text: "Layout saved: sidebar 28".into(),
            level: NotificationLevel::Info,
            expires_at: Some(now + INFO_NOTIFICATION_TTL),
        },
    );
    upsert_notification_item(
        &mut list,
        Notification {
            key: NotificationKey::Copied,
            text: COPIED_NOTICE.into(),
            level: NotificationLevel::Success,
            expires_at: Some(now + COPIED_NOTIFICATION_TTL),
        },
    );
    // Newest is first.
    assert_eq!(list[0].key, NotificationKey::Copied);
    assert_eq!(list[1].key, NotificationKey::Status);
    let cols = 80usize;
    let rows_h = 12usize;
    let mut frame = vec!["x".repeat(cols); rows_h];
    draw_notification_overlay(&mut frame, &list, cols, rows_h);
    let copied_line = strip_ansi_sequences(&frame[1]);
    let gap_plain = strip_ansi_sequences(&frame[2]);
    let status_line = strip_ansi_sequences(&frame[3]);
    assert!(
        copied_line.contains("▌ Copied selected content ▐"),
        "{copied_line:?}"
    );
    assert!(
        status_line.contains("▌ Layout saved: sidebar 28 ▐"),
        "{status_line:?}"
    );
    let (rect_width, _) = build_notification_overlay_rows(&list, cols, 10);
    let start_col = cols - NOTIFICATION_MARGIN_RIGHT - rect_width;
    assert_eq!(display_width(&gap_plain), cols - NOTIFICATION_MARGIN_RIGHT);
    assert!(gap_plain.chars().skip(start_col).all(|c| c == ' '));
    // Both notifications end at the same right-aligned edge, 2 cols from the right.
    let last_pill_col = cols - NOTIFICATION_MARGIN_RIGHT;
    for line in [&copied_line, &status_line] {
        let before_right = line.chars().take_while(|c| *c != '▐').collect::<String>();
        assert_eq!(display_width(&before_right) + 1, last_pill_col, "{line:?}");
    }
    // Background band, colored accent rectangles and right margin.
    assert!(frame[1].contains(NOTIFICATION_BG), "{:?}", frame[1]);
    assert!(
        frame[1].contains(NOTIFICATION_SUCCESS_STYLE),
        "{:?}",
        frame[1]
    );
    assert!(frame[3].contains(NOTIFICATION_INFO_STYLE), "{:?}", frame[3]);
    assert_eq!(
        display_width(&strip_ansi_sequences(&frame[1])),
        cols - NOTIFICATION_MARGIN_RIGHT
    );

    // Pruning the newest (top) shifts the older notification up.
    let removed = prune_notification_items(
        &mut list,
        now + COPIED_NOTIFICATION_TTL + std::time::Duration::from_millis(1),
    );
    assert_eq!(removed, vec![NotificationKey::Copied]);
    let mut frame2 = vec!["x".repeat(cols); rows_h];
    draw_notification_overlay(&mut frame2, &list, cols, rows_h);
    let shifted = strip_ansi_sequences(&frame2[1]);
    assert!(shifted.contains("Layout saved: sidebar 28"), "{shifted:?}");

    let osc = osc52_clipboard_sequence("复制 me");
    assert!(osc.starts_with("\x1b]52;c;"));
    assert!(osc.ends_with('\x07'));
    let encoded = osc
        .trim_start_matches("\x1b]52;c;")
        .trim_end_matches('\x07');
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    assert_eq!(String::from_utf8(decoded).unwrap(), "复制 me");
}
#[test]
fn pending_prompts_merge_newest_bottom_and_cancel_hits() {
    use dipi_core::agent::PendingPromptInfo;
    let info = |id: &str, text: &str| PendingPromptInfo {
        id: id.into(),
        text: text.into(),
        origin: None,
    };
    let old: Vec<PendingPrompt> = vec![PendingPrompt {
        id: "old".into(),
        kind: QueueKind::Queue,
        text: "old".into(),
    }];
    let merged = merge_pending_prompts(
        &old,
        &[info("s2", "second steer"), info("s3", "third steer")],
        &[info("q1", "first queue"), info("q4", "fourth queue")],
    );
    assert_eq!(
        merged,
        vec![
            PendingPrompt {
                id: "s2".into(),
                kind: QueueKind::Steer,
                text: "second steer".into()
            },
            PendingPrompt {
                id: "s3".into(),
                kind: QueueKind::Steer,
                text: "third steer".into()
            },
            PendingPrompt {
                id: "q1".into(),
                kind: QueueKind::Queue,
                text: "first queue".into()
            },
            PendingPrompt {
                id: "q4".into(),
                kind: QueueKind::Queue,
                text: "fourth queue".into()
            },
        ]
    );
    let trimmed = merge_pending_prompts(
        &merged,
        &[info("s3", "third steer")],
        &[info("q4", "fourth queue")],
    );
    assert_eq!(
        trimmed,
        vec![
            PendingPrompt {
                id: "s3".into(),
                kind: QueueKind::Steer,
                text: "third steer".into()
            },
            PendingPrompt {
                id: "q4".into(),
                kind: QueueKind::Queue,
                text: "fourth queue".into()
            },
        ]
    );

    let prompts = vec![
        PendingPrompt {
            id: String::new(),
            kind: QueueKind::Steer,
            text: "short steer".into(),
        },
        PendingPrompt {
            id: String::new(),
            kind: QueueKind::Queue,
            text: "a much longer queued prompt that will wrap across several rows in a narrow main pane".into(),
        },
    ];
    let main_w = 48usize;
    let block = build_pending_prompt_block(&prompts, main_w);
    assert_eq!(
        block.rows.len(),
        pending_prompt_block_height(&prompts, main_w)
    );
    let first = block.rows[0].as_deref().unwrap();
    assert!(first.starts_with(PROMPT_STYLE), "{first:?}");
    let first_plain = strip_ansi_sequences(first);
    assert_eq!(display_width(&first_plain), main_w);
    assert!(first_plain.starts_with("steer "), "{first_plain:?}");
    assert!(first_plain.ends_with(" [✕]"), "{first_plain:?}");
    assert!(block.rows[1].is_none(), "blank gap between pending prompts");
    let hit = block.cancel_hits[0];
    assert_eq!(hit.row_offset, 0);
    assert_eq!(hit.prompt_index, 0);
    assert_eq!(hit.button_start_col, main_w - 2);
    // Long prompt wraps with continuation prefix and no per-row cancel hit.
    let long_lines: Vec<&String> = block.rows[2..]
        .iter()
        .filter_map(|row| row.as_ref())
        .collect();
    assert!(long_lines.len() > 1, "{long_lines:?}");
    assert!(
        strip_ansi_sequences(long_lines[0]).starts_with("queue "),
        "{:?}",
        long_lines[0]
    );
    assert!(
        strip_ansi_sequences(long_lines[1]).starts_with("      "),
        "{:?}",
        long_lines[1]
    );
    assert_eq!(block.cancel_hits.len(), 2);

    // Only the first 5 pending prompts are rendered.
    let six: Vec<PendingPrompt> = (0..6)
        .map(|idx| PendingPrompt {
            id: String::new(),
            kind: QueueKind::Steer,
            text: format!("prompt {idx}"),
        })
        .collect();
    let block = build_pending_prompt_block(&six, 48);
    assert_eq!(block.rows.len(), 9); // 5 rows + 4 gap rows
    assert_eq!(block.cancel_hits.len(), 5);
    assert!(
        strip_ansi_sequences(block.rows.last().unwrap().as_ref().unwrap()).contains("prompt 4")
    );
}
#[test]
fn notification_states_stack_colors_and_classification() {
    let now = std::time::Instant::now();
    let mut list = Vec::new();
    upsert_notification_item(
        &mut list,
        Notification {
            key: NotificationKey::Copied,
            text: "Copied selected content".into(),
            level: NotificationLevel::Success,
            expires_at: Some(now + COPIED_NOTIFICATION_TTL),
        },
    );
    upsert_notification_item(
        &mut list,
        Notification {
            key: NotificationKey::Status,
            text: "Layout saved".into(),
            level: NotificationLevel::Info,
            expires_at: Some(now + INFO_NOTIFICATION_TTL),
        },
    );
    assert_eq!(
        list.iter().map(|n| n.key).collect::<Vec<_>>(),
        vec![NotificationKey::Status, NotificationKey::Copied]
    );
    // copied/status expire at their TTLs.
    let removed = prune_notification_items(&mut list, now + COPIED_NOTIFICATION_TTL);
    assert_eq!(removed, vec![NotificationKey::Copied]);
    assert_eq!(list.len(), 1);

    let (level, ttl) = classify_status_notification("Layout saved: sidebar 28");
    assert_eq!(level, NotificationLevel::Info);
    assert_eq!(ttl, INFO_NOTIFICATION_TTL);
    let (level, ttl) = classify_status_notification("Pending: 1 steer · 0 queue");
    assert_eq!(level, NotificationLevel::Warning);
    assert_eq!(ttl, INFO_NOTIFICATION_TTL);
    let (level, ttl) = classify_status_notification("Layout save failed: denied");
    assert_eq!(level, NotificationLevel::Error);
    assert_eq!(ttl, ERROR_NOTIFICATION_TTL);
    for (source, level, ttl) in [
        (
            "success",
            NotificationLevel::Success,
            SUCCESS_NOTIFICATION_TTL,
        ),
        ("info", NotificationLevel::Info, INFO_NOTIFICATION_TTL),
        ("warning", NotificationLevel::Warning, INFO_NOTIFICATION_TTL),
        ("error", NotificationLevel::Error, ERROR_NOTIFICATION_TTL),
    ] {
        let (got_level, got_ttl) = notification_level_for_info(source);
        assert_eq!(got_level, level, "{source}");
        assert_eq!(got_ttl, ttl, "{source}");
    }

    assert_eq!(
        NotificationLevel::Success.style(),
        NOTIFICATION_SUCCESS_STYLE
    );
    assert_eq!(NotificationLevel::Info.style(), NOTIFICATION_INFO_STYLE);
    assert_eq!(
        NotificationLevel::Warning.style(),
        NOTIFICATION_WARNING_STYLE
    );
    assert_eq!(NotificationLevel::Error.style(), NOTIFICATION_ERROR_STYLE);

    let header = render_header_line(" dipi 0.1.0", 30);
    let plain = strip_ansi_sequences(&header);
    assert!(plain.starts_with(" dipi 0.1.0"), "{plain:?}");
    assert!(!plain.contains("attachment"), "{plain:?}");
    assert!(!plain.contains("Session"), "{plain:?}");
    assert!(!plain.contains(COPIED_NOTICE), "{plain:?}");
}
