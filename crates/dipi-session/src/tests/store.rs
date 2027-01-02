use super::*;
use crate::parse_session_info;
use dipi_ai::types::{AgentMessage, AssistantMessage, ContentBlock, Usage, UserMessage, now_ms};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[test]
fn workspace_name_persists_in_header_and_clears() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut manager = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
    let path = PathBuf::from(manager.path_string().unwrap());
    assert_eq!(parse_session_info(&path).unwrap().workspace_name, None);
    assert_eq!(manager.get_workspace_name(), None);

    manager.set_workspace_name(Some("backend")).unwrap();
    manager.persist_snapshot().unwrap();
    assert_eq!(manager.get_workspace_name().as_deref(), Some("backend"));
    assert_eq!(
        parse_session_info(&path).unwrap().workspace_name.as_deref(),
        Some("backend")
    );
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("\"workspaceName\":\"backend\""), "{raw}");

    let reopened = SessionManager::open(&path, &agent_dir, None, false).unwrap();
    assert_eq!(reopened.get_workspace_name().as_deref(), Some("backend"));

    let mut manager = SessionManager::open(&path, &agent_dir, None, true).unwrap();
    manager.set_workspace_name(None).unwrap();
    manager.persist_snapshot().unwrap();
    assert_eq!(manager.get_workspace_name(), None);
    assert_eq!(parse_session_info(&path).unwrap().workspace_name, None);
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("workspaceName"), "{raw}");
}

#[test]
fn cwd_attribute_persists_and_survives_reopen() {
    let dir = std::env::temp_dir().join(format!(
        "dipi-session-cwd-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let agent_dir = dir.join("agent");
    let cwd1 = dir.join("project-a");
    let cwd2 = dir.join("project-b");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd1).unwrap();
    std::fs::create_dir_all(&cwd2).unwrap();
    let mut mgr =
        SessionManager::create(&cwd1, &agent_dir, None, true, Some("cwd-session"), None).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("hello")))
        .unwrap();
    let path = mgr.path_string().unwrap();
    mgr.set_cwd(&cwd2).unwrap();
    mgr.persist_snapshot().unwrap();
    let first_line = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    let header: Value = serde_json::from_str(&first_line).unwrap();
    assert_eq!(
        std::fs::canonicalize(header["cwd"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&cwd2).unwrap()
    );
    let reopened = SessionManager::open(Path::new(&path), &agent_dir, None, true).unwrap();
    assert_eq!(
        std::fs::canonicalize(&reopened.cwd).unwrap(),
        std::fs::canonicalize(&cwd2).unwrap()
    );
    assert_eq!(
        std::fs::canonicalize(reopened.header.cwd.as_str()).unwrap(),
        std::fs::canonicalize(&cwd2).unwrap()
    );
    assert!(
        reopened
            .entries
            .iter()
            .any(|entry| matches!(entry.message(), Some(AgentMessage::User(_))))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn compaction_prunes_in_memory_prefix_but_keeps_full_history_on_demand() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("prune-test"), None).unwrap();
    mgr.append_session_info(Some("old name")).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("old question")))
        .unwrap();
    let mut assistant = AssistantMessage::empty(&dipi_ai::models::builtin_models()[0]);
    assistant.content.push(ContentBlock::text("old answer"));
    assistant.stop_reason = dipi_ai::StopReason::Stop;
    assistant.usage.total_tokens = 500;
    mgr.append_message(&AgentMessage::Assistant(assistant))
        .unwrap();
    let old_user_id = mgr.entries[1].id.clone();
    let old_path = mgr.path_string().unwrap();
    let compaction = mgr
        .append_compaction_retain_none(
            "## Goal\ncompact summary",
            500,
            None,
            Some(json!({"readFiles": [], "modifiedFiles": []})),
            None,
        )
        .unwrap();
    let first_kept = compaction
        .get_str("firstKeptEntryId")
        .unwrap_or(&compaction.id)
        .to_string();
    mgr.prune_history_before(&first_kept);
    assert_eq!(
        mgr.entries.len(),
        1,
        "old prefix must be dropped from memory"
    );
    assert!(mgr.pruned_entries);
    let ctx = mgr.build_session_context(None);
    assert!(ctx.messages.iter().any(|m| matches!(
        m,
        AgentMessage::CompactionSummary(c) if c.summary.contains("compact summary")
    )));
    assert!(!ctx.messages.iter().any(|m| matches!(
        m,
        AgentMessage::User(u) if u.content.text() == "old question"
    )));
    assert_eq!(mgr.get_session_name().as_deref(), Some("old name"));
    assert_eq!(mgr.message_count(), 2);
    let stats = mgr.compute_stats(None, None);
    assert_eq!(stats["userMessages"], 1);
    assert_eq!(stats["assistantMessages"], 1);
    assert_eq!(stats["totalMessages"], 2);
    assert_eq!(stats["tokens"]["total"], 500);
    // Full history remains on disk and is available to branch/tree/fork APIs.
    let full = mgr.get_entries();
    assert!(full.iter().any(|e| e.id == old_user_id));
    assert!(!mgr.get_tree_value().as_array().unwrap().is_empty());
    assert!(
        mgr.get_fork_messages()
            .iter()
            .any(|(_, text)| text == "old question")
    );
    let raw = std::fs::read_to_string(&old_path).unwrap();
    assert!(raw.contains("old question"));
    assert!(raw.contains("old answer"));
    // Persisted rewrite (header metadata update) preserves the pruned disk prefix.
    mgr.set_workspace_name(Some("ws")).unwrap();
    mgr.persist_snapshot().unwrap();
    let raw = std::fs::read_to_string(&old_path).unwrap();
    assert!(raw.contains("old question"));
    assert!(raw.contains("workspaceName"));
    // New appends after pruning still advance the persisted leaf.
    mgr.append_message(&AgentMessage::User(UserMessage::text("new question")))
        .unwrap();
    let loaded = SessionManager::open(Path::new(&old_path), &agent_dir, None, false).unwrap();
    let loaded_ctx = loaded.build_session_context(None);
    assert!(loaded_ctx.messages.iter().any(|m| matches!(
        m,
        AgentMessage::User(u) if u.content.text() == "new question"
    )));
}

