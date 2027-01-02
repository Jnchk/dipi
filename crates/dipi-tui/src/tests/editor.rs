use super::prelude::*;

#[test]
fn editor_multiline_and_paste() {
    let mut ed = Editor::new();
    ed.insert_str("line1\nline两");
    assert_eq!(ed.row, 1);
    assert_eq!(ed.col, 5);
    assert_eq!(ed.text(), "line1\nline两");
    ed.backspace();
    assert_eq!(ed.text(), "line1\nline");
    ed.home();
    ed.delete();
    assert_eq!(ed.text(), "line1\nine");
    ed.move_up();
    ed.end();
    ed.newline();
    assert_eq!(ed.lines.len(), 3);
    let taken = ed.take();
    assert!(taken.contains('\n'));
    assert!(ed.is_empty());
    assert_eq!(ed.history.len(), 1);
}
#[test]
fn row_diff_avoids_full_redraw() {
    let mut prev = vec![String::new(); 4];
    let frame1 = vec![
        "header".to_string(),
        "line".to_string(),
        String::new(),
        "footer".to_string(),
    ];
    let u1 = frame_row_updates(&mut prev, &frame1);
    assert!(u1.contains("\x1b[1;1Hheader"));
    assert!(u1.contains("\x1b[2;1Hline"));
    assert!(u1.contains("\x1b[4;1Hfooter"));
    assert!(!u1.contains("\x1b[2J"));
    assert_eq!(prev, frame1);
    // Identical frame produces no terminal writes.
    assert!(frame_row_updates(&mut prev, &frame1).is_empty());
    // Editing only the footer row updates only that row.
    let mut frame2 = frame1.clone();
    frame2[3] = "footer2".to_string();
    let u2 = frame_row_updates(&mut prev, &frame2);
    assert!(u2.contains("\x1b[4;1Hfooter2"));
    assert!(!u2.contains("\x1b[1;1Hheader"));
    assert_eq!(frame_row_updates(&mut prev, &frame2), "");
}
#[test]
fn editor_cursor_uses_display_width_for_cjk_ime() {
    let chars: Vec<char> = "中文输入".chars().collect();
    let (visible, cells) = editor_visible_slice(&chars, Some(4), 100);
    assert_eq!(visible, "中文输入");
    assert_eq!(cells, 8);
    assert_eq!(3 + cells, 11);
    let chars: Vec<char> = "中文zenme".chars().collect();
    let (_, cells) = editor_visible_slice(&chars, Some(chars.len()), 100);
    assert_eq!(cells, 4 + 5);
    let chars: Vec<char> = "中文输入中文输入".chars().collect();
    let (visible, cells) = editor_visible_slice(&chars, Some(chars.len()), 12);
    assert!(display_width(&visible) <= 10);
    assert!(3 + cells <= 12);
    assert!(visible.ends_with('入'));
    let (clipped, _) = editor_visible_slice(&chars, None, 8);
    assert_eq!(clipped, "中文输");
}
#[test]
fn csi_parser_handles_arrows_wheel_and_mouse() {
    assert!(matches!(parse_csi_sequence("A"), Some(Key::Up)));
    assert!(matches!(parse_csi_sequence("B"), Some(Key::Down)));
    assert!(matches!(parse_csi_sequence("Z"), Some(Key::ShiftTab)));
    assert!(matches!(parse_csi_sequence("5~"), Some(Key::PageUp)));
    // Ctrl+Enter variants: CSI-u, kitty keypad, xterm modifyOtherKeys.
    assert!(matches!(parse_csi_sequence("13;5u"), Some(Key::CtrlEnter)));
    assert!(matches!(
        parse_csi_sequence("57414;5u"),
        Some(Key::CtrlEnter)
    ));
    assert!(matches!(parse_csi_sequence("13;6u"), Some(Key::CtrlEnter)));
    assert!(matches!(parse_csi_sequence("13;8u"), Some(Key::CtrlEnter)));
    assert!(matches!(
        parse_csi_sequence("27;5;13~"),
        Some(Key::CtrlEnter)
    ));
    assert!(matches!(parse_csi_sequence("13;5~"), Some(Key::CtrlEnter)));
    assert!(parse_csi_sequence("13;1u").is_none());
    // Shift+Enter inserts a newline (same as Ctrl+J/newline).
    assert!(matches!(parse_csi_sequence("13;2u"), Some(Key::Newline)));
    assert!(matches!(parse_csi_sequence("57414;2u"), Some(Key::Newline)));
    assert!(matches!(parse_csi_sequence("27;2;13~"), Some(Key::Newline)));
    assert!(matches!(parse_csi_sequence("13;2~"), Some(Key::Newline)));
    assert!(parse_csi_sequence("13;4u").is_none());
    assert!(matches!(
        parse_csi_sequence("<64;10;5M"),
        Some(Key::WheelUp { x: 10, y: 5 })
    ));
    assert!(matches!(
        parse_csi_sequence("<65;10;5M"),
        Some(Key::WheelDown { x: 10, y: 5 })
    ));
    // Modifier bits (Shift=4/Alt=8/Ctrl=16) still resolve to wheel directions.
    assert!(matches!(
        parse_csi_sequence("<68;10;5M"),
        Some(Key::WheelUp { x: 10, y: 5 })
    ));
    // Left press/drag/release drive text selection (coordinates preserved).
    assert!(matches!(
        parse_csi_sequence("<0;10;5M"),
        Some(Key::MouseDown { x: 10, y: 5 })
    ));
    assert!(matches!(
        parse_csi_sequence("<0;10;5m"),
        Some(Key::MouseUp { x: 10, y: 5 })
    ));
    assert!(matches!(
        parse_csi_sequence("<32;12;5M"),
        Some(Key::MouseDrag { x: 12, y: 5 })
    ));
    // Motion with modifiers still means left-button drag.
    assert!(matches!(
        parse_csi_sequence("<36;12;5M"),
        Some(Key::MouseDrag { x: 12, y: 5 })
    ));
    assert!(matches!(parse_csi_sequence("1;2A"), Some(Key::ShiftUp)));
    assert!(parse_csi_sequence("99;9A").is_none());
}
#[test]
fn autocomplete_filters_commands_and_files() {
    let commands = builtin_commands();
    let matches = filter_command_items(&commands, "mod");
    let names: Vec<&str> = matches.iter().map(|i| i.value.as_str()).collect();
    assert!(names.contains(&"model"), "{names:?}");
    assert!(names.contains(&"models"), "{names:?}");
    assert_eq!(filter_command_items(&commands, "help")[0].value, "help");
    let dirs = vec!["src".to_string(), "src/nested".to_string()];
    let files = vec!["src/main.rs".to_string(), "README.md".to_string()];
    let found = filter_file_items(&dirs, &files, "main", true);
    assert_eq!(found[0].value, "src/main.rs");
    let path_matches = filter_file_items(&dirs, &files, "src/", false);
    assert!(
        path_matches.iter().any(|i| i.value == "src/main.rs"),
        "{:?}",
        path_matches.iter().map(|i| &i.value).collect::<Vec<_>>()
    );
    let dir_matches = filter_file_items(&dirs, &files, "nested", true);
    assert_eq!(dir_matches[0].value, "src/nested/");
    assert!(dir_matches[0].is_dir);
}
#[test]
fn editor_history_cycles_and_restores_draft() {
    let mut ed = Editor::new();
    ed.set_text("first");
    assert_eq!(ed.take(), "first");
    ed.set_text("second");
    assert_eq!(ed.take(), "second");
    assert!(ed.is_empty());
    // Up starts at the newest entry and wraps at the oldest.
    ed.history_prev();
    assert_eq!(ed.text(), "second");
    ed.history_prev();
    assert_eq!(ed.text(), "first");
    ed.history_prev();
    assert_eq!(ed.text(), "second");
    // Down past newest restores the empty draft, then becomes a no-op.
    ed.history_next();
    assert_eq!(ed.text(), "");
    assert!(ed.is_empty());
    ed.history_next();
    assert_eq!(ed.text(), "");
    // Non-empty draft is restored when moving down past newest.
    ed.set_text("draft prompt");
    ed.history_prev();
    assert_eq!(ed.text(), "second");
    ed.history_prev();
    assert_eq!(ed.text(), "first");
    ed.history_next();
    assert_eq!(ed.text(), "second");
    ed.history_next();
    assert_eq!(ed.text(), "draft prompt");
    assert_eq!(ed.history_pos, None);
    // Multiline input moves vertically first; history only at the top line.
    ed.clear();
    ed.set_text("line1\nline2");
    assert_eq!(ed.row, 1);
    ed.arrow_up();
    assert_eq!((ed.row, ed.text()), (0, "line1\nline2".to_string()));
    ed.arrow_up();
    assert_eq!(ed.text(), "second");
    ed.arrow_down();
    assert_eq!(ed.text(), "line1\nline2");
    ed.set_text("third");
    assert_eq!(ed.take(), "third");
    assert_eq!(ed.history.len(), 3);
    assert_eq!(ed.history_pos, None);
}
#[test]
fn multiline_paste_cjk_emoji_wrap_and_newline_regression() {
    let mut ed = Editor::new();
    let pasted = "第一行\r\n第二行 😀👍🏽\n第三行 e\u{301}\x1b\x07";
    ed.insert_str(pasted);
    assert_eq!(ed.lines.len(), 3);
    assert_eq!(ed.row, 2);
    assert_eq!(ed.text(), "第一行\n第二行 😀👍🏽\n第三行 e\u{301}");
    assert!(!ed.text().chars().any(|c| c != '\n' && c.is_control()));

    // Wrapping CJK, wide emoji, skin-tone modifier, and combining marks
    // must terminate, preserve characters, and respect display width.
    for width in [3usize, 5, 7] {
        let visuals = wrap_editor_lines(&ed.lines, width);
        let mut rebuilt: Vec<String> = vec![String::new(); ed.lines.len()];
        for visual in &visuals {
            let text = editor_visual_text(&ed.lines[visual.line_idx], visual);
            assert!(
                display_width(&text) <= width,
                "width {width}: {text:?} width {}",
                display_width(&text)
            );
            rebuilt[visual.line_idx].push_str(&text);
        }
        let expected: Vec<String> = ed.lines.iter().map(|l| l.iter().collect()).collect();
        assert_eq!(rebuilt, expected);
    }

    // Newline at a CJK/emoji boundary and undo/redo keep exact content.
    ed.set_text("中文😀\n下一行");
    ed.row = 0;
    ed.col = 0;
    ed.shift_right();
    ed.shift_right();
    assert_eq!(ed.selection_text().as_deref(), Some("中文"));
    ed.newline();
    assert_eq!(ed.text(), "\n😀\n下一行");
    assert!(ed.undo());
    assert_eq!(ed.text(), "中文😀\n下一行");
    assert!(ed.redo());
    assert_eq!(ed.text(), "\n😀\n下一行");

    // Backspace joins lines and cursor lands at the join boundary.
    ed.set_text("😀a\n中文");
    ed.row = 1;
    ed.col = 0;
    ed.backspace();
    assert_eq!(ed.text(), "😀a中文");
    assert_eq!((ed.row, ed.col), (0, 2)); // emoji(1 char) + a, cursor at char index 2
}
#[test]
fn app_paste_cjk_emoji_and_shift_enter_newline_regression() {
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
    app.handle_key(Key::Paste(
        "第一段\r\n第二段 😀\n第三段 👨\u{200d}👩\u{200d}👧\u{200d}👦".into(),
    ));
    assert_eq!(app.editor.lines.len(), 3);
    assert!(app.editor.text().contains("第一段\n第二段 😀\n第三段"));
    // Shift+Enter arrives as Key::Newline and inserts another line.
    app.handle_key(Key::Newline);
    app.handle_key(Key::Char('结'));
    app.handle_key(Key::Char('尾'));
    assert_eq!(app.editor.lines.len(), 4);
    assert_eq!(app.editor.lines[3].iter().collect::<String>(), "结尾");
    app.handle_key(Key::Backspace);
    app.handle_key(Key::Backspace);
    assert_eq!(app.editor.lines[3].len(), 0);
    app.handle_key(Key::Backspace);
    assert_eq!(app.editor.lines.len(), 3);
    // Render wraps without panicking or overflowing row geometry.
    let mut out = String::new();
    app.render(&mut out);
    assert!(!out.is_empty());
    // An empty bracketed paste must not clear existing editor content.
    app.editor.set_text("keep me");
    app.handle_key(Key::Paste(String::new()));
    assert_eq!(app.editor.text(), "keep me");
}
#[test]
fn terminal_key_compatibility_matrix_parses_csi_ss3_and_variants() {
    // Ctrl+Enter: kitty/CSI-u, keypad, xterm modifyOtherKeys, and CSV variant.
    for seq in ["13;5u", "57414;5u", "27;5;13~", "13;5~"] {
        assert!(
            matches!(parse_csi_sequence(seq), Some(Key::CtrlEnter)),
            "Ctrl+Enter form {seq}"
        );
    }
    // Shift+Enter variants.
    for seq in ["13;2u", "57414;2u", "27;2;13~", "13;2~"] {
        assert!(
            matches!(parse_csi_sequence(seq), Some(Key::Newline)),
            "Shift+Enter form {seq}"
        );
    }
    // Ctrl+arrow: xterm/tmux/Windows Terminal CSI with modifiers, rxvt bare modifier.
    for seq in ["1;5C", "5C"] {
        assert!(
            matches!(parse_csi_sequence(seq), Some(Key::CtrlRight)),
            "{seq}"
        );
    }
    for seq in ["1;5D", "5D"] {
        assert!(
            matches!(parse_csi_sequence(seq), Some(Key::CtrlLeft)),
            "{seq}"
        );
    }
    // Shift+arrow variants.
    for (seq, expected) in [
        ("1;2A", "up"),
        ("1;2B", "down"),
        ("1;2C", "right"),
        ("1;2D", "left"),
        ("2A", "up"),
        ("2C", "right"),
    ] {
        let key = parse_csi_sequence(seq).expect(seq);
        let tag = match key {
            Key::ShiftUp => "up",
            Key::ShiftDown => "down",
            Key::ShiftRight => "right",
            Key::ShiftLeft => "left",
            _ => "other",
        };
        assert_eq!(tag, expected, "{seq}");
    }
    // Home/End: xterm, VT100 (SS3), Linux console, rxvt forms.
    for seq in ["H", "1~", "7~"] {
        assert!(matches!(parse_csi_sequence(seq), Some(Key::Home)), "{seq}");
    }
    for seq in ["F", "4~", "8~"] {
        assert!(matches!(parse_csi_sequence(seq), Some(Key::End)), "{seq}");
    }
    assert!(matches!(parse_ss3_sequence('H'), Some(Key::Home)));
    assert!(matches!(parse_ss3_sequence('F'), Some(Key::End)));
    assert!(matches!(parse_ss3_sequence('A'), Some(Key::Up)));
    assert!(matches!(parse_ss3_sequence('D'), Some(Key::Left)));
    // PgUp/PgDn and Shift+Home/End.
    assert!(matches!(parse_csi_sequence("5~"), Some(Key::PageUp)));
    assert!(matches!(parse_csi_sequence("6~"), Some(Key::PageDown)));
    assert!(matches!(parse_csi_sequence("1;2H"), Some(Key::ShiftHome)));
    assert!(matches!(parse_csi_sequence("1;2F"), Some(Key::ShiftEnd)));
}
#[test]
fn editor_highlights_file_reference_tokens() {
    let line: Vec<char> = "@src/main.rs 中文 @未完成/路径 me@example.com @a @b"
        .chars()
        .collect();
    let ranges = file_reference_char_ranges(&line);
    let texts: Vec<String> = ranges
        .iter()
        .map(|(start, end)| line[*start..*end].iter().collect())
        .collect();
    assert_eq!(texts, vec!["@src/main.rs", "@未完成/路径", "@a", "@b"]);
    let visible: String = line.iter().collect();
    let ansi = render_editor_line_ansi("> ", &line, 0, &visible, CYAN, EDITOR_FILE_REF_STYLE, 80);
    assert_eq!(strip_ansi_sequences(&ansi), format!("> {visible}"));
    assert!(ansi.contains(EDITOR_FILE_REF_STYLE), "{ansi:?}");
    assert!(ansi.contains(CYAN), "{ansi:?}");
    // Highlighting wraps by logical char offset and leaves the raw text/copy clean.
    let prefix_text = "@verylongpath/with/中文";
    let wrapped_line: Vec<char> = prefix_text.chars().collect();
    let visuals = wrap_editor_lines(std::slice::from_ref(&wrapped_line), 6);
    let first_visible = editor_visual_text(&wrapped_line, &visuals[0]);
    let first_ansi = render_editor_line_ansi(
        "> ",
        &wrapped_line,
        visuals[0].start,
        &first_visible,
        CYAN,
        EDITOR_FILE_REF_STYLE,
        20,
    );
    let second_visible = editor_visual_text(&wrapped_line, &visuals[1]);
    let second_ansi = render_editor_line_ansi(
        "  ",
        &wrapped_line,
        visuals[1].start,
        &second_visible,
        CYAN,
        EDITOR_FILE_REF_STYLE,
        20,
    );
    assert!(first_ansi.contains(EDITOR_FILE_REF_STYLE));
    assert!(second_ansi.contains(EDITOR_FILE_REF_STYLE));
    assert_eq!(
        strip_ansi_sequences(&first_ansi),
        format!("> {first_visible}")
    );
    assert_eq!(
        strip_ansi_sequences(&second_ansi),
        format!("  {second_visible}")
    );
    // Email-like @ is not highlighted; editor raw lines are unchanged.
    let email: Vec<char> = "mail me@example.com".chars().collect();
    assert!(file_reference_char_ranges(&email).is_empty());
    assert_eq!(line.iter().collect::<String>(), visible);
}
#[test]
fn editor_wraps_by_display_width_and_maps_cursor_visual_rows() {
    let lines = vec![
        "你好世界abcd".chars().collect::<Vec<char>>(),
        "second".chars().collect::<Vec<char>>(),
    ];
    // content width 6: "你好世" (6 cells), "界abcd" (6), then logical line 2.
    let visuals = wrap_editor_lines(&lines, 6);
    assert_eq!(visuals.len(), 3);
    assert_eq!(editor_visual_text(&lines[0], &visuals[0]), "你好世");
    assert_eq!(editor_visual_text(&lines[0], &visuals[1]), "界abcd");
    assert_eq!(visuals[1].line_idx, 0);
    assert!(!visuals[1].is_first);
    assert_eq!(editor_visual_text(&lines[1], &visuals[2]), "second");
    assert_eq!(visuals[2].line_idx, 1);
    // Cursor at char boundary 3 is at start of second visual row.
    let (idx, cells) = editor_cursor_visual(&visuals, &lines, 0, 3);
    assert_eq!(idx, 1);
    assert_eq!(cells, 0);
    let (idx, cells) = editor_cursor_visual(&visuals, &lines, 0, 2);
    assert_eq!(idx, 0);
    assert_eq!(cells, 4);
    let (idx, cells) = editor_cursor_visual(&visuals, &lines, 0, 7);
    assert_eq!(idx, 1);
    assert_eq!(cells, 5);
    // Auto height grows with wrapped rows but capped, while manual override wins.
    assert_eq!(editor_visible_rows(1, None, 40), 1);
    assert_eq!(editor_visible_rows(5, None, 40), 5);
    assert_eq!(editor_visible_rows(20, None, 40), AUTO_EDITOR_MAX_ROWS);
    assert_eq!(editor_visible_rows(5, Some(3), 40), 3);
    assert_eq!(editor_visible_rows(5, Some(999), 40), 36);
    assert_eq!(input_rows_from_drag_y(35, 40, 1, 0), 3);
    assert_eq!(input_rows_from_drag_y(39, 40, 1, 0), 1);
    assert_eq!(input_rows_from_drag_y(34, 40, 2, 0), 3);
    assert_eq!(input_rows_from_drag_y(38, 40, 2, 0), 1);
}
#[test]
fn editor_click_maps_to_visible_character_cursor_position() {
    let lines = vec![vec!['a', 'b', 'c', 'd', 'e', 'f'], vec!['你', '好', 'x']];
    let rows = vec![
        EditorRowGeometry {
            screen_row: 20,
            line_idx: 0,
            start: 0,
            end: 3,
            content_start_col: 31,
            content_width: 3,
        },
        EditorRowGeometry {
            screen_row: 21,
            line_idx: 0,
            start: 3,
            end: 6,
            content_start_col: 31,
            content_width: 3,
        },
        EditorRowGeometry {
            screen_row: 22,
            line_idx: 1,
            start: 0,
            end: 3,
            content_start_col: 31,
            content_width: 5,
        },
    ];
    // Click outside the bordered main-content columns is ignored.
    assert_eq!(
        editor_cursor_at_screen_pos(29, 20, &rows, &lines, 30, 93),
        None
    );
    assert_eq!(
        editor_cursor_at_screen_pos(94, 20, &rows, &lines, 30, 93),
        None
    );
    // Main-content prefix/padding and character cells on the first visual row.
    assert_eq!(
        editor_cursor_at_screen_pos(30, 20, &rows, &lines, 30, 93),
        Some((0, 0))
    );
    assert_eq!(
        editor_cursor_at_screen_pos(31, 20, &rows, &lines, 30, 93),
        Some((0, 0))
    );
    assert_eq!(
        editor_cursor_at_screen_pos(33, 20, &rows, &lines, 30, 93),
        Some((0, 2))
    );
    assert_eq!(
        editor_cursor_at_screen_pos(90, 20, &rows, &lines, 30, 93),
        Some((0, 3))
    );
    // Continuation row maps into the same logical line at its wrap offset.
    assert_eq!(
        editor_cursor_at_screen_pos(31, 21, &rows, &lines, 30, 93),
        Some((0, 3))
    );
    assert_eq!(
        editor_cursor_at_screen_pos(34, 21, &rows, &lines, 30, 93),
        Some((0, 6))
    );
    // CJK: left cell is before the character, right cell is after it.
    assert_eq!(
        editor_cursor_at_screen_pos(31, 22, &rows, &lines, 30, 93),
        Some((1, 0))
    );
    assert_eq!(
        editor_cursor_at_screen_pos(32, 22, &rows, &lines, 30, 93),
        Some((1, 1))
    );
    assert_eq!(
        editor_cursor_at_screen_pos(35, 22, &rows, &lines, 30, 93),
        Some((1, 2))
    );
    assert_eq!(
        editor_cursor_at_screen_pos(36, 22, &rows, &lines, 30, 93),
        Some((1, 3))
    );
}
