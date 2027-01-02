use super::*;
use dipi_ai::types::{AgentMessage, AssistantMessage, ContentBlock, UserMessage, now_ms};
use std::path::Path;

#[test]
fn session_roundtrip_and_context_edit() {
    let dir = std::env::temp_dir().join(format!(
        "dipi-session-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let agent_dir = dir.join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let cwd = dir.join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("test-session"), None).unwrap();
    let user = AgentMessage::User(UserMessage::text("hello"));
    let user_entry = mgr.append_message(&user).unwrap();
    let mut assistant = AssistantMessage::empty(&dipi_ai::models::builtin_models()[0]);
    assistant.content.push(ContentBlock::text("hi"));
    assistant.stop_reason = dipi_ai::StopReason::Stop;
    mgr.append_message(&AgentMessage::Assistant(assistant))
        .unwrap();
    let path = mgr.path_string().unwrap();
    assert!(Path::new(&path).exists());
    // context edit omits user message
    mgr.append_raw(
        "context_edit",
        serde_json::Map::from_iter([
            ("targetId".to_string(), serde_json::json!(user_entry.id)),
            ("replacement".to_string(), serde_json::Value::Null),
        ]),
    )
    .unwrap();
    let ctx = mgr.build_session_context(None);
    assert!(!ctx.messages.iter().any(|m| m.role() == "user"));
    let loaded = SessionManager::open(Path::new(&path), &agent_dir, None, false).unwrap();
    assert_eq!(loaded.get_session_name(), None);
    let loaded_ctx = loaded.build_session_context(None);
    assert_eq!(loaded_ctx.messages.len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn shared_context_edit_projection_matches_projected_context() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, false, Some("edit-shared"), None).unwrap();
    let user_entry = mgr
        .append_message(&AgentMessage::User(UserMessage::text("original")))
        .unwrap();
    let edit_entry = mgr
        .append_raw(
            "context_edit",
            serde_json::Map::from_iter([
                ("targetId".to_string(), serde_json::json!(user_entry.id)),
                (
                    "replacement".to_string(),
                    serde_json::json!({"content": "edited"}),
                ),
            ]),
        )
        .unwrap();
    let direct = crate::project_entry_messages(&user_entry, Some(&edit_entry));
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].role(), "user");
    let ctx = mgr.build_session_context(None);
    assert_eq!(ctx.messages.len(), 1);
    assert_eq!(ctx.messages[0].role(), "user");
    let text = |message: &AgentMessage| match message {
        AgentMessage::User(u) => u.content.text(),
        other => other.role().to_string(),
    };
    assert_eq!(text(&ctx.messages[0]), "edited");
    assert_eq!(text(&direct[0]), "edited");
}

#[test]
fn fast_token_estimate_honors_context_edits() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, false, Some("fast-edit"), None).unwrap();
    let big = "x".repeat(4000);
    let user_entry = mgr
        .append_message(&AgentMessage::User(UserMessage::text(big.clone())))
        .unwrap();
    let before = mgr.estimate_context_tokens_fast();
    assert!(before > 500, "{before}");
    mgr.append_raw(
        "context_edit",
        serde_json::Map::from_iter([
            ("targetId".to_string(), serde_json::json!(user_entry.id)),
            ("replacement".to_string(), serde_json::Value::Null),
        ]),
    )
    .unwrap();
    assert_eq!(mgr.build_session_context(None).messages.len(), 0);
    assert_eq!(mgr.estimate_context_tokens_fast(), 0);

    mgr.append_raw(
        "context_edit",
        serde_json::Map::from_iter([
            ("targetId".to_string(), serde_json::json!(user_entry.id)),
            (
                "replacement".to_string(),
                serde_json::json!({"content": "short"}),
            ),
        ]),
    )
    .unwrap();
    let after = mgr.estimate_context_tokens_fast();
    assert!(after > 0 && after < 50, "{after}");
}
