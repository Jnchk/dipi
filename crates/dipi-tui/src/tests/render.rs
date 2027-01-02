use super::common::*;
use super::prelude::*;

#[test]
fn prompt_delivery_maps_enter_to_steer_and_alt_enter_to_queue() {
    assert_eq!(prompt_delivery_for(false, false), PromptDelivery::Normal);
    assert_eq!(prompt_delivery_for(false, true), PromptDelivery::Normal);
    assert_eq!(prompt_delivery_for(true, false), PromptDelivery::Steer);
    assert_eq!(prompt_delivery_for(true, true), PromptDelivery::Queue);
    assert_eq!(PromptDelivery::Normal.send_mode(), "auto");
    assert_eq!(PromptDelivery::Steer.send_mode(), "steer");
    assert_eq!(PromptDelivery::Queue.send_mode(), "follow_up");

    let steer = prompt_request_payload(
        "change course".into(),
        Vec::new(),
        PromptDelivery::Steer.send_mode(),
    );
    assert_eq!(steer["mode"], "steer");
    assert!(steer.get("streamingBehavior").is_none());
    let queue = prompt_request_payload(
        "later".into(),
        Vec::new(),
        PromptDelivery::Queue.send_mode(),
    );
    assert_eq!(queue["mode"], "follow_up");
    let normal = prompt_request_payload(
        "hello".into(),
        Vec::new(),
        PromptDelivery::Normal.send_mode(),
    );
    assert_eq!(normal["mode"], "auto");
    assert!(normal.get("streamingBehavior").is_none());
}
#[test]
fn footer_stays_stable_after_block_actions() {
    let idle = footer_text(false);
    let streaming = footer_text(true);
    assert!(idle.contains("Enter send"));
    assert!(idle.contains("Ctrl+J newline"));
    assert!(streaming.contains("Ctrl+J newline"));
    assert!(idle.contains("Ctrl+O details"));
    assert!(idle.contains("Ctrl+Q quit"));
    assert!(!idle.contains("Esc abort"));
    assert!(streaming.contains("Enter steer"));
    assert!(streaming.contains("Ctrl+E queue"));
    assert!(!streaming.contains("Ctrl+Enter queue"));
    assert!(!streaming.contains("Alt+Enter"));
    assert!(streaming.contains("Esc abort"));
    assert!(streaming.contains("Ctrl+C abort"));
    assert!(!streaming.contains("follow-up"));
    assert!(!idle.contains("follow-up"));
    assert!(!idle.contains("Fold block"));
    assert!(!streaming.contains("Fold block"));
    assert!(!idle.contains("Session renamed"));
}
#[test]
fn layout_widths_caps_content_and_reserves_right_space() {
    let (sidebar, main) = layout_widths(180);
    assert_eq!(sidebar, 28);
    assert_eq!(main, 119);
    // Default right region (including its border column) is 32 columns.
    assert_eq!(180 - (sidebar + 1) - main, 32);

    let (sidebar, main) = layout_widths(160);
    assert_eq!(main, 99);
    assert_eq!(160 - (sidebar + 1) - main, 32);

    let (sidebar, main) = layout_widths(140);
    assert_eq!(main, 79);
    assert_eq!(140 - (sidebar + 1) - main, 32);

    let (sidebar, main) = layout_widths(120);
    assert_eq!(main, 64);
    assert_eq!(120 - (sidebar + 1) - main, 27);

    let (sidebar, main) = layout_widths(80);
    assert_eq!(sidebar, 24);
    assert_eq!(main, 54);
    assert_eq!(80 - (sidebar + 1) - main, 1);

    let (sidebar, main) = layout_widths(50);
    assert_eq!(sidebar, 0);
    assert_eq!(main, 49);
    assert_eq!(50 - main, 1);
}
#[test]
fn attachment_loader_handles_images_text_and_binary() {
    let dir = std::env::temp_dir().join(format!(
        "dipi-tui-attach-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("pic.png");
    std::fs::write(&img, [0x89u8, b'P', b'N', b'G', 0]).unwrap();
    match load_attachment(&img).unwrap() {
        LoadedAttachment::Image(image) => {
            assert_eq!(image.name, "pic.png");
            assert_eq!(image.mime_type, "image/png");
            assert!(!image.data.is_empty());
        }
        _ => panic!("expected image attachment"),
    }
    let txt = dir.join("note.txt");
    std::fs::write(&txt, "hello attachment\n").unwrap();
    match load_attachment(&txt).unwrap() {
        LoadedAttachment::Text(file) => {
            assert_eq!(file.name, "note.txt");
            assert_eq!(file.content, "hello attachment\n");
            assert!(!file.truncated);
        }
        _ => panic!("expected text attachment"),
    }
    let bin = dir.join("data.bin");
    std::fs::write(&bin, [0u8, 1, 2, 3]).unwrap();
    assert!(load_attachment(&bin).is_err());
    assert!(load_attachment(&dir).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn context_usage_formats_header_and_detail() {
    let stats = json!({
        "contextUsage": {"tokens": 12345, "contextWindow": 128000, "percent": 10.0}
    });
    let usage = ContextUsage::from_stats(&stats).unwrap();
    assert_eq!(usage.header_label().as_deref(), Some("ctx 10% 12.3k/128k"));
    assert_eq!(usage.compact_label().as_deref(), Some("ctx 10%"));
    let detail = usage.detail_text();
    assert!(detail.contains("12.3k / 128k tokens (10%)"), "{detail}");
    assert!(detail.contains("Remaining: ~115.7k tokens"), "{detail}");

    let unknown_window = ContextUsage::from_stats(&json!({
        "contextUsage": {"tokens": 900, "contextWindow": 0, "percent": 0.0}
    }))
    .unwrap();
    assert_eq!(
        unknown_window.header_label().as_deref(),
        Some("ctx 900 tokens")
    );
    assert_eq!(
        unknown_window.compact_label().as_deref(),
        Some("ctx 900 tokens")
    );
    assert!(ContextUsage::from_stats(&json!({})).is_none());
    assert_eq!(ContextUsage::default().header_label(), None);
}
#[test]
fn cwd_display_shortens_home_and_keeps_other_paths() {
    assert_eq!(
        shorten_cwd_with_home("/home/u/proj", Some("/home/u")),
        "~/proj"
    );
    assert_eq!(shorten_cwd_with_home("/home/u", Some("/home/u/")), "~");
    assert_eq!(
        shorten_cwd_with_home("/tmp/proj", Some("/home/u")),
        "/tmp/proj"
    );
    assert_eq!(
        shorten_cwd_with_home("/home/other", Some("/home/u")),
        "/home/other"
    );
    assert_eq!(shorten_cwd_with_home("/tmp/proj", None), "/tmp/proj");
}
#[test]
fn right_panel_rows_group_collapse_and_scroll() {
    let skills = vec![
        ActiveSkillInfo {
            name: "alpha".into(),
            description: "first".into(),
        },
        ActiveSkillInfo {
            name: "中文技能".into(),
            description: "second".into(),
        },
    ];
    let mcp = vec![ActiveMcpInfo {
        name: "server".into(),
        tool_count: 2,
    }];
    let expanded = build_right_panel_rows(&skills, &mcp, false, false);
    let texts: Vec<&str> = expanded.iter().map(|row| row.text.as_str()).collect();
    assert_eq!(texts[0], "▾ Skills (2)");
    assert!(texts.contains(&"  • alpha"));
    assert!(texts.contains(&"  • 中文技能"));
    assert!(texts.contains(&"▾ MCP (1)"));
    assert!(texts.contains(&"  • server (2 tools)"));
    let collapsed = build_right_panel_rows(&skills, &mcp, true, true);
    let texts: Vec<&str> = collapsed.iter().map(|row| row.text.as_str()).collect();
    assert_eq!(texts, vec!["▸ Skills (2)", "", "▸ MCP (1)"]);
    let empty = build_right_panel_rows(&[], &[], false, false);
    let texts: Vec<&str> = empty.iter().map(|row| row.text.as_str()).collect();
    assert!(texts.contains(&"  (none)"));
}
#[test]
fn right_panel_lines_truncate_scroll_and_keep_hit_columns() {
    let skills = vec![
        ActiveSkillInfo {
            name: "active-skill".into(),
            description: "desc".into(),
        },
        ActiveSkillInfo {
            name: "中文技能".into(),
            description: "desc".into(),
        },
    ];
    let mcp = vec![ActiveMcpInfo {
        name: "mcp-server".into(),
        tool_count: 3,
    }];
    let mut scroll = 0;
    let (lines, hits) = render_right_panel_lines(
        &skills,
        &mcp,
        false,
        false,
        &mut scroll,
        None,
        31,
        12,
        71,
        2,
    );
    assert_eq!(lines.len(), 12);
    for line in &lines {
        assert_eq!(display_width(&strip_ansi_sequences(line)), 31);
    }
    let text = lines
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("▾ Skills (2)"), "{text}");
    assert!(text.contains("• active-skill"), "{text}");
    assert!(text.contains("• 中文技能"), "{text}");
    assert!(text.contains("▾ MCP (1)"), "{text}");
    assert!(text.contains("• mcp-server (3 tools)"), "{text}");
    let (_, (group, start, end)) = hits
        .iter()
        .find(|(_, (group, _, _))| *group == RightPanelGroup::Skills)
        .unwrap();
    assert_eq!(*group, RightPanelGroup::Skills);
    assert!(*start > 71 && *end > *start);

    let (narrow, _) =
        render_right_panel_lines(&skills, &mcp, false, false, &mut scroll, None, 10, 8, 71, 2);
    for line in &narrow {
        assert_eq!(display_width(&strip_ansi_sequences(line)), 10);
    }
    let narrow_text = narrow
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(narrow_text.contains('…'), "{narrow_text}");

    let many: Vec<ActiveSkillInfo> = (1..=30)
        .map(|i| ActiveSkillInfo {
            name: format!("s{i}"),
            description: String::new(),
        })
        .collect();
    let mut scroll = 0;
    let (_, _) =
        render_right_panel_lines(&many, &[], false, false, &mut scroll, None, 20, 5, 71, 2);
    assert_eq!(scroll, 0);
    scroll = 10;
    let (scrolled, _) =
        render_right_panel_lines(&many, &[], false, false, &mut scroll, None, 20, 5, 71, 2);
    let scrolled_text = scrolled
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        scrolled_text.contains("s10") || scrolled_text.contains("s9"),
        "{scrolled_text}"
    );
    assert!(!scrolled_text.contains("Skills (30)"), "{scrolled_text}");
}
#[test]
fn right_panel_renders_toggles_hovers_and_scrolls() {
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
    // Fit a right panel on the default 80-col test terminal while keeping
    // the main content floor: narrow sidebar 8, right reserve 7 (panel 6).
    app.layout_prefs.sidebar_width = Some(8);
    app.layout_prefs.right_width = Some(7);
    app.active_skills = vec![ActiveSkillInfo {
        name: "active-skill".into(),
        description: "desc".into(),
    }];
    app.active_mcp = vec![ActiveMcpInfo {
        name: "mcp-server".into(),
        tool_count: 3,
    }];
    let mut out = String::new();
    app.render(&mut out);
    let (cols, rows) = terminal_size();
    let cols = cols.max(20);
    let rows = rows.max(1);
    for row in app.prev_frame.iter().skip(1).take(rows.saturating_sub(2)) {
        assert_eq!(
            display_width(&strip_ansi_sequences(row)),
            cols,
            "row width mismatch: {:?}",
            strip_ansi_sequences(row)
        );
    }
    let skills_hit = app
        .right_panel_hit_rows
        .iter()
        .find(|(_, (group, _, _))| *group == RightPanelGroup::Skills)
        .map(|(row, (_, start, end))| (*row, *start, *end))
        .expect("skills header hit");
    let (hit_y, hit_start, _hit_end) = skills_hit;
    app.update_hover(hit_start, hit_y);
    assert_eq!(app.hover_right_panel_row, Some(hit_y));
    let mut out = String::new();
    app.render(&mut out);
    assert!(
        app.prev_frame
            .get(hit_y.saturating_sub(1))
            .is_some_and(|line| line.contains("48;5;238")),
        "{:?}",
        app.prev_frame.get(hit_y.saturating_sub(1))
    );
    app.handle_key(Key::MouseDown {
        x: hit_start,
        y: hit_y,
    });
    assert!(app.right_panel_skills_collapsed);
    let mut out = String::new();
    app.render(&mut out);
    let collapsed = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(collapsed.contains('▸'), "{collapsed}");
    app.toggle_right_panel_group(RightPanelGroup::Skills);
    app.active_skills = (1..=40)
        .map(|i| ActiveSkillInfo {
            name: format!("skill-{i}"),
            description: String::new(),
        })
        .collect();
    app.right_panel_scroll = 0;
    app.dirty = true;
    let mut out = String::new();
    app.render(&mut out);
    let before = app.right_panel_scroll;
    app.handle_key(Key::WheelDown { x: cols, y: 3 });
    assert!(app.right_panel_scroll > before);
    app.handle_key(Key::WheelUp { x: cols, y: 3 });
    assert_eq!(app.right_panel_scroll, before);
    let (sidebar_w, main_w) = app.layout_widths(cols);
    let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
    let right_border = main_x + main_w + 1;
    for (_, start, _) in app.right_panel_hit_rows.values() {
        assert!(
            *start > right_border + 2,
            "hit start {start} vs border {right_border}"
        );
    }
}
#[test]
fn terminal_capabilities_degrade_colors_sync_output_mouse_paste_and_osc52() {
    // Setup/teardown sequences only enable supported terminal modes.
    let full = TerminalCapabilities::full();
    let setup = terminal_setup_sequence(full);
    assert!(setup.contains("?2004h") && setup.contains("?1000h") && setup.contains("?1006h"));
    let reduced = TerminalCapabilities {
        color_depth: ColorDepth::Mono,
        synchronized_output: false,
        bracketed_paste: false,
        mouse: false,
        osc52: false,
        osc8: false,
    };
    let setup_reduced = terminal_setup_sequence(reduced);
    assert!(setup_reduced.contains("?1049h") && setup_reduced.contains("?25l"));
    assert!(!setup_reduced.contains("?2004h"));
    assert!(!setup_reduced.contains("?1000h"));
    let teardown = terminal_teardown_sequence(full);
    assert!(teardown.contains("?2004l") && teardown.contains("?1000l"));
    let teardown_reduced = terminal_teardown_sequence(reduced);
    assert!(!teardown_reduced.contains("?2004l"));
    assert!(!teardown_reduced.contains("?1000l"));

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
    let mut full_out = String::new();
    app.render(&mut full_out);
    assert!(
        full_out.contains("\x1b[?2026h"),
        "full caps should sync output"
    );
    assert!(
        app.prev_frame.iter().any(|line| line.contains(";5;")),
        "full caps should keep 256-color styles"
    );

    // Monochrome + no synchronized output: colors stripped, no sync escapes.
    app.terminal_caps = reduced;
    let mut mono_out = String::new();
    app.render(&mut mono_out);
    assert!(!mono_out.contains("?2026h") && !mono_out.contains("?2026l"));
    assert!(
        app.prev_frame.iter().all(|line| !line.contains(";5;")
            && !line.contains("\x1b[38;")
            && !line.contains("\x1b[48;")),
        "{:?}",
        app.prev_frame
    );
    assert!(
        app.prev_frame
            .iter()
            .any(|line| strip_ansi_sequences(line).contains("dipi ")),
        "{:?}",
        app.prev_frame
    );

    // ANSI16 maps 256/truecolor SGR to basic colors.
    app.terminal_caps = TerminalCapabilities {
        color_depth: ColorDepth::Ansi16,
        ..full
    };
    let mut ansi16_out = String::new();
    app.render(&mut ansi16_out);
    assert!(
        app.prev_frame.iter().all(|line| !line.contains(";5;")),
        "ansi16 should not emit 256-color parameters"
    );
    assert!(app.prev_frame.iter().any(|line| line.contains("\x1b[")));

    // OSC 8 disabled: links remain plain text with visible URL fallback.
    app.entries.push(Entry::Assistant {
        blocks: vec![ContentBlock::text("[site](https://example.com)")],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 0,
    });
    app.transcript_dirty = true;
    app.terminal_caps = TerminalCapabilities {
        color_depth: ColorDepth::Ansi16,
        osc8: false,
        ..full
    };
    let mut no_osc8 = String::new();
    app.render(&mut no_osc8);
    assert!(
        !no_osc8.contains("\x1b]8;"),
        "OSC8 should be stripped when disabled"
    );
    let plain_all = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        plain_all.contains("site (https://example.com)"),
        "{plain_all}"
    );

    // OSC 52 disabled: copy reports availability instead of emitting escape.
    app.terminal_caps.osc52 = false;
    app.entries.push(Entry::Assistant {
        blocks: vec![ContentBlock::text("copy me")],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 0,
    });
    app.notifications.clear();
    app.handle_slash_command("/copy message");
    assert!(app.pending_clipboard_escape.is_none());
    assert!(
        app.notifications.iter().any(|n| n
            .text
            .contains("Copy unavailable: terminal does not support OSC 52")),
        "{:?}",
        app.notifications
    );
}
#[cfg(unix)]
#[test]
fn clipboard_command_fallback_copies_when_osc52_disabled_and_reports_failures() {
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
    app.entries.push(Entry::Assistant {
        blocks: vec![ContentBlock::text("中文 fallback copy")],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 0,
    });
    app.terminal_caps.osc52 = false;
    let out_file = dir.path().join("clipboard.txt");
    app.clipboard_command = Some(format!("cat > \"{}\"", out_file.display()));
    app.handle_slash_command("/copy message");
    assert!(app.pending_clipboard_escape.is_none());
    assert_eq!(
        std::fs::read_to_string(&out_file).unwrap(),
        "中文 fallback copy"
    );
    assert_eq!(app.notifications[0].key, NotificationKey::Copied);
    assert!(app.notifications[0].text.contains("Copied"));

    app.notifications.clear();
    app.clipboard_command = Some("exit 7".into());
    app.handle_slash_command("/copy message");
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.starts_with("Copy failed:")),
        "{:?}",
        app.notifications
    );
}
#[test]
fn prompt_attachment_size_validation_rejects_oversized_payloads_and_keeps_input() {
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
    app.editor.set_text("keep this prompt");
    app.pending_images.push(PendingImage {
        name: "huge.png".into(),
        mime_type: "image/png".into(),
        data: String::new(),
        size: dipi_client::presentation::attachments::MAX_IMAGE_BYTES + 1,
    });
    app.submit_editor(false);
    assert_eq!(app.editor.text(), "keep this prompt");
    assert_eq!(app.pending_images.len(), 1);
    assert!(!app.streaming);
    let text = app.notifications[0].text.clone();
    assert!(text.contains("too large"), "{text}");
    assert!(text.contains("compress or remove"), "{text}");

    // Multiple valid images whose base64 payload exceeds the 32 MiB frame limit.
    app.pending_images.clear();
    let max_raw = dipi_client::presentation::attachments::MAX_IMAGE_BYTES;
    for idx in 0..3 {
        app.pending_images.push(PendingImage {
            name: format!("img{idx}.png"),
            mime_type: "image/png".into(),
            data: String::new(),
            size: max_raw,
        });
    }
    app.submit_editor(false);
    assert_eq!(app.editor.text(), "keep this prompt");
    assert_eq!(app.pending_images.len(), 3);
    assert!(!app.streaming);
    let text = app.notifications[0].text.clone();
    assert!(
        text.contains("Prompt too large after base64 encoding"),
        "{text}"
    );
    assert!(text.contains("compress or remove attachments"), "{text}");
    let estimated = app.prompt_payload_estimated_bytes("keep this prompt");
    assert!(
        estimated > dipi_client::presentation::attachments::MAX_PROMPT_FRAME_BYTES,
        "{estimated}"
    );

    // A small payload validates successfully.
    app.pending_images.clear();
    app.pending_images.push(PendingImage {
        name: "ok.png".into(),
        mime_type: "image/png".into(),
        data: "QUJD".into(),
        size: 3,
    });
    assert!(app.validate_prompt_payload_size("hello").is_ok());
}
#[test]
fn attachment_preview_list_remove_and_replace_show_clear_state() {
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
    app.pending_images.push(PendingImage {
        name: "shot.png".into(),
        mime_type: "image/png".into(),
        data: "QUJD".into(),
        size: 1234,
    });
    app.pending_text_files.push(PendingTextFile {
        name: "note.txt".into(),
        content: "first".into(),
        size: 5,
        truncated: false,
    });

    let preview = app.attachment_preview_block(120);
    assert_eq!(preview.len(), 1);
    let plain = strip_ansi_sequences(&preview[0]);
    assert!(plain.contains("Attachments:"), "{plain}");
    assert!(plain.contains("[image] shot.png (image/png"), "{plain}");
    assert!(plain.contains("[file] note.txt"), "{plain}");
    assert!(preview[0].contains(ATTACHMENT_PREVIEW_STYLE));
    let narrow = app.attachment_preview_block(40);
    assert!(narrow.len() >= 2, "narrow preview should wrap: {narrow:?}");
    for line in &narrow {
        assert_eq!(display_width(&strip_ansi_sequences(line)), 40);
    }

    let mut out = String::new();
    app.render(&mut out);
    let frame_plain: String = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(frame_plain.contains("Attachments:"), "{frame_plain}");
    assert!(frame_plain.contains("shot.png"), "{frame_plain}");
    assert!(frame_plain.contains("note.txt"), "{frame_plain}");

    // The command list gives a numbered preview and the same details.
    app.handle_slash_command("/attach");
    let info_text = app
        .entries
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Info { text, .. } => Some(text.clone()),
            _ => None,
        })
        .expect("attachment list info");
    assert!(info_text.contains("Attachments (2):"), "{info_text}");
    assert!(info_text.contains("1. [image] shot.png"), "{info_text}");
    assert!(info_text.contains("2. [file] note.txt"), "{info_text}");

    // Removing one updates state and reports the remaining count.
    app.handle_slash_command("/detach 1");
    assert_eq!(app.attachment_count(), 1);
    assert_eq!(app.pending_images.len(), 0);
    assert_eq!(app.pending_text_files.len(), 1);
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("Removed attachment shot.png (1 remaining)")),
        "{:?}",
        app.notifications
    );
    app.handle_slash_command("/detach");
    assert_eq!(app.attachment_count(), 0);
    assert!(app.attachment_preview_block(60).is_empty());
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text == "Cleared attachments")
    );

    // Attaching a file with the same name replaces the pending attachment.
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("note.txt"), "first body").unwrap();
    app.workspace_cwd = work.path().to_string_lossy().to_string();
    app.handle_slash_command("/attach note.txt");
    assert_eq!(app.pending_text_files.len(), 1);
    assert_eq!(app.pending_text_files[0].content, "first body");
    std::fs::write(work.path().join("note.txt"), "updated body").unwrap();
    app.handle_slash_command("/attach note.txt");
    assert_eq!(app.pending_text_files.len(), 1);
    assert_eq!(app.pending_text_files[0].content, "updated body");
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("Replaced attachment [file] note.txt")),
        "{:?}",
        app.notifications
    );
    std::fs::write(work.path().join("other.txt"), "other").unwrap();
    app.handle_slash_command("/attach other.txt");
    assert_eq!(app.pending_text_files.len(), 2);
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("Attached [file] other.txt")),
        "{:?}",
        app.notifications
    );
}
#[test]
fn scrollbar_geometry_and_drag_mapping() {
    assert_eq!(scrollbar_geometry(10, 20, 0), None);
    let top = scrollbar_geometry(100, 20, 0).unwrap();
    assert_eq!(top.max_top, 80);
    assert_eq!(top.thumb_height, 4);
    assert_eq!(top.thumb_top, 0);
    let middle = scrollbar_geometry(100, 20, 40).unwrap();
    assert_eq!(middle.thumb_top, 8);
    let bottom = scrollbar_geometry(100, 20, 80).unwrap();
    assert_eq!(bottom.thumb_top, 16);
    // Short thumb floor and non-divisible rounding.
    let small = scrollbar_geometry(21, 20, 1).unwrap();
    assert_eq!(small.thumb_height, 19);
    assert_eq!(small.thumb_top, 1);
    // Pointer mapping round-trips thumb positions and clamps at both ends.
    let middle = scrollbar_geometry(100, 20, 40).unwrap();
    assert_eq!(scrollbar_top_for_pointer(&middle, 0, 0), 0);
    assert_eq!(scrollbar_top_for_pointer(&middle, 16, 0), 80);
    assert_eq!(scrollbar_top_for_pointer(&middle, 8, 0), 40);
    assert_eq!(scrollbar_top_for_pointer(&middle, 99, 0), 80);
    assert_eq!(scrollbar_top_for_pointer(&middle, 8, 2), 30);
    // Track cells always reserve the gutter; thumb uses block glyph, track
    // uses a thin vertical line, and active hover/drag recolors the thumb.
    let cells = scrollbar_track_cells(Some(middle), 20, false);
    assert_eq!(cells.len(), 20);
    assert_eq!(cells[7], Some(('│', SCROLLBAR_TRACK_STYLE)));
    assert_eq!(cells[8], Some(('█', SCROLLBAR_THUMB_STYLE)));
    assert_eq!(cells[11], Some(('█', SCROLLBAR_THUMB_STYLE)));
    assert_eq!(cells[12], Some(('│', SCROLLBAR_TRACK_STYLE)));
    let active = scrollbar_track_cells(Some(middle), 20, true);
    assert_eq!(active[8], Some(('█', BOLD_CYAN)));
    assert!(
        scrollbar_track_cells(None, 5, false)
            .iter()
            .all(Option::is_none)
    );
    assert_eq!(transcript_content_width(119), 118);
    assert_eq!(transcript_content_width(1), 1);
}
#[test]
fn pinned_scroll_stays_fixed_when_new_output_arrives_and_jump_bottom_resumes_follow() {
    let transcript_h = 20;
    let len = 100usize;
    let pinned_top = 50usize;
    let scroll = scroll_offset_for_pinned_top(len, transcript_h, pinned_top);
    let (view_start, view_end, _) = layout_viewport(len, &[], &[], transcript_h, scroll);
    assert_eq!(view_start, pinned_top);
    assert_eq!(view_end - view_start, transcript_h);

    // New streamed output grows the transcript, but the viewport stays anchored.
    let grown = 130usize;
    let scroll_after = scroll_offset_for_pinned_top(grown, transcript_h, pinned_top);
    let (view_start2, _, _) = layout_viewport(grown, &[], &[], transcript_h, scroll_after);
    assert_eq!(view_start2, pinned_top);

    // Explicit jump-to-bottom uses zero offset and follows new lines.
    let (bottom_start, bottom_end, _) = layout_viewport(grown, &[], &[], transcript_h, 0);
    assert_eq!(bottom_start, grown - transcript_h);
    assert_eq!(bottom_end, grown);
    assert_eq!(transcript_height_for(40, 1, 0, 0), 36);
    assert_eq!(transcript_height_for(40, 1, 0, 3), 33);
    assert!(matches!(parse_csi_sequence("1;5F"), Some(Key::JumpBottom)));
    assert!(matches!(
        parse_csi_sequence("<35;10;5M"),
        Some(Key::MouseMove { x: 10, y: 5 })
    ));
}
#[test]
fn question_modal_rows_always_end_with_custom_input_option() {
    let mut modal = QuestionModal {
        question_id: "q1".into(),
        question: "Which option should I use?".into(),
        options: vec!["Option A".into(), "Option B".into()],
        selected: 0,
        input_mode: false,
        input: String::new(),
    };
    let rows = build_question_modal_rows(&modal, 80);
    let text: Vec<String> = rows.iter().map(|(t, _, _)| t.clone()).collect();
    assert!(
        text.iter()
            .any(|t| t.contains("Which option should I use?"))
    );
    assert!(text.iter().any(|t| t.contains("Option A")));
    assert!(text.iter().any(|t| t.contains("Option B")));
    assert!(
        text.iter()
            .any(|t| t.contains("✎ Other (type your own answer)"))
    );
    // Option rows are clickable; last clickable row is the custom option.
    let clickable: Vec<usize> = rows.iter().filter_map(|(_, _, hit)| *hit).collect();
    assert_eq!(clickable, vec![0, 1, 2]);
    assert_eq!(
        rows.iter()
            .find(|(t, _, _)| t.contains("✎ Other"))
            .and_then(|(_, _, hit)| *hit),
        Some(2)
    );
    // Selecting the custom row and entering input shows the typed answer.
    modal.selected = 2;
    modal.input_mode = true;
    modal.input = "我的答案".into();
    let rows = build_question_modal_rows(&modal, 80);
    let text: Vec<String> = rows.iter().map(|(t, _, _)| t.clone()).collect();
    assert!(text.iter().any(|t| t.contains("✎ Other: 我的答案")));
    assert!(text.iter().any(|t| t.contains("✎ > 我的答案█")));
    // Narrow widths still render without overflow.
    for (line, _, _) in build_question_modal_rows(&modal, 24) {
        assert!(display_width(&line) <= 24, "{line:?}");
    }
}
#[test]
fn activity_scanner_matches_opencode_knight_rider_cycle() {
    let cells = |frame: usize| -> String {
        (0..ACTIVITY_SCANNER_WIDTH)
            .map(|idx| activity_scanner_cell(frame, idx).0)
            .collect()
    };
    assert_eq!(cells(0), "■⬝⬝⬝⬝⬝⬝⬝");
    assert_eq!(cells(1), "■■⬝⬝⬝⬝⬝⬝");
    assert_eq!(cells(7), "⬝⬝■■■■■■");
    assert_eq!(cells(17), "⬝⬝⬝⬝⬝⬝■■");
    assert_eq!(cells(23), "■■■■■■⬝⬝");
    assert_eq!(cells(54), cells(0));

    // Lead/trail colors follow opencode's directional trail order.
    assert_eq!(activity_scanner_cell(0, 0).1, ACTIVITY_TRAIL_STYLES[0]);
    assert_eq!(activity_scanner_cell(1, 1).1, ACTIVITY_TRAIL_STYLES[0]);
    assert_eq!(activity_scanner_cell(1, 0).1, ACTIVITY_TRAIL_STYLES[1]);
    assert!(activity_scanner_state(8).is_holding, "right-edge hold");
    assert_eq!(activity_scanner_state(17).active_position, 6);
    assert!(!activity_scanner_state(17).is_moving_forward);
    assert_eq!(activity_scanner_state(24).active_position, 0);
    assert!(activity_scanner_state(24).is_holding);
}
#[test]
fn model_display_label_prefers_name_and_falls_back_to_provider_id() {
    assert_eq!(
        model_display_label(
            "opencode-go",
            "deepseek-v4.1-flash",
            Some("DeepSeek V4.1 Flash")
        ),
        Some("DeepSeek V4.1 Flash".to_string())
    );
    // A defaulted name equal to the id counts as "no name".
    assert_eq!(
        model_display_label(
            "opencode-go",
            "deepseek-v4.1-flash",
            Some("deepseek-v4.1-flash")
        ),
        Some("opencode-go/deepseek-v4.1-flash".to_string())
    );
    assert_eq!(
        model_display_label("opencode-go", "deepseek-v4.1-flash", None),
        Some("opencode-go/deepseek-v4.1-flash".to_string())
    );
}
#[test]
fn input_footer_activity_icons_are_real_icons_with_labels() {
    let plain = |kind: ActivityKind, frame: usize| {
        strip_ansi_sequences(&activity_status_ansi(kind, frame, true))
    };
    assert_eq!(plain(ActivityKind::Idle, 0), "💤 Idle");
    assert_eq!(
        plain(ActivityKind::WaitingForModel, 0),
        "⏳ Waiting for model ■⬝⬝⬝⬝⬝⬝⬝"
    );
    assert_eq!(plain(ActivityKind::Thinking, 0), "🤔 Thinking ■⬝⬝⬝⬝⬝⬝⬝");
    assert_eq!(plain(ActivityKind::Thinking, 1), "🤔 Thinking ■■⬝⬝⬝⬝⬝⬝");
    assert_eq!(plain(ActivityKind::Thinking, 17), "🤔 Thinking ⬝⬝⬝⬝⬝⬝■■");
    assert_eq!(
        plain(ActivityKind::GeneratingResponse, 0),
        "💬 Generating response ■⬝⬝⬝⬝⬝⬝⬝"
    );
    assert_eq!(
        plain(ActivityKind::CallingCommand, 0),
        "💻 Calling command ■⬝⬝⬝⬝⬝⬝⬝"
    );
    assert_eq!(
        plain(ActivityKind::CallingMcpRequest, 0),
        "🔌 Calling MCP request ■⬝⬝⬝⬝⬝⬝⬝"
    );
    assert_eq!(
        plain(ActivityKind::CallingFileEdit, 0),
        "📝 Calling file edit ■⬝⬝⬝⬝⬝⬝⬝"
    );
    assert_eq!(
        plain(ActivityKind::CallingTool, 0),
        "⚙ Calling tool ■⬝⬝⬝⬝⬝⬝⬝"
    );
    assert!(
        activity_status_ansi(ActivityKind::Thinking, 0, true).contains(ACTIVITY_TRAIL_STYLES[0])
    );
    assert!(
        activity_status_ansi(ActivityKind::Thinking, 1, true).contains(ACTIVITY_TRAIL_STYLES[1])
    );
    assert_eq!(
        strip_ansi_sequences(&activity_status_ansi(ActivityKind::Thinking, 0, false)),
        "🤔 Thinking"
    );
    // Idle never gets a scanner.
    assert!(!plain(ActivityKind::Idle, 0).contains('■'));
}
#[test]
fn input_footer_wide_single_line_left_right_with_middle_gap() {
    let content = footer_content(
        "~/workspace/dipi",
        ActivityKind::Thinking,
        "DeepSeek V4.1 Flash",
        "high",
        "ctx 13% 132.3k/1M",
    );
    assert_eq!(input_footer_required_rows(120, &content), 1);
    assert_eq!(
        input_footer_block_rows(120, &content),
        input_footer_required_rows(120, &content) + INPUT_FOOTER_BOTTOM_GAP
    );
    let rows = render_input_footer_rows(&content, 0, 120);
    assert_eq!(rows.len(), 1);
    let ansi = &rows[0];
    assert!(ansi.contains(INPUT_FOOTER_BG), "{ansi:?}");
    assert!(ansi.contains(INPUT_FOOTER_CWD_STYLE), "{ansi:?}");
    assert!(ansi.contains(INPUT_FOOTER_STATUS_STYLE), "{ansi:?}");
    assert!(ansi.contains(INPUT_FOOTER_MODEL_STYLE), "{ansi:?}");
    assert!(ansi.contains(INPUT_FOOTER_THINKING_STYLE), "{ansi:?}");
    assert!(ansi.contains(INPUT_FOOTER_CONTEXT_STYLE), "{ansi:?}");
    assert!(ansi.contains(INPUT_FOOTER_SEP_STYLE), "{ansi:?}");
    let plain = strip_ansi_sequences(ansi);
    assert!(
        plain.starts_with(" ~/workspace/dipi | 🤔 Thinking ■⬝⬝⬝⬝⬝⬝⬝"),
        "{plain:?}"
    );
    assert!(
        plain.ends_with("DeepSeek V4.1 Flash | high | ctx 13% 132.3k/1M "),
        "{plain:?}"
    );
    // Symmetric 1-cell padding inside both borders.
    assert_eq!(plain.len() - plain.trim_start().len(), 1, "{plain:?}");
    assert_eq!(plain.len() - plain.trim_end().len(), 1, "{plain:?}");
    assert_eq!(display_width(&plain), 120);
    // Middle gap is blank spaces, preserving left/right alignment.
    let end_marker = "⬝⬝⬝⬝⬝⬝⬝";
    let left_end = plain.find(end_marker).unwrap() + end_marker.len();
    let right_start = plain.rfind("DeepSeek").unwrap();
    let gap = &plain[left_end..right_start];
    assert!(gap.len() >= 2, "{plain:?}");
    assert!(gap.chars().all(|c| c == ' '), "{plain:?}");
    // Idle has no scanner.
    let idle = footer_content(
        "~/workspace/dipi",
        ActivityKind::Idle,
        "DeepSeek V4.1 Flash",
        "high",
        "ctx 13% 132.3k/1M",
    );
    let rows = render_input_footer_rows(&idle, 0, 120);
    assert!(rows[0].contains(INPUT_FOOTER_IDLE_STYLE));
    let plain = strip_ansi_sequences(&rows[0]);
    assert!(
        plain.starts_with(" ~/workspace/dipi | 💤 Idle"),
        "{plain:?}"
    );
}
#[test]
fn input_footer_narrow_uses_two_lines_and_compresses_fields() {
    let content = footer_content(
        "/home/jinchk/workspace/dipi",
        ActivityKind::GeneratingResponse,
        "DeepSeek V4.1 Flash",
        "high",
        "ctx 13% 132.3k/1M",
    );
    assert_eq!(input_footer_required_rows(64, &content), 2);
    let rows = render_input_footer_rows(&content, 0, 64);
    assert_eq!(rows.len(), 2);
    let l1 = strip_ansi_sequences(&rows[0]);
    let l2 = strip_ansi_sequences(&rows[1]);
    assert!(
        l1.starts_with(" /home/jinchk/workspace/dipi | 💬 Generating response"),
        "{l1:?}"
    );
    assert_eq!(l2.trim(), "DeepSeek V4.1 Flash | high | ctx 13% 132.3k/1M");
    // Line 2 is right-aligned; both lines are padded to the input width.
    assert_eq!(display_width(&l1), 64);
    assert_eq!(display_width(&l2), 64);
    assert!(l1.starts_with(' ') && l1.ends_with(' '), "{l1:?}");
    assert!(l2.starts_with(' ') && l2.ends_with(' '), "{l2:?}");

    // Model truncates first when the right group is tight.
    let fitted = fit_input_footer_right(
        "DeepSeek V4.1 Flash",
        "high",
        "ctx 13% 132.3k/1M",
        "ctx 13%",
        45,
    );
    assert!(fitted.starts_with("DeepSe"), "{fitted:?}");
    assert!(fitted.contains('…'), "{fitted:?}");
    assert!(fitted.contains("high"), "{fitted:?}");
    assert!(!fitted.contains("thinking:"), "{fitted:?}");
    assert!(fitted.contains("ctx 13% 132.3k/1M"), "{fitted:?}");
    assert!(display_width(&fitted) <= 45, "{fitted:?}");

    // Tighter widths compact context, then fall back to truncating the
    // compact line if even that cannot fit with a model cell.
    let compact_ctx = fit_input_footer_right(
        "DeepSeek V4.1 Flash",
        "high",
        "ctx 13% 132.3k/1M",
        "ctx 13%",
        27,
    );
    assert!(compact_ctx.contains("ctx 13%"), "{compact_ctx:?}");
    assert!(!compact_ctx.contains("132.3k"), "{compact_ctx:?}");
    assert!(compact_ctx.contains("high"), "{compact_ctx:?}");
    assert!(!compact_ctx.contains("thinking:"), "{compact_ctx:?}");
    assert!(display_width(&compact_ctx) <= 27, "{compact_ctx:?}");
    let tiny = fit_input_footer_right(
        "DeepSeek V4.1 Flash",
        "high",
        "ctx 13% 132.3k/1M",
        "ctx 13%",
        18,
    );
    assert!(tiny.contains("high"), "{tiny:?}");
    assert!(tiny.contains("ctx 13%"), "{tiny:?}");
    assert!(!tiny.contains("thinking:"), "{tiny:?}");
    assert!(display_width(&tiny) <= 18, "{tiny:?}");

    // Very long cwd keeps its tail with a leading ellipsis; status stays.
    let long_cwd = footer_content(
        "/very/long/path/to/some/deep/workspace/dipi",
        ActivityKind::Thinking,
        "DeepSeek V4.1 Flash",
        "high",
        "ctx 13% 132.3k/1M",
    );
    let rows = render_input_footer_rows(&long_cwd, 0, 48);
    let l1 = strip_ansi_sequences(&rows[0]);
    assert!(l1.starts_with(" …"), "{l1:?}");
    assert!(l1.trim_end().ends_with("🤔 Thinking ■⬝⬝⬝⬝⬝⬝⬝"), "{l1:?}");
    assert_eq!(display_width(&l1), 48);
}
#[test]
fn input_footer_context_color_tracks_usage() {
    assert_eq!(context_usage_style(10.0, true), INPUT_FOOTER_CONTEXT_STYLE);
    assert_eq!(context_usage_style(69.9, true), INPUT_FOOTER_CONTEXT_STYLE);
    assert_eq!(
        context_usage_style(70.0, true),
        INPUT_FOOTER_CONTEXT_WARN_STYLE
    );
    assert_eq!(
        context_usage_style(89.9, true),
        INPUT_FOOTER_CONTEXT_WARN_STYLE
    );
    assert_eq!(
        context_usage_style(90.0, true),
        INPUT_FOOTER_CONTEXT_HIGH_STYLE
    );
    assert_eq!(context_usage_style(0.0, false), INPUT_FOOTER_IDLE_STYLE);
}

#[test]
fn input_footer_content_sanitizes_control_sequences_from_cwd_and_model() {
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
    app.workspace_cwd = "/tmp/bad\x1b[31mred\nnext".into();
    app.current_model_label = "evil\x1b]52;c;AAAA\x07model".into();
    let content = app.input_footer_content();
    assert!(!content.cwd.contains('\x1b'), "{:?}", content.cwd);
    assert!(!content.cwd.contains('\n'), "{:?}", content.cwd);
    assert!(!content.model.contains('\x1b'), "{:?}", content.model);
    assert!(!content.model.contains('\x07'), "{:?}", content.model);
    let rows = render_input_footer_rows(&content, 0, 100);
    let joined = rows.join("\n");
    assert!(!joined.contains("\x1b[31m"), "{joined:?}");
    assert!(!joined.contains("\x1b]52"), "{joined:?}");
    assert!(!joined.contains('\x07'), "{joined:?}");
    assert!(joined.contains('␛'), "{joined:?}");
}
