use super::prelude::*;

pub(crate) fn build_transcript_expanded_tools(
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
pub(crate) fn footer_content(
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
pub(crate) fn golden_fixture_path(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}
pub(crate) fn assert_golden(name: &str, actual: &str) {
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
pub(crate) fn process_rss_bytes() -> Option<u64> {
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
pub(crate) fn long_session_entries(count: usize) -> Vec<Entry> {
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
