use super::common::*;
use super::prelude::*;

#[test]
fn thinking_blocks_use_readable_style_without_extra_gaps() {
    let entry = Entry::Assistant {
        blocks: vec![ContentBlock::thinking("first line\nsecond line")],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 42,
    };
    let mut lines = Vec::new();
    render_entry(&entry, 80, true, &mut lines);
    let first = lines
        .iter()
        .position(|line| line.plain_text().contains("first line"))
        .unwrap();
    let second = lines
        .iter()
        .position(|line| line.plain_text().contains("second line"))
        .unwrap();
    assert_eq!(
        second,
        first + 1,
        "thinking lines should not have blank gaps"
    );
    assert_eq!(lines[first].segments[0].1, MAGENTA);
    assert!(!lines[first].segments[0].1.contains(DIM));
    assert!(MAGENTA.contains("38;5;183"));
}
#[test]
fn transcript_control_sequences_are_sanitized_for_display_and_preserved_on_copy() {
    let malicious = "hello \x1b[2J\x1b]0;title\x07\x1b]52;c;abc\x07\x1b[1;1H\x1b[31mred world";
    let lines = render_markdown_lines(malicious, 120, GREEN);
    let ansi: String = lines
        .iter()
        .map(|line| line.to_ansi_with_frame(120, 0, true))
        .collect();
    assert!(!ansi.contains("\x1b[2J"), "{ansi:?}");
    assert!(!ansi.contains("\x1b]0;"), "{ansi:?}");
    assert!(!ansi.contains("\x1b]52;"), "{ansi:?}");
    assert!(!ansi.contains("\x1b[1;1H"), "{ansi:?}");
    assert!(ansi.contains("hello"), "{ansi:?}");
    assert!(ansi.contains("red world"), "{ansi:?}");
    let visible = strip_ansi_sequences(&ansi);
    assert!(visible.contains('␛'), "{visible:?}");
    assert!(visible.contains('␇'), "{visible:?}");
    // Selection/copy decodes control pictures back to the original content.
    let visible_line = visible.trim_end().to_string();
    let width = display_width(&visible_line);
    let selection = TextSelection {
        anchor: ScreenPos { row: 1, col: 1 },
        focus: ScreenPos { row: 1, col: width },
        finished: true,
        min_col: 1,
        max_col: width,
    };
    let frame = vec![ansi.clone()];
    let copied = extract_selected_text_with_metadata(&frame, &selection, &[], &[], &[], &[], &[]);
    assert!(copied.contains("hello "), "{copied:?}");
    assert!(copied.contains("\x1b[2J"), "{copied:?}");
    assert!(copied.contains("\x1b]0;title\x07"), "{copied:?}");
    assert!(copied.contains("\x1b]52;c;abc\x07"), "{copied:?}");
    // Tool output and Info rendering sanitize at the wrapping/display boundary too.
    let entry = Entry::Tool {
        id: "t1".into(),
        name: "read".into(),
        args: json!({"path": "a.txt"}),
        status: "done".into(),
        output: "out\x1b[2J\x1b]0;x\x07".into(),
        duration_ms: Some(1),
    };
    let mut rendered = Vec::new();
    render_entry(&entry, 80, true, &mut rendered);
    let rendered_ansi: String = rendered
        .iter()
        .map(|line| line.to_ansi_with_frame(80, 0, true))
        .collect();
    assert!(!rendered_ansi.contains("\x1b[2J"), "{rendered_ansi:?}");
    assert!(!rendered_ansi.contains("\x1b]0;x"), "{rendered_ansi:?}");
    // Editor input cannot keep/echo control characters.
    let mut editor = Editor::new();
    editor.insert_str("ab\x1b[2Jcd");
    assert_eq!(editor.text(), "ab[2Jcd");
}
#[test]
fn collapsed_process_shows_summary_in_fixed_order() {
    let entries = vec![
        Entry::User {
            text: "do work".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("secret thought"),
                ContentBlock::tool_call(
                    "c1",
                    "write",
                    serde_json::json!({"path": "./a.txt", "content": "x"}),
                ),
                ContentBlock::tool_call(
                    "c2",
                    "edit",
                    serde_json::json!({"path": "a.txt", "edits": []}),
                ),
                ContentBlock::tool_call("c3", "bash", serde_json::json!({"command": "echo hi"})),
                ContentBlock::tool_call("c4", "mcp__srv__echo", serde_json::json!({})),
                ContentBlock::tool_call("c5", "read", serde_json::json!({"path": "a.txt"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 100,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "write".into(),
            args: serde_json::json!({"path": "a.txt"}),
            status: "done".into(),
            output: "tool output secret".into(),
            duration_ms: Some(1),
        },
        Entry::ToolResult {
            tool_call_id: String::new(),
            name: "write".into(),
            content: "tool result secret".into(),
            is_error: false,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("Final **answer**")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 50,
        },
    ];
    let collapsed_built = build_transcript(&entries, 200, false, &HashMap::new(), false);
    let collapsed = collapsed_built.lines;
    let all: String = collapsed
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("Final answer"));
    assert!(!all.contains("secret thought"));
    assert!(!all.contains("tool output secret"));
    assert!(!all.contains("tool result secret"));
    let summary = collapsed
        .iter()
        .map(|l| l.plain_text())
        .find(|t| t.contains("1 file modified"))
        .expect("summary line");
    assert!(summary.contains("▸"));
    let parts = [
        "✎ 1 file modified",
        "⌘ 1 command",
        "◎ 1 MCP request",
        "⚙ 1 other tool",
        "◌ 1 thinking block",
        "∑ 150 tokens",
    ];
    let mut last = 0usize;
    for part in parts {
        let pos = summary
            .find(part)
            .unwrap_or_else(|| panic!("missing {part} in {summary}"));
        assert!(pos >= last, "summary order wrong for {part}: {summary}");
        last = pos;
    }
    assert!(summary.ends_with("∑ 150 tokens"));

    let expanded_built = build_transcript(&entries, 200, true, &HashMap::new(), false);
    let expanded = expanded_built.lines;
    let all_expanded: String = expanded
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    // Thinking blocks and file-edit tool calls are folded by default even after
    // expanding the phase.
    assert!(!all_expanded.contains("secret thought"), "{all_expanded}");
    assert!(all_expanded.contains("  ▸ ◌ Thinking"), "{all_expanded}");
    assert!(
        all_expanded.contains("    ▸ ✓ Write file a.txt [done (1ms)]"),
        "{all_expanded}"
    );
    assert!(
        all_expanded.contains("    ▸ ✓ Write file [done]"),
        "{all_expanded}"
    );
    assert!(
        !all_expanded.contains("tool output secret"),
        "{all_expanded}"
    );
    assert!(
        !all_expanded.contains("tool result secret"),
        "{all_expanded}"
    );
    assert!(all_expanded.contains("▾"));
    assert!(all_expanded.contains("∑ 150 tokens"));
    let mut tool_overrides: HashMap<usize, bool> = expanded_built
        .tool_fold_lines
        .values()
        .map(|key| (*key, true))
        .collect();
    let with_tools = build_transcript_with_tool_overrides(
        &entries,
        200,
        true,
        &HashMap::new(),
        &tool_overrides,
        &HashMap::new(),
        false,
    );
    let all_with_tools: String = with_tools
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_with_tools.contains("tool output secret"),
        "{all_with_tools}"
    );
    assert!(
        all_with_tools.contains("tool result secret"),
        "{all_with_tools}"
    );
    tool_overrides.clear();
    // Expanding the individual thinking fold reveals the content.
    let mut thinking_overrides = HashMap::new();
    let thinking_key = expanded_built
        .thinking_fold_lines
        .values()
        .next()
        .copied()
        .expect("thinking fold key");
    thinking_overrides.insert(thinking_key, true);
    let with_thought = build_transcript_with_tool_overrides(
        &entries,
        200,
        true,
        &HashMap::new(),
        &HashMap::new(),
        &thinking_overrides,
        false,
    );
    let all_with_thought: String = with_thought
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_with_thought.contains("  ▾ ◌ Thinking"),
        "{all_with_thought}"
    );
    assert!(
        all_with_thought.contains("secret thought"),
        "{all_with_thought}"
    );
    assert!(
        all_with_thought.contains(&format!("{NESTED_THINKING_PREFIX}secret thought")),
        "{all_with_thought}"
    );
}
#[test]
fn file_edit_tool_blocks_fold_write_and_edit_live_states() {
    let generating = vec![
        Entry::User {
            text: "edit files".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::tool_call(
                    "w1",
                    "write",
                    json!({"path": "src/main.rs", "content": "let x = 1;"}),
                ),
                ContentBlock::tool_call("e1", "edit", json!({"path": "src/lib.rs", "edits": []})),
            ],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built = build_transcript(&generating, 140, true, &HashMap::new(), false);
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("    ▸ ✎ Write file src/main.rs [writing]"),
        "{text}"
    );
    assert!(
        text.contains("    ▸ ✎ Edit file src/lib.rs [editing]"),
        "{text}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("      ⚙ write(")),
        "file edit folds must start collapsed: {text}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("      ⚙ edit(")),
        "file edit folds must start collapsed: {text}"
    );
    let keys: Vec<usize> = built.tool_fold_lines.values().copied().collect();
    assert_eq!(keys.len(), 2);
    let overrides: HashMap<usize, bool> = keys.into_iter().map(|key| (key, true)).collect();
    let expanded = build_transcript_with_tool_overrides(
        &generating,
        140,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let expanded_text: String = expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        expanded_text.contains("    ▾ ✎ Write file src/main.rs [writing]"),
        "{expanded_text}"
    );
    assert!(
        expanded_text.contains("    ▾ ✎ Edit file src/lib.rs [editing]"),
        "{expanded_text}"
    );
    assert!(
        expanded_text
            .lines()
            .any(|line| line.starts_with("      ⚙ write(") && line.contains("src/main.rs")),
        "{expanded_text}"
    );
    assert!(
        expanded_text
            .lines()
            .any(|line| line.starts_with("      ⚙ edit(") && line.contains("src/lib.rs")),
        "{expanded_text}"
    );

    let running_entries = vec![
        Entry::User {
            text: "edit".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "e1",
                "edit",
                json!({"path": "src/lib.rs", "edits": []}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::Tool {
            id: "e1".into(),
            name: "edit".into(),
            args: json!({"path": "src/lib.rs", "edits": []}),
            status: "running".into(),
            output: String::new(),
            duration_ms: None,
        },
    ];
    let running = build_transcript(&running_entries, 140, true, &HashMap::new(), false);
    let running_text: String = running
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        running_text.contains("    ▸ ✎ Edit file src/lib.rs [editing]"),
        "{running_text}"
    );
    assert!(
        !running_text
            .lines()
            .any(|line| line.starts_with("      ⚙ edit(")),
        "{running_text}"
    );
    let running_key = *running
        .tool_fold_lines
        .values()
        .next()
        .expect("running edit fold key");
    let gen_edit_key = built
        .tool_fold_lines
        .iter()
        .find_map(|(line_idx, key)| {
            let line = &built.lines[*line_idx];
            if line.plain_text().contains("Edit file src/lib.rs") {
                Some(*key)
            } else {
                None
            }
        })
        .expect("generating edit fold key");
    assert_eq!(gen_edit_key, running_key);
    let mut running_overrides = HashMap::new();
    running_overrides.insert(running_key, true);
    let expanded_running = build_transcript_with_tool_overrides(
        &running_entries,
        140,
        true,
        &HashMap::new(),
        &running_overrides,
        &HashMap::new(),
        false,
    );
    let expanded_running_text: String = expanded_running
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        expanded_running_text.contains("    ▾ ✎ Edit file src/lib.rs [editing]"),
        "{expanded_running_text}"
    );
    assert!(
        expanded_running_text
            .lines()
            .any(|line| line.starts_with("      ⚙ edit(") && line.contains("[running]")),
        "{expanded_running_text}"
    );
}
#[test]
fn file_edit_tool_blocks_show_done_error_cancelled_and_history_states() {
    let with_tool =
        |name: &str, id: &str, path: &str, status: &str, output: &str, duration: Option<u64>| {
            vec![
                Entry::User {
                    text: "run".into(),
                    image_count: 0,
                },
                Entry::Assistant {
                    blocks: vec![ContentBlock::tool_call(
                        id,
                        name,
                        json!({"path": path, "content": "x"}),
                    )],
                    stop_reason: StopReason::ToolUse,
                    error_message: None,
                    streaming: false,
                    tokens: 5,
                },
                Entry::Tool {
                    id: id.into(),
                    name: name.into(),
                    args: json!({"path": path, "content": "x"}),
                    status: status.into(),
                    output: output.into(),
                    duration_ms: duration,
                },
            ]
        };
    let done_entries = with_tool("write", "w1", "out.txt", "done", "wrote out.txt", Some(12));
    let done = build_transcript(&done_entries, 140, true, &HashMap::new(), false);
    let done_text = done
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        done_text.contains("    ▸ ✓ Write file out.txt [done (12ms)]"),
        "{done_text}"
    );
    assert!(!done_text.contains("wrote out.txt"), "{done_text}");
    let done_key = *done.tool_fold_lines.values().next().unwrap();
    let mut overrides = HashMap::new();
    overrides.insert(done_key, true);
    let done_expanded = build_transcript_with_tool_overrides(
        &done_entries,
        140,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let done_expanded_text = done_expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        done_expanded_text.contains("    ▾ ✓ Write file out.txt [done (12ms)]"),
        "{done_expanded_text}"
    );
    assert!(
        done_expanded_text.contains("wrote out.txt"),
        "{done_expanded_text}"
    );

    let error_entries = with_tool("edit", "e2", "src/a.rs", "error", "edit failed", Some(2));
    let error = build_transcript(&error_entries, 140, true, &HashMap::new(), false);
    let error_text = error
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        error_text.contains("    ▸ ✗ Edit file src/a.rs [error]"),
        "{error_text}"
    );

    let cancelled_entries = with_tool(
        "edit",
        "e3",
        "src/b.rs",
        "error",
        "Operation aborted",
        Some(2),
    );
    let cancelled = build_transcript(&cancelled_entries, 140, true, &HashMap::new(), false);
    let cancelled_text = cancelled
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        cancelled_text.contains("    ▸ ⊘ Edit file src/b.rs [cancelled]"),
        "{cancelled_text}"
    );

    let history_entries = vec![
        Entry::User {
            text: "edit".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "h1",
                "edit",
                json!({"path": "docs/a.md", "edits": []}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::ToolResult {
            tool_call_id: "h1".into(),
            name: "edit".into(),
            content: "edited docs/a.md".into(),
            is_error: false,
        },
    ];
    let history = build_transcript(&history_entries, 140, true, &HashMap::new(), false);
    let history_text = history
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        history_text.contains("    ▸ ✓ Edit file docs/a.md [done]"),
        "{history_text}"
    );
    assert!(!history_text.contains("edited docs/a.md"), "{history_text}");
    let history_key = *history.tool_fold_lines.values().next().unwrap();
    let mut history_overrides = HashMap::new();
    history_overrides.insert(history_key, true);
    let history_expanded = build_transcript_with_tool_overrides(
        &history_entries,
        140,
        true,
        &HashMap::new(),
        &history_overrides,
        &HashMap::new(),
        false,
    );
    let history_expanded_text = history_expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        history_expanded_text.contains("    ▾ ✓ Edit file docs/a.md [done]"),
        "{history_expanded_text}"
    );
    assert!(
        history_expanded_text
            .lines()
            .any(|line| line.starts_with("      ⚙ edit(")),
        "{history_expanded_text}"
    );
    assert!(
        history_expanded_text.contains("edited docs/a.md"),
        "{history_expanded_text}"
    );
}
#[test]
fn read_tool_blocks_fold_live_and_history_states() {
    let generating = vec![
        Entry::User {
            text: "read".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "r1",
                "read",
                json!({"path": "src/main.rs"}),
            )],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built = build_transcript(&generating, 140, true, &HashMap::new(), false);
    let text = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("    ▸ ✎ Read file src/main.rs [reading]"),
        "{text}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("      ⚙ read(")),
        "read fold must start collapsed: {text}"
    );

    let running_entries = vec![
        Entry::User {
            text: "read".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "r1",
                "read",
                json!({"path": "src/main.rs"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::Tool {
            id: "r1".into(),
            name: "read".into(),
            args: json!({"path": "src/main.rs"}),
            status: "running".into(),
            output: String::new(),
            duration_ms: None,
        },
    ];
    let running = build_transcript(&running_entries, 140, true, &HashMap::new(), false);
    let running_text = running
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        running_text.contains("    ▸ ✎ Read file src/main.rs [reading]"),
        "{running_text}"
    );

    let long_output = (1..=205)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let done_entries = vec![
        Entry::User {
            text: "read".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "r1",
                "read",
                json!({"path": "src/main.rs"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::Tool {
            id: "r1".into(),
            name: "read".into(),
            args: json!({"path": "src/main.rs"}),
            status: "done".into(),
            output: long_output,
            duration_ms: Some(7),
        },
    ];
    let done = build_transcript(&done_entries, 140, true, &HashMap::new(), false);
    let done_text = done
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        done_text.contains("    ▸ ✓ Read file src/main.rs [done (7ms)]"),
        "{done_text}"
    );
    assert!(done_text.contains("⚙ 1 other tool"), "{done_text}");
    assert!(!done_text.contains("file modified"), "{done_text}");
    assert!(!done_text.contains("line 1"), "{done_text}");
    let done_key = *done.tool_fold_lines.values().next().unwrap();
    let mut overrides = HashMap::new();
    overrides.insert(done_key, true);
    let expanded = build_transcript_with_tool_overrides(
        &done_entries,
        140,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let expanded_text = expanded
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        expanded_text.contains("    ▾ ✓ Read file src/main.rs [done (7ms)]"),
        "{expanded_text}"
    );
    assert!(expanded_text.contains("line 200"), "{expanded_text}");
    assert!(!expanded_text.contains("line 201"), "{expanded_text}");
    assert!(expanded_text.contains("more lines"), "{expanded_text}");

    let error_entries = vec![
        Entry::User {
            text: "read".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "r2",
                "read",
                json!({"path": "missing.txt"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::Tool {
            id: "r2".into(),
            name: "read".into(),
            args: json!({"path": "missing.txt"}),
            status: "error".into(),
            output: "file not found".into(),
            duration_ms: Some(2),
        },
    ];
    let error = build_transcript(&error_entries, 140, true, &HashMap::new(), false);
    let error_text = error
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        error_text.contains("    ▸ ✗ Read file missing.txt [error]"),
        "{error_text}"
    );

    let history_entries = vec![
        Entry::User {
            text: "read".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "hr1",
                "read",
                json!({"path": "docs/a.md"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::ToolResult {
            tool_call_id: "hr1".into(),
            name: "read".into(),
            content: "read docs/a.md contents".into(),
            is_error: false,
        },
    ];
    let history = build_transcript(&history_entries, 140, true, &HashMap::new(), false);
    let history_text = history
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        history_text.contains("    ▸ ✓ Read file docs/a.md [done]"),
        "{history_text}"
    );
    assert!(
        !history_text.contains("read docs/a.md contents"),
        "{history_text}"
    );
    let history_key = *history.tool_fold_lines.values().next().unwrap();
    let mut history_overrides = HashMap::new();
    history_overrides.insert(history_key, true);
    let history_expanded = build_transcript_with_tool_overrides(
        &history_entries,
        140,
        true,
        &HashMap::new(),
        &history_overrides,
        &HashMap::new(),
        false,
    );
    let history_expanded_text = history_expanded
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        history_expanded_text
            .lines()
            .any(|line| line.starts_with("      ⚙ read(")),
        "{history_expanded_text}"
    );
    assert!(
        history_expanded_text.contains("read docs/a.md contents"),
        "{history_expanded_text}"
    );
}
#[test]
fn zero_ms_file_tool_duration_renders_less_than_one_ms() {
    let entries = vec![
        Entry::User {
            text: "write".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "w1",
                "write",
                json!({"path": "a.txt", "content": "x"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::Tool {
            id: "w1".into(),
            name: "write".into(),
            args: json!({"path": "a.txt", "content": "x"}),
            status: "done".into(),
            output: "wrote".into(),
            duration_ms: Some(0),
        },
    ];
    let built = build_transcript(&entries, 140, true, &HashMap::new(), false);
    let text = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("    ▸ ✓ Write file a.txt [done (<1ms)]"),
        "{text}"
    );
    assert!(!text.contains("[done (0ms)]"), "{text}");
}
#[test]
fn modified_file_count_ignores_partial_and_failed_calls_and_dedupes_paths() {
    let partial = vec![
        Entry::User {
            text: "改文件".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "w1",
                "write",
                Value::String("{\"path\":\"a.tx".into()),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built = build_transcript_with_tool_overrides(
        &partial,
        100,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        true,
    );
    let text: String = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("0 files modified"), "{text}");
    assert!(!text.contains("1 file modified"), "{text}");
    assert!(!text.contains("unknown"), "{text}");

    let entries = vec![
        Entry::User {
            text: "改多个".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::tool_call("c1", "write", json!({"path": "./a.txt"})),
                ContentBlock::tool_call("c2", "edit", json!({"path": "a.txt"})),
                ContentBlock::tool_call("c3", "edit", json!({"path": "bad.txt"})),
                ContentBlock::tool_call("c4", "edit", json!({"path": "b.txt"})),
                ContentBlock::tool_call("c5", "edit", json!({"path": "c.txt"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "write".into(),
            args: json!({"path": "./a.txt"}),
            status: "done".into(),
            output: "ok".into(),
            duration_ms: Some(1),
        },
        Entry::Tool {
            id: "c2".into(),
            name: "edit".into(),
            args: Value::String("{\"path\":\"a.txt\"}".into()),
            status: "done".into(),
            output: "ok".into(),
            duration_ms: Some(1),
        },
        Entry::Tool {
            id: "c3".into(),
            name: "edit".into(),
            args: json!({"path": "bad.txt"}),
            status: "error".into(),
            output: "failed".into(),
            duration_ms: Some(1),
        },
        Entry::ToolResult {
            tool_call_id: "c4".into(),
            name: "edit".into(),
            content: "ok".into(),
            is_error: false,
        },
        Entry::ToolResult {
            tool_call_id: "c5".into(),
            name: "edit".into(),
            content: "failed".into(),
            is_error: true,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("完成")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
    let text: String = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("✎ 2 files modified"), "{text}");
    assert!(!text.contains("3 files modified"), "{text}");
    assert!(!text.contains("unknown"), "{text}");
}
#[test]
fn phases_are_separate_folds_with_text_below_each_fold() {
    let call1 = ContentBlock::tool_call(
        "mcp1",
        "mcp__srv__echo",
        serde_json::json!({"message": "one"}),
    );
    let call2 = ContentBlock::tool_call("bash1", "bash", serde_json::json!({"command": "echo hi"}));
    let entries = vec![
        Entry::User {
            text: "go".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking("think one"), call1],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "mcp1".into(),
            name: "mcp__srv__echo".into(),
            args: serde_json::json!({"message": "one"}),
            status: "done".into(),
            output: "mcp output one".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("First user text")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking("think two"), call2],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 7,
        },
        Entry::Tool {
            id: "bash1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "echo hi"}),
            status: "done".into(),
            output: "hi".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("Second user text")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 8,
        },
    ];
    let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
    let collapsed: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
    let all = collapsed.join("\n");
    let p1 = collapsed
        .iter()
        .position(|t| t.contains("1 MCP request") && t.contains("15 tokens"))
        .unwrap();
    let first_text = collapsed
        .iter()
        .position(|t| t.contains("First user text"))
        .unwrap();
    let p2 = collapsed
        .iter()
        .position(|t| t.contains("1 command") && t.contains("15 tokens"))
        .unwrap();
    let second_text = collapsed
        .iter()
        .position(|t| t.contains("Second user text"))
        .unwrap();
    assert!(
        p1 < first_text && first_text < p2 && p2 < second_text,
        "{collapsed:?}"
    );
    // No overlapping stats: block 1 has MCP, block 2 has bash.
    assert!(!collapsed[p1].contains("1 command"));
    assert!(!collapsed[p2].contains("1 MCP request"));
    assert!(!all.contains("think one"));
    assert!(!all.contains("mcp output one"));
    assert!(!all.contains("think two"));
    // Both summary rows are mapped to distinct fold blocks and clickable.
    assert_eq!(built.fold_lines.get(&p1), Some(&0));
    assert_eq!(built.fold_lines.get(&p2), Some(&1));
    assert_eq!(built.fold_lines.len(), 2);

    // Expanding only block 0 shows its private details, block 1 stays collapsed.
    let mut overrides = HashMap::new();
    overrides.insert(0usize, true);
    let built_one = build_transcript_expanded_tools(&entries, 120, false, &overrides, false);
    let one_text = built_one
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(one_text.contains("think one"));
    assert!(one_text.contains("mcp output one"));
    assert!(!one_text.contains("think two"));
    assert!(!one_text.contains("echo hi"));
    assert!(one_text.contains("▾"));
    assert!(one_text.contains("▸"));

    // Global expanded with per-block override collapses only block 1.
    let mut overrides = HashMap::new();
    overrides.insert(1usize, false);
    let built_two = build_transcript_expanded_tools(&entries, 120, true, &overrides, false);
    let two_text = built_two
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(two_text.contains("think one"));
    assert!(!two_text.contains("think two"));
    assert!(!two_text.contains("echo hi"));
    assert!(two_text.contains("mcp output one"));
}
#[test]
fn collapsed_streaming_fold_does_not_show_bare_ellipsis_line() {
    let entries = vec![
        Entry::User {
            text: "hi".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking("thinking...")],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built = build_transcript(&entries, 100, false, &HashMap::new(), false);
    let text = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("files modified"), "{text}");
    assert!(text.contains("◌ 1 thinking block"), "{text}");
    assert!(!text.lines().any(|l| l.trim() == "…"));
    assert_eq!(built.activity_status, Some(ActivityKind::Thinking));
    assert!(!text.contains("Thinking") || text.contains("▸ ◌ Thinking"));
    let expanded = build_transcript(&entries, 100, true, &HashMap::new(), false);
    assert_eq!(expanded.activity_status, Some(ActivityKind::Thinking));
    let expanded_text = expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        expanded_text.contains("  ▸ ◌ Thinking …"),
        "{expanded_text}"
    );
    assert!(!expanded_text.contains("thinking..."), "{expanded_text}");
}
#[test]
fn blank_lines_pad_fold_thinking_text_and_generated_marker() {
    let entries = vec![
        Entry::User {
            text: "question".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("purple thought"),
                ContentBlock::text("answer body"),
            ],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 12,
        },
    ];
    let collapsed = build_transcript(&entries, 120, false, &HashMap::new(), false).lines;
    let c: Vec<String> = collapsed.iter().map(|l| l.plain_text()).collect();
    let sum = c
        .iter()
        .position(|t| t.contains("1 thinking block"))
        .unwrap();
    let ans = c.iter().position(|t| t.contains("answer body")).unwrap();
    assert!(
        c[sum + 1].trim().is_empty(),
        "blank after fold block: {c:?}"
    );
    assert!(ans > sum + 1);
    assert!(c[ans + 1].trim().is_empty(), "blank after phase: {c:?}");
    // Activity state is reported separately for the fixed footer, never a
    // scrollable transcript line.
    assert_eq!(
        build_transcript(&entries, 120, false, &HashMap::new(), false).activity_status,
        Some(ActivityKind::GeneratingResponse)
    );
    assert!(!c.iter().any(|line| line.contains("Generating response")));

    let mut overrides = HashMap::new();
    overrides.insert(0usize, true);
    let mut thinking_overrides = HashMap::new();
    thinking_overrides.insert(0usize, true);
    let expanded = build_transcript_with_tool_overrides(
        &entries,
        120,
        false,
        &overrides,
        &HashMap::new(),
        &thinking_overrides,
        false,
    )
    .lines;
    let e: Vec<String> = expanded.iter().map(|l| l.plain_text()).collect();
    let sum = e
        .iter()
        .position(|t| t.contains("1 thinking block"))
        .unwrap();
    let think = e.iter().position(|t| t.contains("purple thought")).unwrap();
    let think_summary = e.iter().position(|t| t.contains("▾ ◌ Thinking")).unwrap();
    let ans = e.iter().position(|t| t.contains("answer body")).unwrap();
    assert!(
        e[think_summary - 1].trim().is_empty(),
        "blank before thinking fold: {e:?}"
    );
    assert!(
        e[think - 1].contains("▾ ◌ Thinking"),
        "thinking body directly under summary: {e:?}"
    );
    assert!(
        e[think + 1].trim().is_empty(),
        "blank after thinking: {e:?}"
    );
    assert!(e[sum + 1].trim().is_empty());
    assert!(ans > think + 1);
}
#[test]
fn waiting_for_model_placeholder_at_submit_and_empty_stream() {
    let user_entry = vec![Entry::User {
        text: "hello".into(),
        image_count: 0,
    }];
    let waiting = build_transcript(&user_entry, 100, false, &HashMap::new(), true);
    let waiting_text: String = waiting
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(waiting.activity_status, Some(ActivityKind::WaitingForModel));
    assert!(!waiting_text.contains("Waiting for model"));
    assert!(waiting_text.contains("> hello"));
    // Not shown when idle (e.g. old historical session ending with a user message).
    let idle = build_transcript(&user_entry, 100, false, &HashMap::new(), false);
    assert_eq!(idle.activity_status, None);

    // Empty streaming assistant message (HTTP response arrived, no token yet).
    let entries = vec![
        Entry::User {
            text: "hello".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built = build_transcript(&entries, 100, false, &HashMap::new(), true);
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(built.activity_status, Some(ActivityKind::WaitingForModel));
    assert!(!text.contains("Waiting for model"));
    assert!(!text.contains("Generating response"));
    // Once content starts streaming the placeholder switches to the specific stage.
    let entries2 = vec![
        Entry::User {
            text: "hello".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking("hmm")],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built2 = build_transcript(&entries2, 100, false, &HashMap::new(), true);
    assert_eq!(built2.activity_status, Some(ActivityKind::Thinking));
}
#[test]
fn expanded_details_follow_timeline_order_across_thinking_and_tools() {
    let entries = vec![
        Entry::User {
            text: "go".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("first thought"),
                ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "echo one"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "echo one"}),
            status: "done".into(),
            output: "one".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("second thought"),
                ContentBlock::tool_call("c2", "mcp__srv__call", serde_json::json!({})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c2".into(),
            name: "mcp__srv__call".into(),
            args: serde_json::json!({}),
            status: "done".into(),
            output: "two".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("final answer")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
    ];
    let built = build_transcript_expanded_tools(&entries, 160, true, &HashMap::new(), false);
    let lines: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
    let find = |needle: &str| {
        lines
            .iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle} in {lines:?}"))
    };
    let p_thinking1 = find("first thought");
    let p_exec1 = find("echo one");
    let p_thinking2 = find("second thought");
    let p_exec2 = find("mcp__srv__call");
    let p_text = find("final answer");
    assert!(p_thinking1 < p_exec1, "{lines:?}");
    assert!(p_exec1 < p_thinking2, "{lines:?}");
    assert!(p_thinking2 < p_exec2, "{lines:?}");
    assert!(p_exec2 < p_text, "{lines:?}");
}
#[test]
fn historical_parallel_tool_calls_pair_with_results_by_tool_call_id() {
    let entries = vec![
        Entry::User {
            text: "go".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::tool_call(
                    "id1",
                    "mcp__gateway__call_tool",
                    serde_json::json!({"tag": "CALL_ONE"}),
                ),
                ContentBlock::tool_call(
                    "id2",
                    "mcp__gateway__call_tool",
                    serde_json::json!({"tag": "CALL_TWO"}),
                ),
                ContentBlock::tool_call(
                    "id3",
                    "mcp__gateway__call_tool",
                    serde_json::json!({"tag": "CALL_THREE"}),
                ),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 20,
        },
        Entry::ToolResult {
            tool_call_id: "id1".into(),
            name: "mcp__gateway__call_tool".into(),
            content: "ONE_RESULT".into(),
            is_error: false,
        },
        Entry::ToolResult {
            tool_call_id: "id2".into(),
            name: "mcp__gateway__call_tool".into(),
            content: "TWO_RESULT".into(),
            is_error: false,
        },
        Entry::ToolResult {
            tool_call_id: "id3".into(),
            name: "mcp__gateway__call_tool".into(),
            content: "THREE_RESULT".into(),
            is_error: false,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("final answer")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
    ];
    let built = build_transcript_expanded_tools(&entries, 140, true, &HashMap::new(), false);
    let lines: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
    let find = |needle: &str| {
        lines
            .iter()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle} in {lines:?}"))
    };
    let order = [
        find("CALL_ONE"),
        find("ONE_RESULT"),
        find("CALL_TWO"),
        find("TWO_RESULT"),
        find("CALL_THREE"),
        find("THREE_RESULT"),
        find("final answer"),
    ];
    for pair in order.windows(2) {
        assert!(pair[0] < pair[1], "out of order: {lines:?}");
    }
    // Each historical call is shown once, immediately paired with its result.
    let call_lines = lines
        .iter()
        .filter(|l| l.contains("mcp__gateway__call_tool(") && l.contains("[called]"))
        .count();
    assert_eq!(call_lines, 3, "{lines:?}");
    assert_eq!(lines.iter().filter(|l| l.contains("[called]")).count(), 3);
    let paired_result_order = lines.iter().filter(|l| l.contains("result:")).count();
    assert_eq!(paired_result_order, 3, "{lines:?}");
}
#[test]
fn expanded_long_fold_pins_summary_and_keeps_top_padding() {
    let output = (0..40)
        .map(|i| format!("output line {i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let entries = vec![
        Entry::User {
            text: "go".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("sticky thought"),
                ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "seq"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "seq"}),
            status: "done".into(),
            output,
            duration_ms: Some(2),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text(
                "all done\nsecond line\nthird line\nfourth line\nfifth line",
            )],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let built = build_transcript_expanded_tools(&entries, 80, true, &HashMap::new(), false);
    assert_eq!(built.fold_blocks.len(), 1);
    assert!(built.fold_blocks[0].expanded);
    assert!(built.lines.len() > 40);
    let transcript_h = 20;
    // At the bottom of a long expanded phase, both the outer summary and the
    // expanded child command header have scrolled above the viewport.
    let (view_start, view_end, sticky_headers) = layout_viewport(
        built.lines.len(),
        &built.fold_blocks,
        &built.child_folds,
        transcript_h,
        0,
    );
    let outer_sticky = sticky_headers
        .iter()
        .find(|header| header.kind == StickyKind::Fold(0))
        .expect("long expanded fold should pin its summary");
    assert!(outer_sticky.summary_len >= 1);
    assert!(
        sticky_headers
            .iter()
            .any(|header| matches!(header.kind, StickyKind::Tool(_))),
        "expanded child command header should pin too: {sticky_headers:?}"
    );
    // Each pinned header reserves one blank padding row plus its summary rows.
    let reserved: usize = sticky_headers.iter().map(|h| 1 + h.summary_len).sum();
    assert_eq!(view_end - view_start, transcript_h - reserved);
    assert!(view_start > built.fold_blocks[0].summary_start + built.fold_blocks[0].summary_len);
    // Scrolled to the top, the original summaries are visible, so no pin needed.
    let (top_start, _, top_sticky) = layout_viewport(
        built.lines.len(),
        &built.fold_blocks,
        &built.child_folds,
        transcript_h,
        built.lines.len(),
    );
    assert_eq!(top_start, 0);
    assert!(top_sticky.is_empty());
    // Once the fold details bottom has scrolled above the viewport, the title
    // unpins even though later phase text is still on screen.
    let content_end = built.fold_blocks[0].content_end;
    let tail = built.lines.len().saturating_sub(content_end);
    assert!(
        tail >= 4,
        "expected phase text after fold details, tail={tail}"
    );
    let short_h = 4usize;
    let scroll_at_content_end = built.lines.len() - (content_end + short_h);
    let (at_end_start, _, sticky_at_end) = layout_viewport(
        built.lines.len(),
        &built.fold_blocks,
        &built.child_folds,
        short_h,
        scroll_at_content_end,
    );
    assert_eq!(at_end_start, content_end);
    assert!(
        sticky_at_end.is_empty(),
        "fold title must unpin once its content bottom is above the viewport"
    );
    let scroll_before_end = built.lines.len() - (content_end - 1 + short_h);
    let (before_end_start, _, sticky_before_end) = layout_viewport(
        built.lines.len(),
        &built.fold_blocks,
        &built.child_folds,
        short_h,
        scroll_before_end,
    );
    let _ = before_end_start;
    assert!(
        !sticky_before_end.is_empty(),
        "fold title should remain pinned while the last content line is visible"
    );
    // Collapsed folds never pin.
    let collapsed = build_transcript(&entries, 80, false, &HashMap::new(), false);
    let (_, _, collapsed_sticky) = layout_viewport(
        collapsed.lines.len(),
        &collapsed.fold_blocks,
        &collapsed.child_folds,
        transcript_h,
        0,
    );
    assert!(collapsed_sticky.is_empty());
}
#[test]
fn tool_output_block_is_indented_below_call_with_bar_prefix() {
    let entries = vec![
        Entry::User {
            text: "go".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("think first"),
                ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "ls"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "ls"}),
            status: "done".into(),
            output: "out line".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("think second"),
                ContentBlock::tool_call("c2", "mcp__srv__call", serde_json::json!({})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c2".into(),
            name: "mcp__srv__call".into(),
            args: serde_json::json!({}),
            status: "done".into(),
            output: "mcp out".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("done")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let built = build_transcript_expanded_tools(&entries, 100, true, &HashMap::new(), false);
    let lines: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
    let find = |needle: &str| {
        lines
            .iter()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle} in {lines:?}"))
    };
    // Thinking body has a same-color dot only on its first rendered line,
    // aligned under the child fold icon; text aligns with the Thinking/bash label.
    let think_first = find("think first");
    let summary_line = find("Thinking");
    assert!(
        think_first.starts_with(&format!("{NESTED_THINKING_PREFIX}think first")),
        "{think_first:?}"
    );
    let column_of = |line: &str, needle: char| {
        line.chars()
            .take_while(|c| *c != needle)
            .map(char_display_width)
            .sum::<usize>()
    };
    assert_eq!(
        column_of(summary_line, '◌'),
        column_of(think_first, '·'),
        "thinking dot should align with the ◌ icon: summary={summary_line:?} body={think_first:?}"
    );
    assert_eq!(
        column_of(summary_line, 'T'),
        column_of(think_first, 't'),
        "thinking body text should align with Thinking label: summary={summary_line:?} body={think_first:?}"
    );
    let bash_line = find("bash(");
    assert!(
        bash_line.starts_with("      ⌘ bash("),
        "{bash_line:?}\n{lines:?}"
    );
    let mcp_line_summary = find("mcp__srv__call(");
    assert!(
        mcp_line_summary.starts_with("      ◎ mcp__srv__call("),
        "{mcp_line_summary:?}\n{lines:?}"
    );
    // Expanded command/MCP summary row is hidden.
    assert!(
        lines
            .iter()
            .all(|l| !l.contains("✓ bash(") && !l.contains("✓ mcp__srv__call(")),
        "{lines:?}"
    );
    let out_line = find("out line");
    assert!(
        out_line.starts_with(&format!("{OUTPUT_PREFIX}out line")),
        "{out_line:?}"
    );
    let mcp_line = find("mcp out");
    assert!(
        mcp_line.starts_with(&format!("{OUTPUT_PREFIX}mcp out")),
        "{mcp_line:?}"
    );
    // Historical ToolResult titles use the same icon column and body indentation.
    let result_entry = Entry::ToolResult {
        tool_call_id: String::new(),
        name: "mcp__srv__call".into(),
        content: "history result".into(),
        is_error: false,
    };
    let mut result_lines = Vec::new();
    render_entry(&result_entry, 100, true, &mut result_lines);
    let result_text: Vec<String> = result_lines.iter().map(|l| l.plain_text()).collect();
    assert!(
        result_text
            .iter()
            .any(|l| l.starts_with("      ↳ mcp__srv__call result:")),
        "{result_text:?}"
    );
    assert!(
        result_text
            .iter()
            .any(|l| l.starts_with(&format!("{OUTPUT_PREFIX}history result"))),
        "{result_text:?}"
    );
}
#[test]
fn expanded_tool_and_mcp_calls_and_results_wrap_without_truncation() {
    let long_arg = format!("echo {}ARG_END", "a".repeat(90));
    let long_output = format!("OUT_START {} OUT_END", "b".repeat(110));
    let mcp_name = "mcp__very_long_server__very_long_tool_name";
    let long_mcp_output = format!("MCP_OUT_START {} MCP_OUT_END", "d".repeat(110));
    let entries = vec![
        Entry::User {
            text: "go".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c1",
                "bash",
                serde_json::json!({"command": long_arg}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": long_arg}),
            status: "done".into(),
            output: long_output.clone(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c2",
                mcp_name,
                serde_json::json!({"query": format!("{}MCP_END", "c".repeat(90))}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c2".into(),
            name: mcp_name.into(),
            args: serde_json::json!({"query": format!("{}MCP_END", "c".repeat(90))}),
            status: "done".into(),
            output: long_mcp_output.clone(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("done")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let width = 56;
    let built = build_transcript_expanded_tools(&entries, width, true, &HashMap::new(), false);
    for line in &built.lines {
        let text = line.plain_text();
        assert!(
            display_width(&text) <= width,
            "line overflows width {width}: {text:?}"
        );
    }
    let joined: String = built.lines.iter().map(|l| l.plain_text()).collect();
    let normalized: String = built
        .lines
        .iter()
        .map(|l| l.plain_text().trim_start().to_string())
        .collect();
    assert!(normalized.contains("ARG_END"), "{normalized}");
    assert!(normalized.contains("OUT_START"), "{normalized}");
    assert!(normalized.contains("OUT_END"), "{normalized}");
    assert!(normalized.contains("MCP_END"), "{normalized}");
    assert!(normalized.contains("MCP_OUT_START"), "{normalized}");
    assert!(normalized.contains("MCP_OUT_END"), "{normalized}");
    let non_summary: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .filter(|l| !l.contains("▸") && !l.contains("▾"))
        .collect();
    assert!(
        !non_summary.contains('…'),
        "expanded content should wrap, not truncate: {non_summary}"
    );
    let output_rows = built
        .lines
        .iter()
        .filter(|l| l.plain_text().starts_with(OUTPUT_PREFIX))
        .count();
    assert!(
        output_rows > 4,
        "long outputs should span multiple wrapped rows, got {output_rows}: {joined}"
    );

    // ToolResult history entries also wrap long MCP results.
    let result_entry = Entry::ToolResult {
        tool_call_id: String::new(),
        name: mcp_name.into(),
        content: format!("RESULT_START {} RESULT_END", "中文结果".repeat(30)),
        is_error: false,
    };
    let mut result_lines = Vec::new();
    render_entry(&result_entry, width, true, &mut result_lines);
    for line in &result_lines {
        let text = line.plain_text();
        assert!(display_width(&text) <= width, "result overflows: {text:?}");
    }
    let result_joined: String = result_lines
        .iter()
        .map(|l| l.plain_text().trim_start().to_string())
        .collect();
    assert!(result_joined.contains("RESULT_START"), "{result_joined:?}");
    assert!(result_joined.contains("RESULT_END"), "{result_joined:?}");
    assert!(!result_joined.contains('…'));
    assert!(!result_joined.contains('…'));
    assert!(result_lines.len() > 3);
}
#[test]
fn phase_status_icons_follow_activity() {
    assert_eq!(tool_activity_kind("bash"), ActivityKind::CallingCommand);
    assert_eq!(ActivityKind::CallingCommand.icon(), "💻");
    assert_eq!(ActivityKind::CallingCommand.label(), "Calling command");
    assert_eq!(
        tool_activity_kind("mcp__github__search"),
        ActivityKind::CallingMcpRequest
    );
    assert_eq!(ActivityKind::CallingMcpRequest.icon(), "🔌");
    assert_eq!(tool_activity_kind("edit"), ActivityKind::CallingFileEdit);
    assert_eq!(ActivityKind::CallingFileEdit.icon(), "📝");
    assert_eq!(ActivityKind::CallingFileEdit.label(), "Calling file edit");
    assert_eq!(tool_activity_kind("read"), ActivityKind::CallingTool);
    assert_eq!(ActivityKind::CallingTool.icon(), "⚙");
    assert_eq!(ActivityKind::CallingTool.label(), "Calling tool");
    assert_eq!(ActivityKind::WaitingForModel.icon(), "⏳");
    assert_eq!(ActivityKind::WaitingForModel.label(), "Waiting for model");
    assert_eq!(ActivityKind::Thinking.icon(), "🤔");
    assert_eq!(ActivityKind::Thinking.label(), "Thinking");
    assert_eq!(ActivityKind::GeneratingResponse.icon(), "💬");
    assert_eq!(
        ActivityKind::GeneratingResponse.label(),
        "Generating response"
    );
    assert_eq!(ActivityKind::Idle.icon(), "💤");
    assert_eq!(ActivityKind::Idle.label(), "Idle");
    assert!(!ActivityKind::Idle.is_active());
    assert!(ActivityKind::Thinking.is_active());
}
#[test]
fn command_and_mcp_outputs_fold_by_default_and_long_command_folds_with_output() {
    let long_cmd = format!("echo start {} end-marker", "x".repeat(120));
    let entries = vec![
        Entry::User {
            text: "run it".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::tool_call("c1", "bash", json!({"command": long_cmd})),
                ContentBlock::tool_call("c2", "mcp__srv__search", json!({"query": "abc"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 20,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: json!({"command": long_cmd}),
            status: "done".into(),
            output: "secret-command-output".into(),
            duration_ms: Some(12),
        },
        Entry::ToolResult {
            tool_call_id: "c1".into(),
            name: "bash".into(),
            content: "secret-command-output".into(),
            is_error: false,
        },
        Entry::Tool {
            id: "c2".into(),
            name: "mcp__srv__search".into(),
            args: json!({"query": "abc"}),
            status: "done".into(),
            output: "secret-mcp-output".into(),
            duration_ms: Some(5),
        },
    ];
    let built = build_transcript_with_tool_overrides(
        &entries,
        80,
        true,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        false,
    );
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("  ▸ ✓ bash("), "{text}");
    assert!(text.contains("  ▸ ✓ mcp__srv__search("), "{text}");
    assert!(text.contains("1 line output"), "{text}");
    assert!(!text.contains("secret-command-output"), "{text}");
    assert!(!text.contains("secret-mcp-output"), "{text}");
    assert!(
        !text.contains("end-marker"),
        "long command should be folded: {text}"
    );
    let bash_key = built
        .tool_fold_lines
        .iter()
        .find_map(|(line_idx, key)| {
            built
                .lines
                .get(*line_idx)
                .filter(|line| line.plain_text().contains("bash"))
                .map(|_| *key)
        })
        .expect("bash fold line");
    let mut overrides = HashMap::new();
    overrides.insert(bash_key, true);
    let expanded = build_transcript_with_tool_overrides(
        &entries,
        80,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let expanded_text: String = expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        expanded_text.contains("secret-command-output"),
        "{expanded_text}"
    );
    let compact: String = expanded_text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(compact.contains("end-marker"), "{expanded_text}");
}
#[test]
fn restored_live_phase_shows_summary_and_activity_status() {
    let entries = vec![
        Entry::User {
            text: "run".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c1",
                "bash",
                serde_json::json!({"command": "sleep 2"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built = build_transcript_with_tool_overrides(
        &entries,
        100,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        true,
    );
    let text: String = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("files modified"), "{text}");
    assert!(text.contains("⌘ 1 command"), "{text}");
    assert_eq!(built.activity_status, Some(ActivityKind::CallingCommand));
    assert!(!text.contains("Calling command"));

    let mut with_running_tool = entries;
    with_running_tool[1] = Entry::Assistant {
        blocks: vec![ContentBlock::tool_call(
            "c1",
            "bash",
            serde_json::json!({"command": "sleep 2"}),
        )],
        stop_reason: StopReason::ToolUse,
        error_message: None,
        streaming: false,
        tokens: 17,
    };
    with_running_tool.push(Entry::Tool {
        id: "c1".into(),
        name: "bash".into(),
        args: serde_json::json!({"command": "sleep 2"}),
        status: "running".into(),
        output: String::new(),
        duration_ms: None,
    });
    let built = build_transcript_with_tool_overrides(
        &with_running_tool,
        100,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        true,
    );
    let text: String = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("files modified"), "{text}");
    assert_eq!(built.activity_status, Some(ActivityKind::CallingCommand));
    assert!(!text.contains("Executing command"));
}
#[test]
fn autocomplete_overlay_geometry_does_not_shrink_transcript() {
    let (visible, offset) = autocomplete_overlay_geometry(20, 30);
    assert_eq!(visible, AUTOCOMPLETE_MAX_ROWS);
    assert_eq!(offset + visible, 20);
    assert_eq!(autocomplete_overlay_geometry(20, 3), (3, 17));
    assert_eq!(autocomplete_overlay_geometry(5, 30), (5, 0));
    assert_eq!(autocomplete_overlay_geometry(20, 0), (0, 20));
}
#[test]
fn bottom_jump_arrow_is_in_transcript_corner_and_clickable() {
    assert_eq!(bottom_button_position(0, 20, 10), Some((10, 16, 18)));
    assert_eq!(bottom_button_position(24, 40, 10), Some((10, 61, 63)));
    assert_eq!(bottom_button_position(24, 40, 0), None);
    assert_eq!(bottom_button_position(24, 40, 1), None);
    assert_eq!(bottom_button_position(0, 4, 10), None);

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
    let long_text = (1..=200)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.entries.push(Entry::Info {
        text: long_text,
        level: "info",
    });
    app.follow_bottom = false;
    app.scroll_pin_top = Some(0);
    let mut out = String::new();
    app.render(&mut out);
    let (cols, rows) = terminal_size();
    let (sidebar_w, main_w) = app.layout_widths(cols.max(20));
    let transcript_h = app.transcript_view_height_now(main_w, rows.max(1));
    let expected = bottom_button_position(sidebar_w, main_w, transcript_h).unwrap();
    assert_eq!(app.bottom_button_hit, Some(expected));
    assert!(out.contains('↓'), "jump arrow should render: {out:?}");
    assert!(!out.contains("Bottom (Ctrl+G)"), "{out:?}");
    // The button is a floating 3-column square inside the transcript area,
    // with padding from the right border and the bottom transcript row.
    let (jump_y, jump_start, jump_end) = expected;
    assert_eq!(jump_end - jump_start, 2);
    assert!(strip_ansi_sequences(&out).contains("[↓]"), "{out:?}");
    let main_x = if sidebar_w > 0 { sidebar_w + 1 } else { 0 };
    let scrollbar_x = main_x + main_w;
    assert!(
        app.scrollbar_hit_at(scrollbar_x, jump_y, cols.max(20), rows.max(1))
            .is_none()
            || app
                .scrollbar_hit_at(scrollbar_x, jump_y, cols.max(20), rows.max(1))
                .is_some()
    );
    assert!(
        app.scrollbar_hit_at(jump_end + 1, jump_y, cols.max(20), rows.max(1))
            .is_none()
    );
    app.handle_key(Key::MouseDown {
        x: jump_start + 1,
        y: jump_y,
    });
    assert!(app.follow_bottom, "clicking arrow should jump to bottom");
    let mut out2 = String::new();
    app.render(&mut out2);
    assert_eq!(app.bottom_button_hit, None);
    assert!(!out2.contains('↓'), "{out2:?}");
}
#[test]
fn cross_fold_selection_copy_handles_thinking_commands_mcp_wrap_and_cjk() {
    let thinking =
        "这是一段很长的中文思考内容，用来验证跨软换行复制时能够正确拼接而不插入多余换行。";
    let entries = vec![
        Entry::User {
            text: "用户请求".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking(thinking),
                ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "echo hi"})),
                ContentBlock::tool_call("c2", "mcp__srv__call", serde_json::json!({"q": "中文"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "echo hi"}),
            status: "done".into(),
            output: "hello output".into(),
            duration_ms: Some(1),
        },
        Entry::Tool {
            id: "c2".into(),
            name: "mcp__srv__call".into(),
            args: serde_json::json!({"q": "中文"}),
            status: "done".into(),
            output: "中文结果".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("最终回答 final reply")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let width = 48;
    let built = build_transcript_expanded_tools(&entries, width, true, &HashMap::new(), false);
    let frame: Vec<String> = built
        .lines
        .iter()
        .map(|line| line.to_ansi_with_frame(width, 0, true))
        .collect();
    let mut prefix_ends = vec![0usize; frame.len()];
    let mut content_ends = vec![0usize; frame.len()];
    let mut join_previous = vec![false; frame.len()];
    for (i, line) in built.lines.iter().enumerate() {
        if line.copy_prefix_width > 0 {
            let content_start = 1 + line.copy_prefix_width;
            prefix_ends[i] = content_start;
            let content_width = line.text_width().saturating_sub(line.copy_prefix_width);
            if content_width > 0 {
                content_ends[i] = content_start + content_width - 1;
            }
        }
        join_previous[i] = line.copy_join_previous;
    }
    let selection = TextSelection {
        anchor: ScreenPos { row: 1, col: 1 },
        focus: ScreenPos {
            row: frame.len(),
            col: width,
        },
        finished: true,
        min_col: 1,
        max_col: width,
    };
    let copied = extract_selected_text_with_metadata(
        &frame,
        &selection,
        &prefix_ends,
        &content_ends,
        &join_previous,
        &[],
        &[],
    );
    assert!(
        copied.contains(thinking),
        "soft-wrapped thinking should be rejoined without newlines: {copied:?}"
    );
    assert!(copied.contains("echo hi"), "{copied:?}");
    assert!(copied.contains("hello output"), "{copied:?}");
    assert!(copied.contains("mcp__srv__call"), "{copied:?}");
    assert!(copied.contains("中文结果"), "{copied:?}");
    assert!(copied.contains("最终回答 final reply"), "{copied:?}");
    assert!(
        copied.lines().any(|line| line == thinking),
        "thinking content prefix should be stripped and wraps rejoined: {copied:?}"
    );
    assert!(
        copied.lines().any(|line| line == "hello output"),
        "command output prefix should be stripped: {copied:?}"
    );
    assert!(
        copied.lines().any(|line| line == "中文结果"),
        "MCP output prefix should be stripped: {copied:?}"
    );
    assert!(
        copied.contains("\n"),
        "distinct blocks keep line breaks: {copied:?}"
    );
}
#[test]
fn copy_commands_copy_message_prompt_code_tool_and_selection() {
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
    app.entries = vec![
        Entry::User {
            text: "first question".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("Hello **world**")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        },
        Entry::Tool {
            id: "t1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "echo"}),
            status: "done".into(),
            output: "stdout-42".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text(
                "Latest answer\n\n```rust\nlet x = 1;\n```\n\n```sh\necho hi\n```",
            )],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 0,
        },
    ];

    app.handle_slash_command("/copy");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence(
            "Latest answer\n\n```rust\nlet x = 1;\n```\n\n```sh\necho hi\n```"
        ))
    );
    assert_eq!(app.notifications[0].key, NotificationKey::Copied);

    app.handle_slash_command("/copy message 2");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("Hello **world**"))
    );

    app.handle_slash_command("/copy prompt");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("first question"))
    );

    app.handle_slash_command("/copy code");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("echo hi"))
    );
    app.handle_slash_command("/copy code 2");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("let x = 1;"))
    );

    app.handle_slash_command("/copy tool");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("stdout-42"))
    );

    // Selection copy uses the same extraction/metadata path and canvas.
    app.prev_frame = vec!["\x1b[36mHello world\x1b[0m".into()];
    app.last_copy_prefix_ends = vec![0];
    app.last_copy_content_ends = vec![10];
    app.last_copy_join_previous = vec![false];
    app.selection = Some(TextSelection {
        anchor: ScreenPos { row: 1, col: 1 },
        focus: ScreenPos { row: 1, col: 5 },
        min_col: 1,
        max_col: 11,
        finished: true,
    });
    app.notifications.clear();
    app.handle_slash_command("/copy selection");
    assert_eq!(
        app.pending_clipboard_escape.take(),
        Some(osc52_clipboard_sequence("Hello"))
    );
    assert_eq!(app.notifications[0].text, COPIED_NOTICE);

    app.handle_slash_command("/copy nonsense");
    assert!(app.pending_clipboard_escape.is_none());
    assert!(
        app.notifications[0].text.contains("Unknown copy target"),
        "{:?}",
        app.notifications
    );
}
#[test]
fn transcript_search_computes_cjk_columns_for_display_widths() {
    let lines = vec![RenderedLine::plain("中文中文", "")];
    let matches = compute_search_matches(&lines, "中文", false);
    assert_eq!(
        matches,
        vec![
            SearchMatch {
                line: 0,
                start_col: 0,
                end_col: 4
            },
            SearchMatch {
                line: 0,
                start_col: 4,
                end_col: 8
            }
        ]
    );
    assert!(compute_search_matches(&lines, "ABC", true).is_empty());
}
#[test]
fn transcript_search_highlights_navigates_and_supports_case_option() {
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
    app.current_session_file = "/tmp/s.jsonl".into();
    app.entries = vec![Entry::Assistant {
        blocks: vec![ContentBlock::text("Hello world\nhello again")],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 0,
    }];
    app.transcript_dirty = true;

    // Ctrl+F prefills the search prompt.
    app.handle_key(Key::CtrlF);
    assert_eq!(app.editor.text(), "/find ");

    app.handle_slash_command("/find hello");
    assert_eq!(app.search_matches.len(), 2);
    assert_eq!(app.search_current, Some(0));
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("Match 1/2 for hello")),
        "{:?}",
        app.notifications
    );
    let mut out = String::new();
    app.render(&mut out);
    assert!(
        out.contains(SEARCH_CURRENT_STYLE),
        "expected current highlight"
    );
    assert!(out.contains(SEARCH_MATCH_STYLE), "expected other highlight");

    app.handle_slash_command("/find-next");
    assert_eq!(app.search_current, Some(1));
    app.handle_slash_command("/find-prev");
    assert_eq!(app.search_current, Some(0));

    app.handle_slash_command("/find --case hello");
    assert_eq!(app.search_matches.len(), 1);
    app.handle_slash_command("/find --case HELLO");
    assert_eq!(app.search_matches.len(), 0);
    assert!(
        app.notifications
            .iter()
            .any(|n| n.text.contains("No matches for HELLO")),
        "{:?}",
        app.notifications
    );

    app.handle_slash_command("/find");
    assert!(app.search_query.is_empty());
    assert!(app.search_matches.is_empty());
}
#[test]
fn phase_activity_status_follows_current_assistant_block_not_old_tool_calls() {
    // Prior turn in the same phase emitted a bash tool call.
    let old_call = ContentBlock::tool_call("c1", "bash", serde_json::json!({"command": "ls"}));
    let mut phase = Phase::default();
    phase.add_assistant(&Entry::Assistant {
        blocks: vec![old_call],
        stop_reason: StopReason::ToolUse,
        error_message: None,
        streaming: false,
        tokens: 10,
    });
    // New assistant response is currently streaming thinking blocks.
    phase.add_assistant(&Entry::Assistant {
        blocks: vec![ContentBlock::thinking("分析当前问题")],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: true,
        tokens: 0,
    });
    assert_eq!(
        phase_activity_status(&phase, &[]),
        Some(ActivityKind::Thinking)
    );

    // Once output text appears after thinking, show generating response.
    phase.add_assistant(&Entry::Assistant {
        blocks: vec![
            ContentBlock::thinking("分析当前问题"),
            ContentBlock::text("答案"),
        ],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: true,
        tokens: 0,
    });
    assert_eq!(
        phase_activity_status(&phase, &[]),
        Some(ActivityKind::GeneratingResponse)
    );

    // Streaming MCP tool-call arguments show the MCP calling status.
    phase.add_assistant(&Entry::Assistant {
        blocks: vec![ContentBlock::tool_call(
            "m1",
            "mcp__srv__search",
            serde_json::json!({"query": "x"}),
        )],
        stop_reason: StopReason::ToolUse,
        error_message: None,
        streaming: true,
        tokens: 0,
    });
    assert_eq!(
        phase_activity_status(&phase, &[]),
        Some(ActivityKind::CallingMcpRequest)
    );

    // An actually running tool overrides the assistant streaming status.
    let entries = vec![
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c1",
                "bash",
                serde_json::json!({"command": "sleep 1"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "sleep 1"}),
            status: "running".into(),
            output: String::new(),
            duration_ms: None,
        },
    ];
    let mut running_phase = Phase {
        streaming: false,
        ..Default::default()
    };
    running_phase.tool_entry_indices.push(1);
    assert_eq!(
        phase_activity_status(&running_phase, &entries),
        Some(ActivityKind::CallingCommand)
    );
    // Settled phases do not render an activity status.
    let idle_phase = Phase::default();
    assert_eq!(phase_activity_status(&idle_phase, &[]), None);
}
#[test]
fn waiting_uses_hourglass_and_thinking_uses_circle() {
    let mut phase = Phase {
        streaming: true,
        waiting_for_token: true,
        ..Default::default()
    };
    assert_eq!(
        phase_activity_status(&phase, &[]),
        Some(ActivityKind::WaitingForModel)
    );
    phase.waiting_for_token = false;
    phase.stats.thinking_blocks = 1;
    assert_eq!(
        phase_activity_status(&phase, &[]),
        Some(ActivityKind::Thinking)
    );
}
#[test]
fn later_thinking_phase_does_not_emit_spurious_zero_modified_summary() {
    let entries = vec![
        Entry::User {
            text: "write".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::text("writing"),
                ContentBlock::tool_call("c1", "write", json!({"path": "a.txt"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 4,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "write".into(),
            args: json!({"path": "a.txt"}),
            status: "done".into(),
            output: "ok".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("finish thought"),
                ContentBlock::text("final answer"),
            ],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 3,
        },
    ];
    let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("✎ 1 file modified"), "{text}");
    assert!(!text.contains("0 files modified"), "{text}");
    assert!(text.contains("◌ 1 thinking block"), "{text}");
    assert!(text.contains("final answer"), "{text}");
}
#[test]
fn pure_text_phase_does_not_emit_misleading_zero_modified_summary() {
    let entries = vec![
        Entry::User {
            text: "hello".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("plain answer")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 42,
        },
    ];
    let built = build_transcript(&entries, 100, false, &HashMap::new(), false);
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("plain answer"), "{text}");
    assert!(!text.contains("files modified"), "{text}");
    assert!(built.fold_blocks.is_empty());

    // A process phase still reports modified files and tokens.
    let entries = vec![
        Entry::User {
            text: "write".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::text("working"),
                ContentBlock::tool_call("c1", "write", json!({"path": "a/../b.txt"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "write".into(),
            args: json!({"path": "b.txt"}),
            status: "done".into(),
            output: "ok".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("final")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let built = build_transcript(&entries, 120, false, &HashMap::new(), false);
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("✎ 1 file modified"), "{text}");
    assert!(text.contains("∑ 10 tokens"), "{text}");
    assert!(!text.contains("0 files modified"), "{text}");
    assert_eq!(
        normalize_modified_path("./a//b/../c.txt").as_deref(),
        Some("a/c.txt")
    );
    assert_eq!(
        normalize_modified_path("a/./b.txt").as_deref(),
        Some("a/b.txt")
    );
    assert_eq!(
        normalize_modified_path("\\tmp\\x\\..\\y.txt").as_deref(),
        Some("/tmp/y.txt")
    );
}
#[test]
fn short_command_and_one_line_output_are_folded_by_default_too() {
    let entries = vec![
        Entry::User {
            text: "run".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c1",
                "bash",
                json!({"command": "echo hi"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::Tool {
            id: "c1".into(),
            name: "bash".into(),
            args: json!({"command": "echo hi"}),
            status: "done".into(),
            output: "hi".into(),
            duration_ms: Some(1),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("done")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let built = build_transcript_with_tool_overrides(
        &entries,
        80,
        true,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        false,
    );
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("  ▸ ✓ bash("), "{text}");
    assert!(text.contains("1 line output"), "{text}");
    assert!(
        !text.lines().any(|l| l.trim() == "hi"),
        "short output should stay folded: {text}"
    );
    let key = built
        .tool_fold_lines
        .iter()
        .find_map(|(idx, key)| {
            built
                .lines
                .get(*idx)
                .filter(|l| l.plain_text().contains("bash"))
                .map(|_| *key)
        })
        .expect("short bash fold line");
    let mut overrides = HashMap::new();
    overrides.insert(key, true);
    let expanded = build_transcript_with_tool_overrides(
        &entries,
        80,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let expanded_text: String = expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(expanded_text.contains("    ⌘ bash("), "{expanded_text}");
    assert!(
        expanded_text.contains(&format!("{OUTPUT_PREFIX}hi")),
        "{expanded_text}"
    );
}
#[test]
fn user_prompt_renders_light_orange_box_with_triple_arrow_prefix() {
    let entries = vec![Entry::User {
        text: "hello prompt world".into(),
        image_count: 0,
    }];
    let built = build_transcript(&entries, 30, false, &HashMap::new(), false);
    let text: Vec<String> = built.lines.iter().map(|l| l.plain_text()).collect();
    // Padding rows + wrapped content rows are all full width and styled.
    assert!(text.iter().any(|l| l.starts_with(">>> hello prompt")));
    for line in &built.lines {
        let t = line.plain_text();
        if t.is_empty() {
            continue;
        }
        assert_eq!(
            display_width(&t),
            30,
            "prompt block should fill width: {t:?}"
        );
        assert!(
            line.segments.iter().all(|(_, style)| style == PROMPT_STYLE),
            "prompt line should use prompt background style: {line:?}"
        );
    }
    let ansi = built
        .lines
        .iter()
        .map(|l| l.to_ansi_with_frame(30, 0, true))
        .collect::<String>();
    assert!(ansi.contains("48;5;215"), "light orange background missing");
    assert!(ansi.contains(">>> hello prompt"));
    // The box has a background padding row before/after the wrapped text.
    assert!(
        built
            .lines
            .iter()
            .filter(|l| l.plain_text().trim().is_empty())
            .count()
            >= 2
    );
    // Divider hover indicator helper.
    let sep = divider_line_ansi(5, Some(2));
    assert!(strip_ansi_sequences(&sep).contains("↕"));
    assert_eq!(display_width(&strip_ansi_sequences(&sep)), 5);
}
#[test]
fn long_user_prompts_fold_to_six_lines_and_expand() {
    let long = (1..=20)
        .map(|i| format!("prompt line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let entries = vec![Entry::User {
        text: long.clone(),
        image_count: 0,
    }];
    let collapsed = build_transcript_with_all_overrides(
        &entries,
        80,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        false,
    );
    let text = collapsed
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains(">>> prompt line 1"), "{text}");
    assert!(text.contains("    prompt line 5"), "{text}");
    assert!(!text.contains("prompt line 6"), "{text}");
    assert!(text.contains("    ▸ … 15 more lines"), "{text}");
    // The six visible prompt content rows are the five lines + fold hint.
    let box_rows = collapsed
        .lines
        .iter()
        .filter(|line| {
            line.segments.iter().all(|(_, style)| style == PROMPT_STYLE)
                && !line.plain_text().trim().is_empty()
        })
        .count();
    assert_eq!(box_rows, 6, "{text}");
    assert!(!collapsed.prompt_fold_lines.is_empty());
    assert!(
        collapsed
            .prompt_fold_lines
            .values()
            .all(|index| *index == 0)
    );

    let mut prompt_overrides = HashMap::new();
    prompt_overrides.insert(0usize, true);
    let expanded = build_transcript_with_all_overrides(
        &entries,
        80,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        &prompt_overrides,
        false,
    );
    let expanded_text = expanded
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(expanded_text.contains("prompt line 20"), "{expanded_text}");
    assert!(!expanded_text.contains("more lines"), "{expanded_text}");

    // Short prompts never fold.
    let short = vec![Entry::User {
        text: "short\nprompt".into(),
        image_count: 0,
    }];
    let short_built = build_transcript(&short, 80, false, &HashMap::new(), false);
    assert!(short_built.prompt_fold_lines.is_empty());
    let short_text: String = short_built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(short_text.contains("    prompt"), "{short_text}");
}
#[test]
fn folded_prompt_keeps_cjk_width_and_image_count_status() {
    let long_cjk = "中文测试内容 ".repeat(80);
    let entries = vec![Entry::User {
        text: long_cjk,
        image_count: 2,
    }];
    let built = build_transcript(&entries, 32, false, &HashMap::new(), false);
    for line in &built.lines {
        let text = line.plain_text();
        if text.is_empty() {
            continue;
        }
        assert!(
            display_width(&text) <= 32,
            "prompt row overflow: {text:?} width {}",
            display_width(&text)
        );
    }
    let text = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("more"), "{text}");
    assert!(text.contains("[2 image(s)]"), "{text}");
    assert!(!built.prompt_fold_lines.is_empty());

    let mut prompt_overrides = HashMap::new();
    prompt_overrides.insert(0usize, true);
    let expanded = build_transcript_with_all_overrides(
        &entries,
        32,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        &prompt_overrides,
        false,
    );
    let expanded_text = expanded
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        expanded_text.contains("    [2 image attachment(s)]"),
        "{expanded_text}"
    );
}
#[test]
fn thinking_blocks_fold_individually_with_live_and_done_labels() {
    let streaming_entries = vec![
        Entry::User {
            text: "think".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking("streamed thought")],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let live = build_transcript(&streaming_entries, 120, true, &HashMap::new(), false);
    let live_text: String = live
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(live_text.contains("  ▸ ◌ Thinking …"), "{live_text}");
    assert!(!live_text.contains("streamed thought"), "{live_text}");
    // The live activity status is reported as icon+label in the fixed footer,
    // never as a scrollable transcript text line.
    assert_eq!(live.activity_status, Some(ActivityKind::Thinking));
    assert_eq!(live_text.matches("Thinking …").count(), 1, "{live_text}");
    assert!(!live_text.contains("  ◌ Thinking"));
    let live_key = *live
        .thinking_fold_lines
        .values()
        .next()
        .expect("live thinking key");
    let mut thinking_overrides = HashMap::new();
    thinking_overrides.insert(live_key, true);
    let live_expanded = build_transcript_with_tool_overrides(
        &streaming_entries,
        120,
        true,
        &HashMap::new(),
        &HashMap::new(),
        &thinking_overrides,
        false,
    );
    let live_expanded_text: String = live_expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        live_expanded_text.contains("  ▾ ◌ Thinking …"),
        "{live_expanded_text}"
    );
    assert!(
        live_expanded_text.contains(&format!("{NESTED_THINKING_PREFIX}streamed thought")),
        "{live_expanded_text}"
    );
    assert_eq!(
        live_expanded_text.matches("Thinking …").count(),
        1,
        "only the child fold summary keeps an ellipsis; footer is icon+label: {live_expanded_text}"
    );
    assert_eq!(live_expanded.activity_status, Some(ActivityKind::Thinking));
    let body_line = live_expanded
        .lines
        .iter()
        .find(|l| l.plain_text().contains("streamed thought"))
        .unwrap();
    assert_eq!(
        body_line.copy_prefix_width,
        display_width(NESTED_THINKING_PREFIX)
    );

    let done_entries = vec![
        Entry::User {
            text: "think".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking("streamed thought")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
    ];
    let done = build_transcript(&done_entries, 120, true, &HashMap::new(), false);
    let done_text: String = done
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(done_text.contains("  ▸ ◌ Thinking"), "{done_text}");
    assert!(!done_text.contains("streamed thought"), "{done_text}");
    // Same stable key expands the completed block after streaming finished.
    let done_expanded = build_transcript_with_tool_overrides(
        &done_entries,
        120,
        true,
        &HashMap::new(),
        &HashMap::new(),
        &thinking_overrides,
        false,
    );
    let done_expanded_text: String = done_expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        done_expanded_text.contains("  ▾ ◌ Thinking"),
        "{done_expanded_text}"
    );
    assert!(
        done_expanded_text.contains(&format!("{NESTED_THINKING_PREFIX}streamed thought")),
        "{done_expanded_text}"
    );
}
#[test]
fn thinking_copy_joins_soft_wraps_and_keeps_paragraph_breaks() {
    let frame = vec![
        "        alpha beta ".to_string(),
        "        gamma".to_string(),
        "        ".to_string(),
        "        second paragraph".to_string(),
    ];
    let selection = TextSelection {
        anchor: ScreenPos { row: 1, col: 1 },
        focus: ScreenPos { row: 4, col: 40 },
        finished: false,
        min_col: 1,
        max_col: 40,
    };
    let prefixes = vec![9, 9, 9, 9];
    let content_ends = vec![19, 13, 0, 24];
    let join_previous = vec![false, true, false, false];
    let text = extract_selected_text_with_metadata(
        &frame,
        &selection,
        &prefixes,
        &content_ends,
        &join_previous,
        &[],
        &[],
    );
    assert_eq!(text, "alpha beta gamma\n\nsecond paragraph");
    // Partial selection starting on a soft-wrapped row still joins forward
    // without leading/trailing newlines.
    let partial = TextSelection {
        anchor: ScreenPos { row: 2, col: 9 },
        focus: ScreenPos { row: 2, col: 14 },
        finished: false,
        min_col: 1,
        max_col: 40,
    };
    assert_eq!(
        extract_selected_text_with_metadata(
            &frame,
            &partial,
            &prefixes,
            &content_ends,
            &join_previous,
            &[],
            &[]
        ),
        "gamma"
    );
}
#[test]
fn input_editor_copy_matches_thinking_clean_wrap_and_padding_behavior() {
    // main_x = 0 => editor content starts at screen column 3 after `> `/`  `.
    let frame = vec![
        "> abcd       ".to_string(),
        "   ef        ".to_string(),
        "> gh         ".to_string(),
    ];
    let selection = TextSelection {
        anchor: ScreenPos { row: 1, col: 1 },
        focus: ScreenPos { row: 3, col: 20 },
        finished: false,
        min_col: 1,
        max_col: 20,
    };
    // `abcd` + soft-wrapped ` ef` (real leading space preserved, no newline),
    // then logical newline + `gh ` (real trailing space preserved, padding
    // after the real content excluded).
    let prefixes = vec![3, 3, 3];
    let content_ends = vec![6, 5, 5];
    let join_previous = vec![false, true, false];
    let text = extract_selected_text_with_metadata(
        &frame,
        &selection,
        &prefixes,
        &content_ends,
        &join_previous,
        &[],
        &[],
    );
    assert_eq!(text, "abcd ef\ngh ");
}
#[test]
fn thinking_renderer_marks_only_soft_wrapped_rows_for_copy_join() {
    let mut lines = Vec::new();
    render_thinking_lines(
        &mut lines,
        "abcdefghijklmnopqrstuvwxyz\nsecond line",
        24,
        MAGENTA,
    );
    assert_eq!(lines.len(), 3);
    assert!(!lines[0].copy_join_previous);
    assert!(lines[1].copy_join_previous);
    assert!(!lines[2].copy_join_previous);
    assert_eq!(lines[0].plain_text().trim_end(), "      · abcdefghijklmnop");
    assert_eq!(lines[1].plain_text().trim_end(), "        qrstuvwxyz");
    assert_eq!(lines[2].plain_text().trim_end(), "        second line");
}
#[test]
fn command_block_has_generating_running_done_headers_and_keeps_expanded_header() {
    let generating_entries = vec![
        Entry::User {
            text: "run".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "g1",
                "bash",
                json!({"command": "echo hi"}),
            )],
            stop_reason: StopReason::Pending,
            error_message: None,
            streaming: true,
            tokens: 0,
        },
    ];
    let built = build_transcript(&generating_entries, 120, true, &HashMap::new(), false);
    let text: String = built
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("    ▸ ⌘ bash({\"command\":\"echo hi\"}) [generating]"),
        "{text}"
    );
    assert!(
        !text
            .lines()
            .any(|l| l.starts_with(&format!("{NESTED_CONTENT_INDENT}⌘ bash("))),
        "generating call must not auto-expand: {text}"
    );
    let key = *built
        .tool_fold_lines
        .values()
        .next()
        .expect("generating fold key");
    let mut overrides = HashMap::new();
    overrides.insert(key, true);
    let expanded = build_transcript_with_tool_overrides(
        &generating_entries,
        120,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let expanded_text: String = expanded
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        expanded_text.contains("    ▾ ⌘ bash [generating]"),
        "{expanded_text}"
    );
    assert!(
        expanded_text
            .lines()
            .any(|l| l.starts_with("      ⌘ bash({\"command\":\"echo hi\"})")),
        "{expanded_text}"
    );

    let with_tool = |status: &str, duration_ms: Option<u64>, output: &str| {
        vec![
            Entry::User {
                text: "run".into(),
                image_count: 0,
            },
            Entry::Assistant {
                blocks: vec![ContentBlock::tool_call(
                    "g1",
                    "bash",
                    json!({"command": "echo hi"}),
                )],
                stop_reason: StopReason::ToolUse,
                error_message: None,
                streaming: false,
                tokens: 5,
            },
            Entry::Tool {
                id: "g1".into(),
                name: "bash".into(),
                args: json!({"command": "echo hi"}),
                status: status.into(),
                output: output.into(),
                duration_ms,
            },
        ]
    };
    let running_entries = with_tool("running", None, "");
    let running = build_transcript_with_tool_overrides(
        &running_entries,
        120,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let running_text: String = running
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        running_text.contains("    ▾ ⌘ bash [running]"),
        "{running_text}"
    );
    assert_eq!(
        running
            .tool_fold_lines
            .values()
            .next()
            .copied()
            .expect("running key"),
        key,
        "generating/running keys should match"
    );

    let done_entries = with_tool("done", Some(82), "hi");
    let done = build_transcript_with_tool_overrides(
        &done_entries,
        120,
        true,
        &HashMap::new(),
        &overrides,
        &HashMap::new(),
        false,
    );
    let done_text: String = done
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        done_text.contains("    ▾ ✓ bash [done (82ms)]"),
        "{done_text}"
    );
    assert!(done_text.contains("      ↳ bash result:"), "{done_text}");
    assert!(
        done_text.contains(&format!("{OUTPUT_PREFIX}hi")),
        "{done_text}"
    );

    let collapsed = build_transcript(&done_entries, 120, true, &HashMap::new(), false);
    let collapsed_text: String = collapsed
        .lines
        .iter()
        .map(|l| l.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        collapsed_text
            .contains("    ▸ ✓ bash({\"command\":\"echo hi\"}) [done (82ms)] · 1 line output"),
        "{collapsed_text}"
    );
}
#[test]
fn ctrl_o_toggle_only_affects_visible_fold_overrides() {
    let visible_blocks: HashSet<usize> = [0usize, 1].into_iter().collect();
    let visible_tools: HashSet<usize> = [10usize].into_iter().collect();
    let visible_thinking: HashSet<usize> = [20usize].into_iter().collect();
    let mut fold_overrides = HashMap::from([(2usize, true)]);
    let mut tool_overrides = HashMap::from([(11usize, true)]);
    let mut thinking_overrides = HashMap::from([(21usize, true)]);

    let target = toggle_visible_fold_overrides(
        &visible_blocks,
        &visible_tools,
        &visible_thinking,
        false,
        &mut fold_overrides,
        &mut tool_overrides,
        &mut thinking_overrides,
    );
    assert_eq!(target, Some(true));
    assert_eq!(fold_overrides.get(&0), Some(&true));
    assert_eq!(fold_overrides.get(&1), Some(&true));
    assert_eq!(tool_overrides.get(&10), Some(&true));
    assert_eq!(thinking_overrides.get(&20), Some(&true));
    // Off-screen overrides stay untouched.
    assert_eq!(fold_overrides.get(&2), Some(&true));
    assert_eq!(tool_overrides.get(&11), Some(&true));
    assert_eq!(thinking_overrides.get(&21), Some(&true));
    assert!(!fold_overrides.contains_key(&3));
    assert!(!tool_overrides.contains_key(&12));

    let target = toggle_visible_fold_overrides(
        &visible_blocks,
        &visible_tools,
        &visible_thinking,
        false,
        &mut fold_overrides,
        &mut tool_overrides,
        &mut thinking_overrides,
    );
    assert_eq!(target, Some(false));
    assert_eq!(fold_overrides.get(&0), Some(&false));
    assert_eq!(fold_overrides.get(&1), Some(&false));
    assert_eq!(tool_overrides.get(&10), Some(&false));
    assert_eq!(thinking_overrides.get(&20), Some(&false));
    assert_eq!(fold_overrides.get(&2), Some(&true));
    assert_eq!(tool_overrides.get(&11), Some(&true));
    assert_eq!(thinking_overrides.get(&21), Some(&true));

    // Mixed visible state expands the remaining collapsed visible blocks.
    fold_overrides.insert(0, true);
    fold_overrides.insert(1, false);
    let target = toggle_visible_fold_overrides(
        &visible_blocks,
        &HashSet::new(),
        &HashSet::new(),
        false,
        &mut fold_overrides,
        &mut tool_overrides,
        &mut thinking_overrides,
    );
    assert_eq!(target, Some(true));
    assert_eq!(fold_overrides.get(&1), Some(&true));

    let empty = HashSet::new();
    assert_eq!(
        toggle_visible_fold_overrides(
            &empty,
            &empty,
            &empty,
            false,
            &mut fold_overrides,
            &mut tool_overrides,
            &mut thinking_overrides
        ),
        None
    );
}
#[test]
fn expanded_child_thinking_header_pins_while_its_content_visible() {
    let thought = (0..30)
        .map(|i| format!("thought line {i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let entries = vec![
        Entry::User {
            text: "think long".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking(thought)],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let built = build_transcript_expanded_tools(&entries, 100, true, &HashMap::new(), false);
    let thinking_key = built
        .child_folds
        .iter()
        .find_map(|child| match child.kind {
            StickyKind::Thinking(key) => Some(key),
            _ => None,
        })
        .expect("expanded thinking child fold metadata");
    let transcript_h = 10;
    let (_, _, headers) = layout_viewport(
        built.lines.len(),
        &built.fold_blocks,
        &built.child_folds,
        transcript_h,
        0,
    );
    assert!(
        headers
            .iter()
            .any(|header| header.kind == StickyKind::Thinking(thinking_key)),
        "expanded thinking header should pin with its body visible: {headers:?}"
    );
    let (_, _, top_headers) = layout_viewport(
        built.lines.len(),
        &built.fold_blocks,
        &built.child_folds,
        transcript_h,
        built.lines.len(),
    );
    assert!(top_headers.is_empty(), "{top_headers:?}");
}
#[test]
fn command_status_icons_colors_and_expanded_call_text_match_state() {
    let entries = vec![
        Entry::User {
            text: "run".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::tool_call("ok", "bash", serde_json::json!({"command": "true"})),
                ContentBlock::tool_call("bad", "bash", serde_json::json!({"command": "false"})),
                ContentBlock::tool_call("stop", "bash", serde_json::json!({"command": "sleep"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::Tool {
            id: "ok".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "true"}),
            status: "done".into(),
            output: "ok".into(),
            duration_ms: Some(3),
        },
        Entry::Tool {
            id: "bad".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "false"}),
            status: "error".into(),
            output: "command failed".into(),
            duration_ms: Some(4),
        },
        Entry::Tool {
            id: "stop".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "sleep"}),
            status: "error".into(),
            output: "Operation aborted".into(),
            duration_ms: Some(5),
        },
    ];
    let built = build_transcript_expanded_tools(&entries, 140, true, &HashMap::new(), false);
    let has_segment = |needle: &str, text: &str, style: &str| {
        built.lines.iter().any(|line| {
            line.plain_text().contains(needle)
                && line
                    .segments
                    .iter()
                    .any(|(segment, segment_style)| segment == text && segment_style == style)
        })
    };
    assert!(has_segment("✓ bash", "✓", GREEN), "done icon missing green");
    assert!(
        has_segment("✗ bash", "✗", LIGHT_RED),
        "error icon missing light red"
    );
    assert!(
        has_segment("⊘ bash", "⊘", LIGHT_ORANGE),
        "cancelled icon missing light orange"
    );
    let call_color = |command: &str| {
        built
            .lines
            .iter()
            .find(|line| {
                line.plain_text()
                    .starts_with(&format!("{NESTED_CONTENT_INDENT}⌘ bash("))
                    && line.plain_text().contains(command)
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing expanded call for {command}: {:?}",
                    built
                        .lines
                        .iter()
                        .map(|l| l.plain_text())
                        .collect::<Vec<_>>()
                )
            })
            .segments
            .first()
            .map(|(_, style)| style.clone())
            .unwrap()
    };
    assert_eq!(call_color("\"true\""), GREEN);
    assert_eq!(call_color("\"false\""), LIGHT_RED);
    assert_eq!(call_color("\"sleep\""), LIGHT_ORANGE);
}
#[test]
fn historical_command_results_use_status_icons_and_status_colors() {
    let entries = vec![
        Entry::User {
            text: "run".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::tool_call("h1", "bash", serde_json::json!({"command": "echo ok"})),
                ContentBlock::tool_call("h2", "bash", serde_json::json!({"command": "false"})),
                ContentBlock::tool_call("h3", "bash", serde_json::json!({"command": "sleep"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 10,
        },
        Entry::ToolResult {
            tool_call_id: "h1".into(),
            name: "bash".into(),
            content: "ok".into(),
            is_error: false,
        },
        Entry::ToolResult {
            tool_call_id: "h2".into(),
            name: "bash".into(),
            content: "failed".into(),
            is_error: true,
        },
        Entry::ToolResult {
            tool_call_id: "h3".into(),
            name: "bash".into(),
            content: "Command aborted".into(),
            is_error: true,
        },
    ];
    let built = build_transcript_expanded_tools(&entries, 140, true, &HashMap::new(), false);
    let has_segment = |needle: &str, text: &str, style: &str| {
        built.lines.iter().any(|line| {
            line.plain_text().contains(needle)
                && line
                    .segments
                    .iter()
                    .any(|(segment, segment_style)| segment == text && segment_style == style)
        })
    };
    assert!(has_segment("✓ bash", "✓", GREEN));
    assert!(has_segment("✗ bash", "✗", LIGHT_RED));
    assert!(has_segment("⊘ bash", "⊘", LIGHT_ORANGE));
    let call_color = |command: &str| {
        built
            .lines
            .iter()
            .find(|line| {
                line.plain_text().contains("[called]") && line.plain_text().contains(command)
            })
            .unwrap_or_else(|| panic!("missing historical call {command}"))
            .segments
            .first()
            .map(|(_, style)| style.clone())
            .unwrap()
    };
    assert_eq!(call_color("echo ok"), GREEN);
    assert_eq!(call_color("false"), LIGHT_RED);
    assert_eq!(call_color("sleep"), LIGHT_ORANGE);
}
#[test]
fn cancelled_thinking_uses_light_orange_and_cancelled_label() {
    let entries = vec![
        Entry::User {
            text: "think".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking("partial thought")],
            stop_reason: StopReason::Aborted,
            error_message: Some("Request was aborted".into()),
            streaming: false,
            tokens: 0,
        },
    ];
    let mut thinking_overrides = HashMap::new();
    thinking_overrides.insert(0usize, true);
    let built = build_transcript_with_tool_overrides(
        &entries,
        120,
        true,
        &HashMap::new(),
        &HashMap::new(),
        &thinking_overrides,
        false,
    );
    let summary = built
        .lines
        .iter()
        .find(|line| line.plain_text().contains("Thinking [cancelled]"))
        .expect("cancelled thinking summary");
    assert!(
        summary
            .segments
            .iter()
            .any(|(segment, style)| segment.contains("Thinking [cancelled]")
                && style == LIGHT_ORANGE),
        "{:?}",
        summary.segments
    );
    let body = built
        .lines
        .iter()
        .find(|line| line.plain_text().contains("partial thought"))
        .expect("cancelled thinking body");
    assert!(
        body.segments.iter().all(|(_, style)| style == LIGHT_ORANGE),
        "{:?}",
        body.segments
    );
}
#[test]
fn thinking_dot_appears_only_on_first_line_with_aligned_continuations() {
    let entries = vec![
        Entry::User {
            text: "think".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::thinking(
                "abcdefghijklmnopqrstuvwxyz\nsecond line",
            )],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let mut thinking_overrides = HashMap::new();
    thinking_overrides.insert(0usize, true);
    let built = build_transcript_with_tool_overrides(
        &entries,
        24,
        true,
        &HashMap::new(),
        &HashMap::new(),
        &thinking_overrides,
        false,
    );
    let body: Vec<&RenderedLine> = built
        .lines
        .iter()
        .filter(|line| {
            let text = line.plain_text();
            text.contains("abcdefghijklmnop")
                || text.contains("qrstuvwxyz")
                || text.contains("second line")
        })
        .collect();
    assert_eq!(body.len(), 3, "{body:?}");
    assert_eq!(body[0].plain_text().trim_end(), "      · abcdefghijklmnop");
    assert_eq!(body[1].plain_text().trim_end(), "        qrstuvwxyz");
    assert_eq!(body[2].plain_text().trim_end(), "        second line");
    assert!(
        body.iter()
            .all(|line| line.copy_prefix_width == display_width(NESTED_THINKING_PREFIX))
    );
    assert_eq!(
        built
            .lines
            .iter()
            .filter(|line| line.plain_text().starts_with("      · "))
            .count(),
        1
    );
}
#[test]
fn unfinished_tool_call_detection_uses_completed_result_ids() {
    let blocks = vec![ContentBlock::tool_call(
        "call-1",
        "bash",
        serde_json::json!({"command": "echo hi"}),
    )];
    let mut completed = BTreeSet::new();
    assert!(has_unfinished_tool_call(&blocks, &completed));
    completed.insert("call-1".to_string());
    assert!(!has_unfinished_tool_call(&blocks, &completed));
}
#[test]
fn waiting_for_model_does_not_duplicate_calling_command_after_restore() {
    let completed_turn_entries = vec![
        Entry::User {
            text: "run".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c1",
                "bash",
                serde_json::json!({"command": "echo hi"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
        Entry::ToolResult {
            tool_call_id: "c1".into(),
            name: "bash".into(),
            content: "hi".into(),
            is_error: false,
        },
    ];
    let built = build_transcript_with_tool_overrides(
        &completed_turn_entries,
        120,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        true,
    );
    let text: String = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(built.activity_status, Some(ActivityKind::WaitingForModel));
    assert!(!text.contains("Waiting for model"));
    assert!(!text.contains("Calling command"));

    // Even if a streaming assistant tool call overlaps a finished tool
    // result, the current assistant status wins and only one status shows.
    let overlapping_entries = vec![
        Entry::User {
            text: "run".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::tool_call(
                "c1",
                "bash",
                serde_json::json!({"command": "echo hi"}),
            )],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: true,
            tokens: 5,
        },
        Entry::ToolResult {
            tool_call_id: "c1".into(),
            name: "bash".into(),
            content: "hi".into(),
            is_error: false,
        },
    ];
    let built = build_transcript_with_tool_overrides(
        &overlapping_entries,
        120,
        false,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        true,
    );
    let text: String = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(built.activity_status, Some(ActivityKind::CallingCommand));
    assert!(!text.contains("Calling command"));
    assert!(!text.contains("Waiting for model"));
}
#[test]
fn compaction_shows_status_in_transcript_with_spinner_and_blocks_send() {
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
        session_id: "s-compact".into(),
        revision: 0,
        items: vec![dipi_client::view_model::ViewItem {
            id: "m:1".into(),
            version: 1,
            kind: ViewItemKind::User {
                text: "old prompt".into(),
                image_count: 0,
                client_op_id: None,
            },
        }],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s-compact".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    });
    let mut server = SessionViewModel::new("s-compact");
    let (ops, effects) = server.record_event(&SessionEvent::CompactionStart {
        reason: "manual".into(),
    });
    server.revision = 1;
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-compact".into(),
        base_revision: 0,
        revision: 1,
        ops,
        effects,
    });
    assert!(app.is_compacting());
    assert!(app.notifications.is_empty());
    app.animation_frame = 0;
    let mut out = String::new();
    app.render(&mut out);
    let first_frame = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(first_frame.contains("⠋   Compacting ..."), "{first_frame}");
    assert!(!app.transcript_dirty, "spinner must not rebuild transcript");
    app.animation_frame = SIDEBAR_SPINNER_TICK_FRAMES;
    app.render(&mut out);
    let next_frame = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(next_frame.contains("⠙   Compacting ..."), "{next_frame}");
    assert!(!app.transcript_dirty, "spinner must animate from cache");

    // Typing still works, but Enter/Ctrl+E keep the draft instead of sending.
    app.editor.set_text("draft");
    app.handle_key(Key::Char('!'));
    assert_eq!(app.editor.text(), "draft!");
    app.handle_key(Key::Enter);
    assert_eq!(app.editor.text(), "draft!");
    app.handle_key(Key::CtrlE);
    assert_eq!(app.editor.text(), "draft!");
    assert!(app.notifications.is_empty());
    assert!(!app.entries.iter().any(|entry| matches!(
        entry,
        Entry::User { text, .. } if text == "draft!"
    )));

    // Completing compaction replaces the running line with the completion
    // header followed immediately by the full compacted summary.
    let (ops, effects) = server.record_event(&SessionEvent::CompactionEnd {
        reason: "manual".into(),
        result: Some(dipi_core::compaction::CompactionResult {
            summary: "## Goal\nShip the compaction status UI".into(),
            first_kept_entry_id: "e1".into(),
            tokens_before: 12_000,
            estimated_tokens_after: Some(900),
            usage: None,
            details: None,
            context_messages: vec![AgentMessage::CompactionSummary(
                dipi_ai::types::CompactionSummaryMessage {
                    summary: "## Goal\nShip the compaction status UI".into(),
                    tokens_before: 12_000,
                    timestamp: 1,
                },
            )],
        }),
        aborted: false,
        will_retry: false,
        error_message: None,
    });
    server.revision = 2;
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-compact".into(),
        base_revision: 1,
        revision: 2,
        ops,
        effects,
    });
    assert!(!app.is_compacting());
    assert!(app.notifications.is_empty());
    app.render(&mut out);
    let done_frame = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!done_frame.contains("Compacting ..."), "{done_frame}");
    let header_pos = done_frame
        .find("Compaction complete: 12k → ~900 tokens")
        .unwrap_or_else(|| panic!("completion header not found:\n{done_frame}"));
    let summary_pos = done_frame
        .find("Ship the compaction status UI")
        .unwrap_or_else(|| panic!("full compaction summary not found:\n{done_frame}"));
    assert!(header_pos < summary_pos, "{done_frame}");
}
#[test]
fn compaction_failure_is_appended_once_and_not_pinned_at_bottom() {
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
        session_id: "s-fail".into(),
        revision: 0,
        items: vec![dipi_client::view_model::ViewItem {
            id: "m:1".into(),
            version: 1,
            kind: ViewItemKind::User {
                text: "hi".into(),
                image_count: 0,
                client_op_id: None,
            },
        }],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s-fail".into(),
            cwd: "/tmp".into(),
            ..Default::default()
        },
    });
    let mut server = SessionViewModel::new("s-fail");
    let (ops, effects) = server.record_event(&SessionEvent::CompactionStart {
        reason: "manual".into(),
    });
    server.revision = 1;
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-fail".into(),
        base_revision: 0,
        revision: 1,
        ops,
        effects,
    });
    let (ops, effects) = server.record_event(&SessionEvent::CompactionEnd {
        reason: "manual".into(),
        result: None,
        aborted: false,
        will_retry: false,
        error_message: Some("Compaction failed: Nothing to compact (session too small)".into()),
    });
    server.revision = 2;
    app.apply_view_patch(dipi_client::view_model::SessionPatch {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-fail".into(),
        base_revision: 1,
        revision: 2,
        ops,
        effects,
    });
    assert!(!app.is_compacting());
    assert!(app.notifications.is_empty());
    assert!(app.entries.iter().any(|entry| matches!(
        entry,
        Entry::CompactionFailure { message, cancelled: false }
            if message.contains("Nothing to compact")
    )));
    app.render(&mut String::new());
    let failed_frame = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        failed_frame.contains("✗   Compaction failed: Nothing to compact"),
        "{failed_frame}"
    );
    assert!(!failed_frame.contains("Compacting ..."), "{failed_frame}");

    // New output appears below the one-shot failure entry instead of the
    // failure staying pinned at the bottom of the transcript.
    app.entries.push(Entry::Assistant {
        blocks: vec![ContentBlock::text("next reply")],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 1,
    });
    app.transcript_dirty = true;
    app.render(&mut String::new());
    let later_frame = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    let fail_pos = later_frame.find("Nothing to compact").unwrap();
    let reply_pos = later_frame.find("next reply").unwrap();
    assert!(fail_pos < reply_pos, "{later_frame}");

    // A snapshot that merely carries the persisted error status must not
    // render the old failure line at the bottom again.
    app.apply_view_snapshot(SessionSnapshot {
        protocol_version: dipi_client::view_model::VIEW_PROTOCOL_VERSION,
        session_id: "s-fail".into(),
        revision: 3,
        items: vec![dipi_client::view_model::ViewItem {
            id: "m:1".into(),
            version: 1,
            kind: ViewItemKind::User {
                text: "hi".into(),
                image_count: 0,
                client_op_id: None,
            },
        }],
        meta: dipi_client::view_model::ViewMeta {
            session_id: "s-fail".into(),
            cwd: "/tmp".into(),
            compaction: Some(CompactionStatus {
                id: "c1".into(),
                reason: "manual".into(),
                status: "error".into(),
                tokens_before: None,
                tokens_after: None,
                error_message: Some("Compaction failed: Nothing to compact".into()),
            }),
            ..Default::default()
        },
    });
    app.render(&mut String::new());
    let snapshot_frame = app
        .prev_frame
        .iter()
        .map(|line| strip_ansi_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !snapshot_frame.contains("Nothing to compact"),
        "{snapshot_frame}"
    );
}
