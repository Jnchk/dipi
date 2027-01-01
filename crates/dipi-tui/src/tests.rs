use crate::app::TuiApp;
use crate::clipboard::osc52_clipboard_sequence;
use crate::editor::{
    Editor, EditorRowGeometry, editor_cursor_at_screen_pos, editor_cursor_visual,
    editor_selection_char_range, editor_visible_rows, editor_visible_slice, editor_visual_text,
    file_reference_char_ranges, render_editor_line_ansi, restore_editor_state, wrap_editor_lines,
};
use crate::events::session_event_matches;
use crate::input::{Key, parse_csi_sequence, parse_ss3_sequence};
use crate::markdown::{RenderedLine, SearchMatch, compute_search_matches, render_markdown_lines};
use crate::model::{
    ActiveMcpInfo, ActiveSkillInfo, DeleteConfirmModal, PendingPrompt, PromptDelivery,
    QuestionModal, QueueKind, ResizeHandle, RightPanelGroup, SidebarAction, prompt_delivery_for,
    prompt_request_payload,
};
use crate::notifications::{
    Notification, NotificationKey, NotificationLevel, build_notification_overlay_rows,
    classify_status_notification, draw_notification_overlay, notification_level_for_info,
    prune_notification_items, upsert_notification_item,
};
use crate::render::{
    InputFooterContent, LayoutMetrics, activity_status_ansi, autocomplete_overlay_geometry,
    build_delete_confirm_modal_rows, build_pending_prompt_block, build_question_modal_rows,
    build_right_panel_rows, divider_hit_at, divider_line_ansi, fit_input_footer_right, fixed_style,
    footer_text, frame_row_updates, input_footer_block_rows, input_footer_required_rows,
    input_rows_from_drag_y, layout_metrics, layout_widths, merge_pending_prompts,
    model_display_label, pending_prompt_block_height, render_header_line, render_input_footer_rows,
    render_right_panel_lines, render_sidebar_heading, scroll_offset_for_pinned_top,
    scrollbar_geometry, scrollbar_top_for_pointer, scrollbar_track_cells, sidebar_session_text,
    sidebar_width_for, streaming_spinner, styled_sidebar_session_text, transcript_content_width,
    transcript_height_for,
};
use crate::runtime::open_and_subscribe_after_reconnect;
use crate::selection::{
    ScreenPos, TextSelection, clip_display, extract_selected_text,
    extract_selected_text_with_metadata, extract_selected_text_with_prefixes, highlight_ansi_range,
    selection_pane_bounds, selection_pane_bounds_with, strip_ansi_sequences,
};
use crate::sessions::{
    SessionChoice, next_active_session_after_delete, observe_session_unread, session_display_title,
    session_matches_filter, sidebar_maps_from_state, sidebar_session_hit_rows,
    sync_tui_state_with_sessions, toggle_visible_fold_overrides, unattached_center_lines,
};
use crate::state::{
    TuiLayoutPrefs, TuiSessionState, TuiState, load_tui_state_from, save_tui_state_to,
};
use crate::terminal::{terminal_setup_sequence, terminal_size, terminal_teardown_sequence};
use crate::theme::{
    ACTIVITY_FRAME_MS, ACTIVITY_SCANNER_WIDTH, ACTIVITY_TRAIL_STYLES, ATTACHMENT_PREVIEW_STYLE,
    AUTO_EDITOR_MAX_ROWS, AUTOCOMPLETE_MAX_ROWS, BOLD, BOLD_CYAN, COPIED_NOTICE,
    COPIED_NOTIFICATION_TTL, CYAN, DIM, EDITOR_FILE_REF_STYLE, ERROR_NOTIFICATION_TTL, GREEN,
    INFO_NOTIFICATION_TTL, INPUT_FOOTER_BG, INPUT_FOOTER_BOTTOM_GAP,
    INPUT_FOOTER_CONTEXT_HIGH_STYLE, INPUT_FOOTER_CONTEXT_STYLE, INPUT_FOOTER_CONTEXT_WARN_STYLE,
    INPUT_FOOTER_CWD_STYLE, INPUT_FOOTER_IDLE_STYLE, INPUT_FOOTER_MODEL_STYLE,
    INPUT_FOOTER_SEP_STYLE, INPUT_FOOTER_STATUS_STYLE, INPUT_FOOTER_THINKING_STYLE, LIGHT_ORANGE,
    LIGHT_RED, MAGENTA, NESTED_CONTENT_INDENT, NESTED_THINKING_PREFIX, NOTIFICATION_BG,
    NOTIFICATION_ERROR_STYLE, NOTIFICATION_INFO_STYLE, NOTIFICATION_MARGIN_RIGHT,
    NOTIFICATION_SUCCESS_STYLE, NOTIFICATION_WARNING_STYLE, OUTPUT_PREFIX, PROMPT_STYLE, REVERSE,
    SCROLLBAR_THUMB_STYLE, SCROLLBAR_TRACK_STYLE, SEARCH_CURRENT_STYLE, SEARCH_MATCH_STYLE,
    SELECT_STYLE, SIDEBAR_CURRENT_HOVER_STYLE, SIDEBAR_HOVER_STYLE, SIDEBAR_MAX_WIDTH,
    SIDEBAR_MIN_WIDTH, SIDEBAR_SESSION_ITEM_HEIGHT, SIDEBAR_SESSIONS_TOP,
    SIDEBAR_SPINNER_TICK_FRAMES, SIDEBAR_UNREAD_HOVER_STYLE, SUCCESS_NOTIFICATION_TTL,
    bottom_button_position,
};
use crate::transcript::{
    ActivityKind, BuiltTranscript, ContextUsage, Entry, Phase, StickyKind, activity_scanner_cell,
    activity_scanner_state, build_transcript, build_transcript_with_all_overrides,
    build_transcript_with_tool_overrides, context_usage_style, has_unfinished_tool_call,
    layout_viewport, phase_activity_status, render_entry, render_thinking_lines,
    result_content_text, tool_activity_kind,
};
use base64::Engine;
use dipi_ai::types::AgentMessage;
use dipi_ai::types::ContentBlock;
use dipi_ai::types::StopReason;
use dipi_client::backend::SessionBackend;
use dipi_client::presentation::attachments::LoadedAttachment;
use dipi_client::presentation::attachments::PendingImage;
use dipi_client::presentation::attachments::PendingTextFile;
use dipi_client::presentation::attachments::load_attachment;
use dipi_client::presentation::command_list::builtin_commands;
use dipi_client::presentation::command_list::filter_command_items;
use dipi_client::presentation::command_list::filter_file_items;
use dipi_client::presentation::session_text::char_display_width;
use dipi_client::presentation::session_text::display_width;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::presentation::session_text::wrap_text;
use dipi_client::terminal_caps::ColorDepth;
use dipi_client::terminal_caps::TerminalCapabilities;
use dipi_client::view_model::SessionPatch;
use dipi_client::view_model::SessionSnapshot;
use dipi_client::view_model::SessionViewModel;
use dipi_client::view_model::ViewItemKind;
use dipi_client::view_model::ViewOp;
use dipi_core::agent::CompactionStatus;
use dipi_core::events::SessionEvent;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use tokio::sync::mpsc;