#[test]
fn compaction_persistence_and_reopen() {
    let dir = std::env::temp_dir().join(format!(
        "dipi-session-compact-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let agent_dir = dir.join("agent");
    let cwd = dir.join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("old question")))
        .unwrap();
    let mut assistant = AssistantMessage::empty(&dipi_ai::models::builtin_models()[0]);
    assistant.content.push(ContentBlock::text("old answer"));
    manager_assistant(&mut mgr, assistant);
    let usage = Usage {
        input: 100,
        output: 20,
        total_tokens: 120,
        ..Default::default()
    };
    mgr.append_compaction_retain_none(
        "## Goal
compacted summary",
        120,
        Some(&usage),
        Some(json!({"readFiles": [], "modifiedFiles": []})),
        None,
    )
    .unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("new question")))
        .unwrap();
    let path = mgr.path_string().unwrap();
    assert!(Path::new(&path).exists());
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("\"type\":\"compaction\""));
    assert!(raw.contains("compacted summary"));
    let loaded = SessionManager::open(Path::new(&path), &agent_dir, None, false).unwrap();
    let ctx = loaded.build_session_context(None);
    assert!(ctx.messages.iter().any(|m| matches!(m, AgentMessage::CompactionSummary(c) if c.summary.contains("compacted summary"))));
    assert!(
        ctx.messages
            .iter()
            .any(|m| matches!(m, AgentMessage::User(u) if u.content.text() == "new question"))
    );
    assert!(
        !ctx.messages
            .iter()
            .any(|m| matches!(m, AgentMessage::User(u) if u.content.text() == "old question"))
    );
    let stats = loaded.compute_stats(Some(50), Some(1000));
    assert!(stats["tokens"]["input"].as_u64().unwrap() >= 100);
    assert_eq!(stats["contextUsage"]["tokens"], 50);
    assert_eq!(stats["contextUsage"]["contextWindow"], 1000);
    let no_window = loaded.compute_stats(Some(50), None);
    assert_eq!(no_window["contextUsage"]["tokens"], 50);
    assert_eq!(no_window["contextUsage"]["contextWindow"], 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn failed_new_session_and_branch_leave_manager_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("original-id"), None).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("hello")))
        .unwrap();
    let leaf = mgr.get_leaf_id().unwrap().to_string();
    let old_id = mgr.session_id.clone();
    let old_file = mgr.session_file.clone();
    let old_leaf = mgr.leaf_id.clone();
    let old_header = mgr.header.id.clone();
    let old_entries = mgr.entries.len();
    let blocker = dir.path().join("not-a-directory");
    std::fs::write(&blocker, "blocker").unwrap();
    mgr.custom_session_dir = Some(blocker.clone());

    assert!(mgr.new_session(Some("failed-new"), None).is_err());
    assert_eq!(mgr.session_id, old_id);
    assert_eq!(mgr.session_file, old_file);
    assert_eq!(mgr.leaf_id, old_leaf);
    assert_eq!(mgr.header.id, old_header);
    assert_eq!(mgr.entries.len(), old_entries);

    assert!(
        mgr.create_branched_session(&leaf, Some("failed-branch"))
            .is_err()
    );
    assert_eq!(mgr.session_id, old_id);
    assert_eq!(mgr.session_file, old_file);
    assert_eq!(mgr.leaf_id, old_leaf);
    assert_eq!(mgr.header.id, old_header);
    assert_eq!(mgr.entries.len(), old_entries);
}

