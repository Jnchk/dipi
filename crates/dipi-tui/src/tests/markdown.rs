use super::prelude::*;

#[test]
fn inline_markdown_renders_bold_code_links_lists_and_code_blocks() {
    let lines = render_markdown_lines(
        "# Title\n- **bold** and `code`\n[OpenAI](https://openai.com)\n1. numbered",
        80,
        GREEN,
    );
    let all: String = lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("Title"));
    assert!(!all.contains('#'));
    assert!(all.contains("• bold and code"));
    assert!(!all.contains("**"));
    assert!(!all.contains('`'));
    assert!(all.contains("OpenAI (https://openai.com)"));
    assert!(all.contains("1. numbered"));
    let bold_line = lines
        .iter()
        .find(|l| l.plain_text().contains("bold"))
        .unwrap();
    assert!(
        bold_line
            .segments
            .iter()
            .any(|(t, s)| t.contains("bold") && s.contains(BOLD))
    );
    assert!(
        bold_line
            .segments
            .iter()
            .any(|(t, s)| t.contains("code") && s.contains(CYAN))
    );

    let code = render_markdown_lines("```rust\nlet x = **1**;\n```", 80, GREEN);
    let text: String = code
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("let x = **1**;"));
    assert!(text.contains("╰─ rust ─"), "{text}");
    assert!(text.contains("╰─ end code ─"), "{text}");
    let tilde = render_markdown_lines("~~~python\nprint('ok')\n~~~", 80, GREEN);
    let tilde_text: String = tilde
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(tilde_text.contains("╰─ python ─"), "{tilde_text}");
    assert!(tilde_text.contains("print('ok')"), "{tilde_text}");
    let unlabeled = render_markdown_lines("```\nplain\n```", 80, GREEN);
    let unlabeled_text: String = unlabeled
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(unlabeled_text.contains("╰─ code ─"), "{unlabeled_text}");
}
#[test]
fn markdown_links_render_osc8_with_copy_and_safety() {
    let lines = render_markdown_lines("[OpenAI](https://openai.com)", 80, GREEN);
    let line = lines
        .iter()
        .find(|line| line.plain_text().contains("OpenAI"))
        .expect("link line");
    assert_eq!(line.plain_text(), "  OpenAI (https://openai.com)");
    assert!(!line.links.is_empty());
    assert_eq!(line.links[0].uri, "https://openai.com");
    let ansi = line.to_ansi_with_frame(80, 0, true);
    assert!(
        ansi.contains("\x1b]8;;https://openai.com\x1b\\"),
        "missing OSC 8 open: {ansi:?}"
    );
    assert!(ansi.contains("\x1b]8;;\x1b\\"), "missing OSC 8 close");
    assert_eq!(strip_ansi_sequences(&ansi), line.plain_text());
    // Selection highlight preserves OSC 8 and copy text has only visible text.
    let highlighted = highlight_ansi_range(&ansi, 3, 8);
    assert!(highlighted.contains("\x1b]8;;https://openai.com\x1b\\"));
    assert_eq!(
        strip_ansi_sequences(&highlighted),
        strip_ansi_sequences(&ansi)
    );

    // Links wrap across lines without losing width or hyperlink metadata.
    let long = "[docs](https://example.com/a-very-long-link-path-that-wraps)";
    let wrapped = render_markdown_lines(long, 24, GREEN);
    assert!(wrapped.len() >= 2, "{wrapped:?}");
    let joined: String = wrapped.iter().map(|l| l.plain_text()).collect();
    assert!(joined.contains("https://example.com/a-very-long-link-path-that-wraps"));
    for line in &wrapped {
        assert!(display_width(&line.plain_text()) <= 24);
        for link in &line.links {
            assert_eq!(
                link.uri,
                "https://example.com/a-very-long-link-path-that-wraps"
            );
        }
    }
    assert!(wrapped.iter().any(|line| !line.links.is_empty()));

    // Unsafe schemes and control-sequence injection never emit OSC 8.
    for url in [
        "javascript:alert(1)",
        "data:text/html,<b>x</b>",
        "file:///etc/passwd",
    ] {
        let lines = render_markdown_lines(&format!("[bad]({url})"), 80, GREEN);
        let line = lines
            .iter()
            .find(|line| line.plain_text().contains("bad"))
            .unwrap();
        assert!(line.links.is_empty(), "unsafe URL produced link: {url}");
        let ansi = line.to_ansi_with_frame(80, 0, true);
        assert!(!ansi.contains("\x1b]8;"), "unsafe OSC 8 emitted: {ansi:?}");
    }
    let injected = "[click](https://ok.example/\x1b]8;;evil\x07)";
    let lines = render_markdown_lines(injected, 80, GREEN);
    let line = lines
        .iter()
        .find(|line| line.plain_text().contains("click"))
        .unwrap();
    assert!(line.links.is_empty());
    let ansi = line.to_ansi_with_frame(80, 0, true);
    assert!(!ansi.contains("\x1b]8;;evil"));
    assert!(!ansi.contains('\x07'));
    // Raw OSC/CSI control sequences in inline text are stripped, never executed.
    let raw = render_markdown_lines("plain \x1b]8;;https://evil\x07text", 80, GREEN);
    let raw_ansi: String = raw
        .iter()
        .map(|line| line.to_ansi_with_frame(80, 0, true))
        .collect();
    assert!(!raw_ansi.contains("\x1b]8;;"));
    assert!(strip_ansi_sequences(&raw_ansi).contains("plain"));
    assert!(strip_ansi_sequences(&raw_ansi).contains("text"));
}
#[test]
fn markdown_tables_render_with_aligned_boxes_and_fit_width() {
    let md = "| # | 项目 | 任务 |\n|---|:---|---:|\n| 1 | SD-WAN | 测试 **粗体** |\n| 2 | NISG9000 | `code` |";
    let lines = render_markdown_lines(md, 80, GREEN);
    let texts: Vec<String> = lines.iter().map(|l| l.plain_text()).collect();
    let all = texts.join("\n");
    assert!(all.contains("┌"));
    assert!(all.contains("├"));
    assert!(all.contains("└"));
    assert!(all.contains("SD-WAN"));
    assert!(all.contains("粗体"));
    assert!(all.contains("code"));
    assert!(!all.contains("|---|"));
    assert!(!all.contains("**"));
    assert!(display_width(texts.first().unwrap()) <= 80);
    // All table rows have the same display width (CJK cells included).
    let table_widths: Vec<usize> = texts
        .iter()
        .filter(|t| t.contains('│') || t.contains('┌') || t.contains('└') || t.contains('├'))
        .map(|t| display_width(t))
        .collect();
    assert!(table_widths.len() >= 5);
    assert!(table_widths.iter().all(|w| *w == table_widths[0]));
    // Header row is bold.
    assert!(lines.iter().any(|l| {
        l.segments
            .iter()
            .any(|(t, s)| t.contains("项目") && s.contains(BOLD))
    }));
    // Right-aligned column pads numbers to the right.
    let body_row = lines
        .iter()
        .find(|l| l.plain_text().contains("SD-WAN"))
        .unwrap()
        .plain_text();
    assert!(body_row.contains("1 │"));
}
#[test]
fn markdown_table_cells_wrap_instead_of_truncating() {
    let long_word = "longcellcontentthatwrapswithouttruncationvalue";
    let md = format!(
        "| Name | Notes |\n|---|---|\n| alpha | {long_word} |\n| 中文 | 中文表格单元格内容需要自动换行显示 |"
    );
    let lines = render_markdown_lines(&md, 46, GREEN);
    let texts: Vec<String> = lines.iter().map(|line| line.plain_text()).collect();
    let all = texts.join("\n");
    assert!(!all.contains('…'), "table must not truncate cells: {all}");
    assert!(all.contains("longcell"), "{all}");
    assert!(all.contains("runcationvalue"), "{all}");
    assert!(all.contains("中文表格"), "{all}");
    assert!(all.contains("自动换行显"), "{all}");
    assert!(all.contains("示"), "{all}");
    let table_rows: Vec<&String> = texts.iter().filter(|line| line.contains('│')).collect();
    assert!(
        table_rows.len() >= 5,
        "long cells should add wrapped row lines: {all}"
    );
    let width0 = display_width(table_rows[0]);
    assert!(width0 <= 46, "table overflow: width {width0}: {all}");
    assert!(
        table_rows.iter().all(|line| display_width(line) == width0),
        "wrapped table rows must stay aligned: {all}"
    );

    let narrow = "| A | B | C |\n|---|---|---|\n| one | two | three |";
    let narrow_lines = render_markdown_lines(narrow, 15, GREEN);
    let narrow_text: String = narrow_lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        narrow_text.contains("A | B | C") && narrow_text.contains("one | two |"),
        "narrow fallback should keep plain rows: {narrow_text}"
    );
    assert!(narrow_text.contains("hree"), "{narrow_text}");
    assert!(!narrow_text.contains('│'), "{narrow_text}");
    assert!(
        narrow_lines
            .iter()
            .all(|line| display_width(&line.plain_text()) <= 15)
    );
}
#[test]
fn markdown_wrap_and_tool_result_text() {
    let text = "# Heading\n\n- item\n```\ncode line\n```";
    let rendered = render_markdown_lines(text, 30, "");
    assert!(rendered.iter().any(|line| {
        line.plain_text().contains("Heading")
            && line.segments.iter().any(|(_, style)| style.contains(BOLD))
    }));
    assert!(
        rendered
            .iter()
            .any(|line| line.plain_text().contains("│ code line"))
    );
    let wrapped = wrap_text("你好世界abcdef", 8);
    assert_eq!(wrapped, vec!["你好世界", "abcdef"]);
    assert_eq!(display_width("中文输入"), 8);
    assert_eq!(clip_display("中文输入abc", 7), "中文输");
    assert_eq!(truncate_chars("中文abc", 5), "中 …");
    assert_eq!(truncate_chars("abcdef", 5), "abc …");
    assert_eq!(
        result_content_text(&serde_json::json!({"content":[{"type":"text","text":"hi"}]})),
        "hi"
    );
    assert!(
        result_content_text(&serde_json::json!({"structuredContent":{"a":1}})).contains("\"a\"")
    );
}
#[test]
fn raw_selection_copy_returns_original_markdown_and_normal_copy_strips_code_decor() {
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
    app.entries.push(Entry::Assistant {
        blocks: vec![ContentBlock::text(
            "**bold** paragraph\n\n```rust\nlet x = 1;\n```",
        )],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 12,
    });
    let mut out = String::new();
    app.render(&mut out);
    let (start_row, end_row) = app.transcript_screen_rows;
    let cols = 80usize;
    app.selection = Some(TextSelection {
        anchor: ScreenPos {
            row: start_row,
            col: 1,
        },
        focus: ScreenPos {
            row: end_row,
            col: cols,
        },
        finished: false,
        min_col: 1,
        max_col: cols,
    });
    let normal = app.selection_as_text().expect("normal selection");
    assert!(normal.contains("bold paragraph"), "{normal}");
    assert!(normal.contains("let x = 1;"), "{normal}");
    assert!(!normal.contains("╰─"), "{normal}");
    assert!(!normal.contains("│ let x"), "{normal}");
    let raw = app.selection_as_raw_text().expect("raw selection");
    assert!(raw.contains("**bold** paragraph"), "{raw}");
    assert!(raw.contains("```rust"), "{raw}");
    assert!(raw.contains("let x = 1;"), "{raw}");
    assert!(!raw.contains("╰─"), "{raw}");
}

