use crate::app::TuiApp;
use dipi_client::backend::SessionBackend;
use serde_json::json;
use std::path::PathBuf;

#[test]
fn stale_session_slash_responses_do_not_mutate_new_session_ui() {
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
    app.current_session_id = "session-new".into();
    app.current_model_label = "mock/new-model".into();
    app.current_thinking = "low".into();
    app.bg_session
        .insert("slash_set_model#1".into(), "session-old".into());
    app.handle_rpc_result(
        "slash_set_model#1",
        Ok(json!({"provider": "mock", "id": "old-model", "name": "Old"})),
    );
    assert_eq!(app.current_model_label, "mock/new-model");
    app.bg_session
        .insert("slash_set_thinking#2".into(), "session-old".into());
    app.bg_context
        .insert("slash_set_thinking#2".into(), "high".into());
    app.handle_rpc_result("slash_set_thinking#2", Ok(json!({"level": "high"})));
    assert_eq!(app.current_thinking, "low");
    // Matching-session responses still apply.
    app.bg_session
        .insert("slash_set_model#3".into(), "session-new".into());
    app.handle_rpc_result(
        "slash_set_model#3",
        Ok(json!({"provider": "mock", "id": "new-model", "name": "New"})),
    );
    assert_eq!(app.current_model_label, "New");
}