#[test]
fn branched_session_file_exists_even_without_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("branch-source"), None).unwrap();
    mgr.append_message(&AgentMessage::System(
        dipi_ai::types::SystemMessage::with_text("rules"),
    ))
    .unwrap();
    let leaf = mgr.get_leaf_id().unwrap().to_string();
    let new_path = mgr
        .create_branched_session(&leaf, Some("empty-branch"))
        .unwrap();
    assert!(new_path.exists(), "branched session file was not created");
    let reopened = SessionManager::open(&new_path, &agent_dir, None, false).unwrap();
    assert_eq!(reopened.session_id, "empty-branch");
    assert_eq!(reopened.entries.len(), 1);
}

#[cfg(unix)]
#[test]
fn session_dir_and_files_are_owner_private() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
    let file = session.session_file.clone().unwrap();
    assert_eq!(
        std::fs::metadata(file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    session
        .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text("hi")))
        .unwrap();
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

fn manager_assistant(mgr: &mut SessionManager, assistant: AssistantMessage) {
    mgr.append_message(&AgentMessage::Assistant(assistant))
        .unwrap();
}

#[test]
fn pruned_last_assistant_text_is_cached_without_rereading_disk() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("last-text"), None).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("question")))
        .unwrap();
    let model = dipi_ai::models::builtin_models()
        .into_iter()
        .next()
        .unwrap();
    let mut assistant = AssistantMessage::empty(&model);
    assistant.stop_reason = dipi_ai::StopReason::Stop;
    assistant.content = vec![ContentBlock::text("cached answer")];
    mgr.append_message(&AgentMessage::Assistant(assistant))
        .unwrap();
    let path = PathBuf::from(mgr.path_string().unwrap());
    mgr.append_compaction_retain_none("summary", 100, None, None, None)
        .unwrap();
    let first_kept = mgr.leaf_id.clone().unwrap();
    mgr.prune_history_before(&first_kept);
    assert!(mgr.pruned_entries);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        mgr.get_last_assistant_text().as_deref(),
        Some("cached answer")
    );
    let mut fresh = AssistantMessage::empty(&model);
    fresh.stop_reason = dipi_ai::StopReason::Stop;
    fresh.content = vec![ContentBlock::text("new answer")];
    mgr.append_message(&AgentMessage::Assistant(fresh)).unwrap();
    assert_eq!(mgr.get_last_assistant_text().as_deref(), Some("new answer"));
}

#[test]
fn session_open_rejects_invalid_header_ids_and_export_stays_in_session_dir() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    for bad_id in ["/tmp/evil", "../../outside", "", "-bad"] {
        let path = dir.path().join(format!("bad-{}.jsonl", bad_id.len()));
        let header = json!({"type":"session","version":3,"id":bad_id,"timestamp":"now","cwd":cwd});
        std::fs::write(&path, format!("{header}\n")).unwrap();
        assert!(
            SessionManager::open(&path, &agent_dir, None, false).is_err(),
            "invalid header id should be rejected: {bad_id}"
        );
        assert!(parse_session_info(&path).is_none());
    }

    let mut manager =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("safe-id"), None).unwrap();
    manager
        .append_message(&AgentMessage::User(UserMessage::text("hello")))
        .unwrap();
    let session_file = manager.session_file.clone().unwrap();
    let exported = crate::export_session_html(&manager, None).unwrap();
    assert_eq!(exported.parent(), session_file.parent());
    assert_eq!(exported.file_name().unwrap().to_str(), Some("safe-id.html"));
    assert!(exported.exists());

    manager.session_id = "../escape".into();
    let err = crate::export_session_html(&manager, None).unwrap_err();
    assert!(err.contains("invalid id"), "{err}");
    assert!(!dir.path().join("escape.html").exists());
}

