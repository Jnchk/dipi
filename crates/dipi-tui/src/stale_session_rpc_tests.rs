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

#[test]
fn stale_prompt_failure_does_not_mutate_new_session_ui() {
    use crate::transcript::Entry;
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
    app.editor.set_text("new session draft");
    app.entries.push(Entry::User {
        text: "old prompt".into(),
        image_count: 0,
    });
    app.streaming = true;
    app.bg_session
        .insert("prompt#1".into(), "session-old".into());
    app.bg_context.insert(
        "prompt#1".into(),
        json!({"op_id": "op-old", "text": "old prompt", "delivery": "normal"}).to_string(),
    );
    app.handle_rpc_result("prompt#1", Err("target closed".into()));
    assert_eq!(app.editor.text(), "new session draft");
    assert!(app.streaming);
    assert!(matches!(
        app.entries.as_slice(),
        [Entry::User { text, .. }] if text == "old prompt"
    ));
}

#[test]
fn stale_async_attachment_restores_to_originating_session_draft_only() {
    use dipi_client::presentation::attachments::{LoadedAttachment, PendingImage};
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
    app.current_session_id = "session-old".into();
    app.editor.set_text("old draft");
    let old_key = app.current_session_key();
    app.save_current_session_draft();
    app.current_session_id = "session-new".into();
    app.editor.set_text("new draft");
    app.pending_images.clear();
    app.apply_attachment_result_for_session(
        &old_key,
        Ok(LoadedAttachment::Image(PendingImage {
            name: "late.png".into(),
            mime_type: "image/png".into(),
            data: "QUJD".into(),
            size: 3,
        })),
    );
    assert!(app.pending_images.is_empty());
    assert_eq!(app.editor.text(), "new draft");
    app.current_session_id = "session-old".into();
    app.restore_current_session_draft();
    assert_eq!(app.pending_images.len(), 1);
    assert_eq!(app.pending_images[0].name, "late.png");
    assert_eq!(app.editor.text(), "old draft");
}
