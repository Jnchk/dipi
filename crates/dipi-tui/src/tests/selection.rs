use super::prelude::*;

#[test]
fn text_selection_extracts_plain_text_and_handles_cjk() {
    let frame = vec![
        "\x1b[7m  dipi 0.1.0 header\x1b[0m".to_string(),
        "  \x1b[1m●\x1b[0m hello 世界 world   ".to_string(),
        "  second line".to_string(),
        "  footer".to_string(),
    ];
    let selection = TextSelection {
        anchor: ScreenPos { row: 2, col: 5 },
        focus: ScreenPos { row: 3, col: 13 },
        finished: false,
        min_col: 1,
        max_col: 100,
    };
    let (start, end) = selection.normalized();
    assert_eq!(start, ScreenPos { row: 2, col: 5 });
    assert_eq!(end, ScreenPos { row: 3, col: 13 });
    let text = extract_selected_text(&frame, &selection);
    assert_eq!(text, "hello 世界 world\n  second line");
    let reverse = TextSelection {
        anchor: ScreenPos { row: 3, col: 13 },
        focus: ScreenPos { row: 2, col: 5 },
        finished: true,
        min_col: 1,
        max_col: 100,
    };
    assert_eq!(extract_selected_text(&frame, &reverse), text);
    // Partial selection of a double-width CJK character includes it whole.
    let cjk = TextSelection {
        anchor: ScreenPos { row: 2, col: 11 },
        focus: ScreenPos { row: 2, col: 11 },
        finished: false,
        min_col: 1,
        max_col: 100,
    };
    assert_eq!(extract_selected_text(&frame, &cjk), "世");
}
#[test]
fn selection_highlight_preserves_plain_text_and_restores_style() {
    let line = "\x1b[31mred\x1b[0m plain \x1b[1mbold\x1b[0m";
    let highlighted = highlight_ansi_range(line, 2, 8);
    assert_eq!(strip_ansi_sequences(&highlighted), "red plain bold");
    assert!(highlighted.contains(SELECT_STYLE), "{highlighted}");
    assert!(highlighted.contains("\x1b[31m"), "{highlighted}");
    assert!(highlighted.contains("\x1b[1m"), "{highlighted}");
    let unselected = highlight_ansi_range(line, 100, 110);
    assert_eq!(unselected, line);
}
#[test]
fn code_block_copy_skips_decorations_and_joins_wrapped_lines() {
    let lines = render_markdown_lines("```rust\nlet value = 1234567890abcdef;\n```", 18, GREEN);
    assert!(lines.first().unwrap().copy_skip);
    assert!(lines.last().unwrap().copy_skip);
    let body: Vec<_> = lines.iter().filter(|line| !line.copy_skip).collect();
    assert!(body.len() >= 2, "long code line should wrap: {lines:?}");
    assert_eq!(body[0].copy_prefix_width, 4);
    assert!(body[1].copy_join_previous);
    assert!(!lines[0].plain_text().contains("let value"));
}
#[test]
fn editor_supports_undo_redo_word_movement_line_edges_and_shift_selection() {
    let mut ed = Editor::new();
    ed.insert_str("hello world");
    assert_eq!(ed.text(), "hello world");
    ed.newline();
    ed.insert_str("你好 再见");
    assert_eq!(ed.text(), "hello world\n你好 再见");

    // Undo/redo the insertion (paste = one step), then newline, then initial text.
    assert!(ed.undo());
    assert_eq!(ed.text(), "hello world\n");
    assert!(ed.redo());
    assert_eq!(ed.text(), "hello world\n你好 再见");
    assert!(ed.undo());
    assert!(ed.undo());
    assert_eq!(ed.text(), "hello world");
    assert!(ed.undo());
    assert!(ed.is_empty());
    assert!(!ed.undo());
    assert!(ed.redo());
    assert_eq!(ed.text(), "hello world");

    // Word movement across spaces and CJK text.
    ed.set_text("alpha beta  gamma");
    ed.end();
    ed.word_left();
    assert_eq!(ed.col, 12);
    ed.word_left();
    assert_eq!(ed.col, 6);
    ed.word_right();
    assert_eq!(ed.col, 12);
    ed.home();
    assert_eq!(ed.col, 0);
    ed.end();
    assert_eq!(ed.col, ed.lines[0].len());

    ed.set_text("你好 世界 abc");
    ed.end();
    ed.word_left();
    assert_eq!(ed.col, ed.text().chars().count() - 3);
    ed.word_left();
    assert_eq!(ed.col, 3);

    // Shift selection, delete/replace, and undo restore.
    ed.set_text("abcdef");
    ed.end();
    ed.shift_left();
    ed.shift_left();
    assert_eq!(ed.selection_text().as_deref(), Some("ef"));
    ed.backspace();
    assert_eq!(ed.text(), "abcd");
    assert!(ed.undo());
    assert_eq!(ed.text(), "abcdef");
    ed.end();
    ed.shift_home();
    ed.shift_end();
    assert!(ed.selection_text().is_none());
    ed.shift_left();
    ed.shift_left();
    ed.shift_left();
    assert_eq!(ed.selection_text().as_deref(), Some("def"));
    ed.insert_char('X');
    assert_eq!(ed.text(), "abcX");
    assert!(ed.selection_range().is_none());
    assert!(ed.undo());
    assert_eq!(ed.text(), "abcdef");
}
#[test]
fn editor_shift_selection_highlights_and_copies_clean_text() {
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
    app.editor.set_text("你好abc");
    app.handle_key(Key::ShiftLeft);
    app.handle_key(Key::ShiftLeft);
    assert_eq!(app.editor.selection_text().as_deref(), Some("bc"));

    let mut out = String::new();
    app.render(&mut out);
    assert!(
        app.prev_frame
            .iter()
            .any(|line| line.contains(SELECT_STYLE)),
        "editor keyboard selection should render the selection highlight"
    );
    let plain = strip_ansi_sequences(&app.prev_frame.join("\n"));
    assert!(plain.contains("你好abc"), "{plain}");

    app.handle_slash_command("/copy selection");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("bc"))
    );
    assert_eq!(app.notifications[0].text, COPIED_NOTICE);

    // Shift+arrow sequences override editor movement and extend selection.
    app.handle_key(Key::Esc);
    assert_eq!(app.editor.text(), "你好abc");
    app.editor.set_text("abc");
    app.editor.shift_left();
    assert_eq!(app.editor.selection_text().as_deref(), Some("c"));
    assert!(matches!(parse_csi_sequence("1;2D"), Some(Key::ShiftLeft)));
    assert!(matches!(parse_csi_sequence("1;5C"), Some(Key::CtrlRight)));
    assert!(matches!(parse_csi_sequence("1;5D"), Some(Key::CtrlLeft)));
}
#[test]
fn keyboard_selection_extends_copies_and_cancels() {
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
    let (cols, _) = terminal_size();
    let cols = cols.max(20);
    let (sidebar_w, _) = app.layout_widths(cols);
    let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
    let (min_col, max_col) = selection_pane_bounds_with(main_x + 2, cols, &app.layout_prefs);
    let make_line = |text: &str| {
        let used = min_col - 1 + display_width(text);
        format!(
            "{}{text}{}",
            " ".repeat(min_col - 1),
            " ".repeat(cols.saturating_sub(used))
        )
    };
    app.transcript_screen_rows = (2, 3);
    app.prev_frame = vec![
        " ".repeat(cols),
        make_line("第一行 abc"),
        make_line("第二行 xyz"),
        " ".repeat(cols),
        " ".repeat(cols),
    ];
    app.last_copy_prefix_ends = vec![0; 5];
    app.last_copy_content_ends = vec![0; 5];
    app.last_copy_join_previous = vec![false; 5];

    app.handle_key(Key::CtrlT);
    assert!(app.keyboard_selecting);
    app.handle_key(Key::Down);
    app.handle_key(Key::End);
    let selection = app.selection.as_ref().expect("selection");
    assert_eq!(selection.anchor.row, 2);
    assert_eq!(selection.focus.row, 3);
    assert_eq!(selection.focus.col, max_col);
    app.handle_key(Key::Enter);
    assert!(!app.keyboard_selecting);
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("第一行 abc\n第二行 xyz"))
    );
    assert_eq!(app.notifications[0].text, COPIED_NOTICE);

    // Esc cancels a keyboard selection without copying.
    app.handle_key(Key::CtrlT);
    app.handle_key(Key::Right);
    app.handle_key(Key::Esc);
    assert!(!app.keyboard_selecting);
    assert!(app.selection.is_none());
    assert!(app.pending_clipboard_escape.is_none());
    let _ = min_col;
}
#[test]
fn selection_copy_strips_ui_prefix_without_destroying_content_indent() {
    let frame = vec![
        "        First line".to_string(),
        "        second line".to_string(),
        "            indented share".to_string(),
    ];
    let selection = TextSelection {
        anchor: ScreenPos { row: 1, col: 1 },
        focus: ScreenPos { row: 3, col: 40 },
        finished: false,
        min_col: 1,
        max_col: 40,
    };
    // Main content starts at screen column 1 in this fixture; UI prefix width 8
    // means columns 1..=8 are decoration and content starts at column 9.
    let prefixes = vec![9, 9, 9];
    let text = extract_selected_text_with_prefixes(&frame, &selection, &prefixes);
    assert_eq!(text, "First line\nsecond line\n    indented share");
    // Starting the selection inside the content does not eat its leading chars.
    let inner = TextSelection {
        anchor: ScreenPos { row: 1, col: 10 },
        focus: ScreenPos { row: 1, col: 19 },
        finished: false,
        min_col: 1,
        max_col: 40,
    };
    assert_eq!(
        extract_selected_text_with_prefixes(&frame, &inner, &prefixes),
        "irst line"
    );
}
#[test]
fn editor_selection_maps_wrapped_rows_and_deletes_whole_selection() {
    let mut editor = Editor::new();
    editor.set_text("abcdef\nxy");
    let visuals = wrap_editor_lines(&editor.lines, 3);
    assert_eq!(visuals.len(), 3);
    let content_start = 31usize;
    let rows: Vec<EditorRowGeometry> = visuals
        .iter()
        .enumerate()
        .map(|(offset, visual)| {
            let visible = editor_visual_text(&editor.lines[visual.line_idx], visual);
            EditorRowGeometry {
                screen_row: 10 + offset,
                line_idx: visual.line_idx,
                start: visual.start,
                end: visual.end,
                content_start_col: content_start,
                content_width: display_width(&visible),
            }
        })
        .collect();
    // Select `b` through `e` across the soft wrap.
    let wrapped_sel = TextSelection {
        anchor: ScreenPos {
            row: 10,
            col: content_start + 1,
        },
        focus: ScreenPos {
            row: 11,
            col: content_start + 2,
        },
        finished: true,
        min_col: 1,
        max_col: 80,
    };
    let (start, end) = editor_selection_char_range(&wrapped_sel, &rows, &editor.lines)
        .expect("wrapped editor selection");
    assert_eq!(start, (0, 1));
    assert_eq!(end, (0, 6));
    editor.delete_range(start.0, start.1, end.0, end.1);
    assert_eq!(editor.text(), "a\nxy");

    // Select from `b` on line 0 through `y` on line 1; deleting removes the
    // logical newline as well, and places the cursor after `a`.
    let mut editor = Editor::new();
    editor.set_text("abcdef\nxy");
    let visuals = wrap_editor_lines(&editor.lines, 3);
    let rows: Vec<EditorRowGeometry> = visuals
        .iter()
        .enumerate()
        .map(|(offset, visual)| {
            let visible = editor_visual_text(&editor.lines[visual.line_idx], visual);
            EditorRowGeometry {
                screen_row: 10 + offset,
                line_idx: visual.line_idx,
                start: visual.start,
                end: visual.end,
                content_start_col: content_start,
                content_width: display_width(&visible),
            }
        })
        .collect();
    let multiline_sel = TextSelection {
        anchor: ScreenPos {
            row: 10,
            col: content_start + 1,
        },
        focus: ScreenPos {
            row: 12,
            col: content_start + 1,
        },
        finished: true,
        min_col: 1,
        max_col: 80,
    };
    let (start, end) = editor_selection_char_range(&multiline_sel, &rows, &editor.lines)
        .expect("multiline editor selection");
    assert_eq!(start, (0, 1));
    assert_eq!(end, (1, 2));
    editor.delete_range(start.0, start.1, end.0, end.1);
    assert_eq!(editor.text(), "a");
    assert_eq!((editor.row, editor.col), (0, 1));
}
#[test]
fn editor_selection_includes_double_width_characters_whole() {
    let lines = vec![vec!['你', '好', 'x']];
    let rows = vec![EditorRowGeometry {
        screen_row: 1,
        line_idx: 0,
        start: 0,
        end: 3,
        content_start_col: 10,
        content_width: 5,
    }];
    let selection = TextSelection {
        anchor: ScreenPos { row: 1, col: 11 },
        focus: ScreenPos { row: 1, col: 11 },
        finished: true,
        min_col: 1,
        max_col: 40,
    };
    assert_eq!(
        editor_selection_char_range(&selection, &rows, &lines),
        Some(((0, 0), (0, 1)))
    );
    let selection = TextSelection {
        anchor: ScreenPos { row: 1, col: 12 },
        focus: ScreenPos { row: 1, col: 13 },
        finished: true,
        min_col: 1,
        max_col: 40,
    };
    assert_eq!(
        editor_selection_char_range(&selection, &rows, &lines),
        Some(((0, 1), (0, 2)))
    );
}