#[test]
fn pruned_session_rewrite_fails_closed_when_disk_history_cannot_be_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("prune-fail"), None).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("old question")))
        .unwrap();
    let compaction = mgr
        .append_compaction_retain_none("summary", 10, None, None, None)
        .unwrap();
    let first_kept = compaction.id.clone();
    mgr.prune_history_before(&first_kept);
    let path = PathBuf::from(mgr.path_string().unwrap());
    std::fs::remove_file(&path).unwrap();
    mgr.set_workspace_name(Some("ws")).unwrap();
    let err = mgr.persist_snapshot().unwrap_err();
    assert!(err.contains("No such file") || err.contains("not"), "{err}");
    assert!(
        !path.exists(),
        "failed rewrite must not recreate a truncated session file"
    );
}

#[test]
fn migration_flag_retries_rewrite_after_transient_failure() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let path = dir.path().join("legacy.jsonl");
    let header = json!({"type":"session","version":1,"id":"legacy1","timestamp":"t","cwd":cwd});
    let message =
        json!({"type":"message","message":{"role":"user","content":"hello","timestamp":1}});
    std::fs::write(&path, format!("{header}\n{message}\n")).unwrap();
    let mut mgr = SessionManager::open(&path, &agent_dir, None, true).unwrap();
    assert!(mgr.migrated);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(
        mgr.append_message(&AgentMessage::User(UserMessage::text("first")))
            .is_err()
    );
    assert!(mgr.migrated, "failed migration rewrite must remain pending");
    std::fs::remove_dir(&path).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("second")))
        .unwrap();
    assert!(!mgr.migrated);
    let reopened = SessionManager::open(&path, &agent_dir, None, false).unwrap();
    let texts: Vec<String> = reopened
        .entries
        .iter()
        .filter_map(|e| e.message())
        .filter_map(|m| match m {
            AgentMessage::User(u) => Some(u.content.text()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["hello", "second"]);
    let first_line: Value = serde_json::from_str(
        std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(first_line["version"], 3);
}

#[test]
fn printed_branch_rejected_for_non_persisted_session() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, false, Some("mem-only"), None).unwrap();
    mgr.append_message(&AgentMessage::User(UserMessage::text("hello")))
        .unwrap();
    let leaf = mgr.get_leaf_id().unwrap().to_string();
    let old_id = mgr.session_id.clone();
    let old_entries = mgr.entries.clone();
    let err = mgr
        .create_branched_session(&leaf, Some("branch-id"))
        .unwrap_err();
    assert!(err.contains("non-persisted"), "{err}");
    assert_eq!(mgr.session_id, old_id);
    assert_eq!(mgr.session_file, None);
    assert_eq!(mgr.entries.len(), old_entries.len());
}

#[test]
fn get_tree_value_handles_long_linear_chains_iteratively() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut manager = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
    let depth = 25_000usize;
    let mut parent: Option<String> = None;
    for i in 0..depth {
        let id = format!("e{i}");
        manager.entries.push(crate::types::SessionEntry {
            kind: "message".into(),
            id: id.clone(),
            parent_id: parent.clone(),
            timestamp: String::new(),
            fields: serde_json::Map::new(),
        });
        parent = Some(id);
    }
    manager.leaf_id = parent;
    let tree = manager.get_tree_value();
    let roots = tree.as_array().expect("tree array");
    assert_eq!(roots.len(), 1);
    let mut node = &roots[0];
    for i in 1..depth {
        let children = node["children"].as_array().expect("children array");
        assert_eq!(children.len(), 1);
        node = &children[0];
        assert_eq!(node["entry"]["id"], format!("e{i}"));
    }
    assert!(
        node["children"]
            .as_array()
            .is_some_and(|children| children.is_empty())
    );
    // A 25k-deep JSON tree would overflow the test thread stack on recursive
    // Value drop; leak it after verifying the iterative traversal result.
    std::mem::forget(tree);
}