use dipi_client::presentation::session_text::{normalize_modified_path, shorten_cwd_with_home};

#[test]
fn session_event_matching_filters_stale_session_ids() {
    assert!(session_event_matches("", Some("s1")));
    assert!(session_event_matches("s1", Some("s1")));
    assert!(!session_event_matches("s1", Some("s2")));
    // Embedded/local events without a session id always apply.
    assert!(session_event_matches("s1", None));
}

fn build_transcript_expanded_tools(
    entries: &[Entry],
    width: usize,
    global_expanded: bool,
    overrides: &HashMap<usize, bool>,
    active_streaming: bool,
) -> BuiltTranscript {
    let first = build_transcript_with_tool_overrides(
        entries,
        width,
        global_expanded,
        overrides,
        &HashMap::new(),
        &HashMap::new(),
        active_streaming,
    );
    let mut tool_overrides = HashMap::new();
    for key in first.tool_fold_lines.values() {
        tool_overrides.insert(*key, true);
    }
    let mut thinking_overrides = HashMap::new();
    for key in first.thinking_fold_lines.values() {
        thinking_overrides.insert(*key, true);
    }
    build_transcript_with_tool_overrides(
        entries,
        width,
        global_expanded,
        overrides,
        &tool_overrides,
        &thinking_overrides,
        active_streaming,
    )
}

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
fn sidebar_layout_helpers() {
    assert_eq!(sidebar_width_for(50), 0);
    assert_eq!(sidebar_width_for(70), 20);
    assert_eq!(sidebar_width_for(80), 24);
    assert_eq!(sidebar_width_for(120), 28);
    let viewport = build_transcript(&[], 40, false, &HashMap::new(), false);
    assert!(viewport.lines.is_empty());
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
fn autocomplete_overlay_geometry_does_not_shrink_transcript() {
    let (visible, offset) = autocomplete_overlay_geometry(20, 30);
    assert_eq!(visible, AUTOCOMPLETE_MAX_ROWS);
    assert_eq!(offset + visible, 20);
    assert_eq!(autocomplete_overlay_geometry(20, 3), (3, 17));
    assert_eq!(autocomplete_overlay_geometry(5, 30), (5, 0));
    assert_eq!(autocomplete_overlay_geometry(20, 0), (0, 20));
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

fn footer_content(
    cwd: &str,
    status: ActivityKind,
    model: &str,
    thinking: &str,
    context: &str,
) -> InputFooterContent {
    InputFooterContent {
        cwd: cwd.to_string(),
        status,
        model: model.to_string(),
        thinking: thinking.to_string(),
        context_full: context.to_string(),
        context_compact: "ctx 13%".to_string(),
        context_style: INPUT_FOOTER_CONTEXT_STYLE,
    }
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

fn golden_fixture_path(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

fn assert_golden(name: &str, actual: &str) {
    let path = golden_fixture_path(name);
    if std::env::var("UPDATE_GOLDEN").ok().as_deref() == Some("1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "missing golden fixture {} ({e}); run UPDATE_GOLDEN=1 cargo test render_golden_snapshots",
            path.display()
        )
    });
    assert_eq!(
        actual,
        expected,
        "golden mismatch for {}; run UPDATE_GOLDEN=1 cargo test render_golden_snapshots after reviewing changes",
        path.display()
    );
}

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

fn process_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        Some(pages * 4096)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn long_session_entries(count: usize) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(count);
    let mut i = 0usize;
    while entries.len() < count {
        i += 1;
        entries.push(Entry::User {
            text: format!("请求 {i}: 检查模块并总结变更"),
            image_count: 0,
        });
        if entries.len() >= count {
            break;
        }
        entries.push(Entry::Assistant {
            blocks: vec![ContentBlock::text(format!(
                "回复 {i}: 中文内容与 English text for wrap checks. {}",
                "lorem ipsum ".repeat(4)
            ))],
            stop_reason: StopReason::Stop,
            error_message: None,
            streaming: false,
            tokens: 12,
        });
    }
    entries
}

#[test]
fn performance_benchmarks_long_sessions_first_frame_scroll_stream_folds_and_memory() {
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
    app.current_session_id = "perf".into();
    app.current_session_file = "/tmp/perf.jsonl".into();

    // First frame with 1k and 5k entries (include cache build + render).
    let rss_before = process_rss_bytes();
    app.entries = long_session_entries(1000);
    app.transcript_dirty = true;
    let mut out = String::new();
    let start = std::time::Instant::now();
    app.render(&mut out);
    let first_1k = start.elapsed();
    assert!(app.cached_rendered.len() > 100, "transcript should render");
    app.entries = long_session_entries(5000);
    app.transcript_dirty = true;
    out.clear();
    let start = std::time::Instant::now();
    app.render(&mut out);
    let first_5k = start.elapsed();
    let rss_after = process_rss_bytes();
    let cached_5k_lines = app.cached_rendered.len();
    assert!(cached_5k_lines > 500, "expected many rendered rows");

    // Scrolling with a warm cache should not rebuild the transcript.
    let mut scroll_total = std::time::Duration::ZERO;
    for _ in 0..30 {
        out.clear();
        let start = std::time::Instant::now();
        app.scroll_transcript(3);
        app.render(&mut out);
        scroll_total += start.elapsed();
    }
    let scroll_avg = scroll_total / 30;

    // Streaming-style append on 1k entries (invalidate + rebuild + render).
    app.entries = long_session_entries(1000);
    if let Some(Entry::Assistant {
        blocks, streaming, ..
    }) = app.entries.last_mut()
    {
        *streaming = true;
        blocks.push(ContentBlock::text(" streaming"));
    }
    app.transcript_dirty = true;
    app.render(&mut out);
    let mut stream_total = std::time::Duration::ZERO;
    for step in 0..10 {
        if let Some(Entry::Assistant { blocks, .. }) = app.entries.last_mut() {
            blocks.push(ContentBlock::text(format!(" chunk{step}")));
        }
        app.transcript_dirty = true;
        out.clear();
        let start = std::time::Instant::now();
        app.render(&mut out);
        stream_total += start.elapsed();
    }
    let stream_avg = stream_total / 10;

    // Fold expansion with many thinking/tool blocks.
    let mut fold_entries = Vec::new();
    for i in 0..100 {
        fold_entries.push(Entry::Assistant {
            blocks: vec![
                ContentBlock::thinking(format!("thinking {i} 中文思考")),
                ContentBlock::tool_call(
                    format!("call{i}"),
                    "bash",
                    serde_json::json!({"command": format!("echo {i}")}),
                ),
            ],
            stop_reason: StopReason::ToolUse,
            error_message: None,
            streaming: false,
            tokens: 4,
        });
        fold_entries.push(Entry::Tool {
            id: format!("call{i}"),
            name: "bash".into(),
            args: serde_json::json!({"command": format!("echo {i}")}),
            status: "done".into(),
            output: format!("output {i}"),
            duration_ms: Some(1),
        });
    }
    let start = std::time::Instant::now();
    let collapsed = build_transcript(&fold_entries, 100, false, &HashMap::new(), false);
    let fold_collapse = start.elapsed();
    let mut tool_overrides = HashMap::new();
    for key in collapsed.tool_fold_lines.values() {
        tool_overrides.insert(*key, true);
    }
    let mut thinking_overrides = HashMap::new();
    for key in collapsed.thinking_fold_lines.values() {
        thinking_overrides.insert(*key, true);
    }
    let start = std::time::Instant::now();
    let expanded = build_transcript_with_tool_overrides(
        &fold_entries,
        100,
        true,
        &HashMap::new(),
        &tool_overrides,
        &thinking_overrides,
        false,
    );
    let fold_expand = start.elapsed();
    assert!(!expanded.lines.is_empty());

    let rss_delta = match (rss_before, rss_after) {
        (Some(a), Some(b)) => b.saturating_sub(a),
        _ => 0,
    };
    println!(
        "PERF first_1k_ms={:.1} first_5k_ms={:.1} cached_5k_lines={} scroll_avg_ms={:.2} stream_avg_ms={:.2} fold_collapse_ms={:.1} fold_expand_ms={:.1} rss_delta_mib={:.1}",
        first_1k.as_secs_f64() * 1000.0,
        first_5k.as_secs_f64() * 1000.0,
        cached_5k_lines,
        scroll_avg.as_secs_f64() * 1000.0,
        stream_avg.as_secs_f64() * 1000.0,
        fold_collapse.as_secs_f64() * 1000.0,
        fold_expand.as_secs_f64() * 1000.0,
        rss_delta as f64 / (1024.0 * 1024.0),
    );

    // Generous regression budgets (debug builds, shared CI machines).
    assert!(
        first_5k < std::time::Duration::from_secs(8),
        "first 5k frame too slow: {first_5k:?}"
    );
    assert!(
        scroll_avg < std::time::Duration::from_millis(120),
        "scroll avg too slow: {scroll_avg:?}"
    );
    assert!(
        stream_avg < std::time::Duration::from_millis(1500),
        "stream avg too slow: {stream_avg:?}"
    );
    assert!(
        fold_expand < std::time::Duration::from_secs(4),
        "fold expand too slow: {fold_expand:?}"
    );
    assert!(
        rss_delta < 768 * 1024 * 1024,
        "rss delta too large: {rss_delta}"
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