#[test]
fn overlay_columns_preserve_width_across_wide_char_boundaries() {
    let cases = [
        ("ab中cd", 2usize, 3usize, "XY", "aXY cd"),
        ("a中bc", 3, 4, "XY", "a XYc"),
        ("a中bc", 2, 3, "XY", "aXYbc"),
        ("a中b", 3, 3, "X", "a Xb"),
        ("a中b", 2, 2, "X", "aX b"),
    ];
    for (line, start, end, replacement, expected) in cases {
        let overlay = overlay_ansi_columns(line, start, end, replacement);
        let plain = strip_ansi_sequences(&overlay);
        let width: usize = plain
            .chars()
            .map(dipi_client::presentation::session_text::char_display_width)
            .sum();
        let line_width: usize = line
            .chars()
            .map(dipi_client::presentation::session_text::char_display_width)
            .sum();
        assert_eq!(
            width, line_width,
            "width mismatch for {line:?} [{start},{end}] -> {plain:?}"
        );
        assert_eq!(plain, expected, "{line:?} [{start},{end}]");
    }
    let styled = "\x1b[32ma中b\x1b[0m";
    let overlay = overlay_ansi_columns(styled, 2, 2, "X");
    assert_eq!(strip_ansi_sequences(&overlay), "aX b");
    assert!(overlay.contains("\x1b[32m"), "{overlay}");
}

#[test]
fn copying_empty_editor_row_excludes_prompt_prefix() {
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
    app.editor.set_text("");
    let mut out = String::new();
    app.render(&mut out);
    let geometry = app
        .editor_row_geometries
        .first()
        .expect("empty editor row geometry");
    let row = geometry.screen_row;
    let row_idx = row - 1;
    assert!(
        app.last_copy_prefix_ends[row_idx] > 0,
        "empty editor row must exclude its `> ` prefix"
    );
    let content_start = app.last_copy_prefix_ends[row_idx];
    let selection = TextSelection {
        anchor: ScreenPos { row, col: 1 },
        focus: ScreenPos {
            row,
            col: content_start,
        },
        finished: true,
        min_col: 1,
        max_col: content_start,
    };
    let text = extract_selected_text_with_metadata(
        &app.prev_frame,
        &selection,
        &app.last_copy_prefix_ends,
        &app.last_copy_content_ends,
        &app.last_copy_join_previous,
        &app.last_copy_skip,
        &app.last_copy_skip_ranges,
    );
    assert_eq!(text, "");
}
