use super::common::*;
use super::prelude::*;

#[test]
fn render_golden_snapshots_markdown_folds_and_status_lines() {
    // 1. Markdown: headings, emphasis, lists, aligned table with CJK/emoji,
    // fenced code, link fallback at a fixed narrow width.
    let markdown = "# 标题\n\n段落 **粗体** 与 *斜体*，中文宽度测试：你好世界。\n\n- 项目一\n- 项目二\n\n| 名称 | 值 | 备注 |\n|:---|---:|:---:|\n| 中文 | 123 | 😀 emoji |\n| longer cell | 7 | 换行测试内容 |\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n\n[链接](https://example.com)";
    let entries = vec![Entry::Assistant {
        blocks: vec![ContentBlock::text(markdown)],
        stop_reason: StopReason::Stop,
        error_message: None,
        streaming: false,
        tokens: 0,
    }];
    let width = 36;
    let built = build_transcript(&entries, width, false, &HashMap::new(), false);
    for line in &built.lines {
        let text = line.plain_text();
        if !text.is_empty() {
            assert!(
                display_width(&text) <= width,
                "markdown line exceeds width {width}: {text:?} ({})",
                display_width(&text)
            );
        }
    }
    let markdown_plain: String = built
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert_golden("markdown_table_cjk.txt", &markdown_plain);

    // 2. Fold summaries collapsed vs expanded (thinking/command/MCP with CJK).
    let fold_entries = vec![
        Entry::User {
            text: "请检查项目".into(),
            image_count: 0,
        },
        Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking("先思考\n第二行中文思路"),
                ContentBlock::tool_call("t1", "bash", serde_json::json!({"command": "echo 你好"})),
                ContentBlock::tool_call("t2", "mcp__srv__ping", serde_json::json!({"q": "中文"})),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 12,
        },
        Entry::Tool {
            id: "t1".into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "echo 你好"}),
            status: "done".into(),
            output: "你好世界 输出".into(),
            duration_ms: Some(2),
        },
        Entry::Tool {
            id: "t2".into(),
            name: "mcp__srv__ping".into(),
            args: serde_json::json!({"q": "中文"}),
            status: "done".into(),
            output: "MCP 中文结果".into(),
            duration_ms: Some(3),
        },
        Entry::Assistant {
            blocks: vec![ContentBlock::text("完成 ✓")],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 5,
        },
    ];
    let fold_width = 40;
    let collapsed = build_transcript(&fold_entries, fold_width, false, &HashMap::new(), false);
    let collapsed_plain: String = collapsed
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert_golden("folds_collapsed.txt", &collapsed_plain);
    let expanded =
        build_transcript_expanded_tools(&fold_entries, fold_width, true, &HashMap::new(), false);
    let expanded_plain: String = expanded
        .lines
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    for line in &expanded.lines {
        let text = line.plain_text();
        if !text.is_empty() {
            assert!(display_width(&text) <= fold_width, "{text:?}");
        }
    }
    assert_golden("folds_expanded.txt", &expanded_plain);

    // 3. Input footer / activity status lines at wide and narrow widths.
    let footer = InputFooterContent {
        cwd: "~/项目/dipi-tui".into(),
        status: ActivityKind::WaitingForModel,
        model: "DeepSeek V4.1 Flash".into(),
        thinking: "high".into(),
        context_full: "ctx 42% 54.2k/128k".into(),
        context_compact: "ctx 42%".into(),
        context_style: INPUT_FOOTER_CONTEXT_STYLE,
    };
    let wide_rows = render_input_footer_rows(&footer, 0, 80);
    let narrow_rows = render_input_footer_rows(&footer, 0, 34);
    for (rows, width) in [(&wide_rows, 80usize), (&narrow_rows, 34usize)] {
        for row in rows {
            let plain = strip_ansi_sequences(row);
            assert_eq!(display_width(&plain), width, "{plain:?}");
        }
    }
    let status_plain = format!(
        "wide(80):\n{}\nnarrow(34):\n{}\n",
        wide_rows
            .iter()
            .map(|row| strip_ansi_sequences(row))
            .collect::<Vec<_>>()
            .join("\n"),
        narrow_rows
            .iter()
            .map(|row| strip_ansi_sequences(row))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_golden("status_footer_cjk.txt", &status_plain);
}
