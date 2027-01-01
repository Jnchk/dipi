use super::common::*;
use super::prelude::*;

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