#[test]
fn fenced_code_closes_only_on_matching_long_enough_fence() {
    let md = "````markdown\n```rust\nfn x() {}\n```\n````\nafter";
    let lines = render_markdown_lines(md, 50, "");
    let texts: Vec<String> = lines.iter().map(|line| line.plain_text()).collect();
    let joined = texts.join("\n");
    assert!(joined.contains("fn x() {}"), "{joined}");
    assert!(joined.contains("```rust"), "{joined}");
    assert!(joined.contains("after"), "{joined}");
    assert_eq!(
        texts.iter().filter(|t| t.contains("╰─ markdown ─")).count(),
        1,
        "{joined}"
    );
    assert_eq!(
        texts.iter().filter(|t| t.contains("╰─ end code ─")).count(),
        1,
        "{joined}"
    );
}

#[test]
fn eleventh_link_spans_shift_with_prefix_and_search_keeps_metadata() {
    let mut lines = render_markdown_lines("[OpenAI](https://openai.com)", 80, GREEN);
    let line = lines.iter_mut().find(|l| !l.links.is_empty()).unwrap();
    let before_start = line.links[0].start_col;
    let before_end = line.links[0].end_col;
    line.prepend("● ", "");
    assert_eq!(line.links[0].start_col, before_start + 2);
    assert_eq!(line.links[0].end_col, before_end + 2);

    let line = RenderedLine {
        segments: vec![("hello".into(), "".into())],
        links: Vec::new(),
        copy_prefix_width: 2,
        copy_join_previous: true,
        copy_skip: true,
        source: Some(crate::markdown::LineSource {
            entry: 3,
            block: 1,
            line_start: 10,
            line_end: 15,
        }),
        activity_indicator: false,
        dynamic_spinner: false,
    };
    let highlighted = line.with_search_highlights(&[(0, 2, false)]);
    assert!(highlighted.copy_skip);
    assert!(highlighted.copy_join_previous);
    assert_eq!(highlighted.copy_prefix_width, 2);
    assert_eq!(highlighted.source, line.source);
}
