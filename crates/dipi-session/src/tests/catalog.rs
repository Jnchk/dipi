use super::*;
use crate::{parse_session_info, resolve_session_path, validate_session_file_path};
use dipi_ai::types::{AgentMessage, UserMessage, now_ms};
use std::path::{Path, PathBuf};

#[test]
fn load_compat_fixture_session() {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/compat-session.jsonl");
    let manager =
        SessionManager::open(&fixture, Path::new("/tmp"), None, false).expect("load fixture");
    assert!(!manager.entries.is_empty());
    let ctx = manager.build_session_context(None);
    assert!(!ctx.messages.is_empty());
    assert!(ctx.messages.iter().any(|m| m.role() == "user"));
    assert!(ctx.messages.iter().any(|m| {
        m.role() == "user"
            && serde_json::to_string(m)
                .unwrap_or_default()
                .contains("after compaction")
    }));
}

#[test]
fn empty_sessions_persist_and_are_listed_and_resumed_across_cwds() {
    let dir = std::env::temp_dir().join(format!(
        "dipi-session-global-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let agent_dir = dir.join("agent");
    let cwd1 = dir.join("project-a");
    let cwd2 = dir.join("project-b");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd1).unwrap();
    std::fs::create_dir_all(&cwd2).unwrap();
    let mut first = SessionManager::create(&cwd1, &agent_dir, None, true, None, None).unwrap();
    let path1 = PathBuf::from(first.path_string().unwrap());
    assert!(
        path1.exists(),
        "empty session header should be persisted at create"
    );
    assert_eq!(parse_session_info(&path1).unwrap().message_count, 0);
    let sessions = list_sessions_in_dir(&agent_dir.join("sessions"));
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        find_most_recent_session(&agent_dir, None, &cwd2),
        Some(path1.clone())
    );
    assert_eq!(
        resolve_session_path(&first.session_id, &agent_dir, None, &cwd2),
        Some(path1.clone())
    );
    first.new_session(Some("second-session"), None).unwrap();
    let path2 = PathBuf::from(first.path_string().unwrap());
    assert!(
        path2.exists(),
        "empty /new session should be persisted immediately"
    );
    assert_ne!(path1, path2);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let mut other = SessionManager::create(&cwd2, &agent_dir, None, true, None, None).unwrap();
    other
        .append_message(&AgentMessage::User(UserMessage::text("from cwd2")))
        .unwrap();
    let path3 = PathBuf::from(other.path_string().unwrap());
    assert_ne!(path1, path3);
    let sessions = list_sessions_in_dir(&agent_dir.join("sessions"));
    assert_eq!(sessions.len(), 3);
    assert_eq!(
        find_most_recent_session(&agent_dir, None, &cwd1),
        Some(path3.clone())
    );
    assert_eq!(
        resolve_session_path(&other.session_id, &agent_dir, None, &cwd1),
        Some(path3)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn default_session_title_is_readable_and_time_based() {
    let a = default_session_title("2026-12-25T14:17:52.429Z");
    let b = default_session_title("2026-12-25T14:17:53.429Z");
    assert!(a.starts_with("Session "), "{a}");
    assert!(b.starts_with("Session "), "{b}");
    assert_ne!(a, b);
    assert_eq!(default_session_title("bad"), "Session");
}

#[test]
fn parse_session_info_streams_and_finds_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let mut mgr =
        SessionManager::create(&cwd, &agent_dir, None, true, Some("streaming-id"), None).unwrap();
    mgr.append_session_info(Some("stream name")).unwrap();
    mgr.append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
        "hello streaming",
    )))
    .unwrap();
    let path = mgr.session_file.clone().unwrap();
    let info = parse_session_info(&path).unwrap();
    assert_eq!(info.id, "streaming-id");
    assert_eq!(info.name.as_deref(), Some("stream name"));
    assert_eq!(info.first_message, "hello streaming");
    assert_eq!(info.message_count, 1);
    assert_eq!(
        resolve_session_path("streaming", &agent_dir, None, &cwd),
        Some(path)
    );
}

#[test]
fn catalog_rejects_oversized_lines_and_resolves_destructive_ids_uniquely() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let oversized = dir.path().join("oversized.jsonl");
    std::fs::write(&oversized, format!("{}\n", "x".repeat(2048))).unwrap();
    assert!(
        crate::catalog::parse_session_header_limited(&oversized, 512).is_none(),
        "oversized header line must be rejected"
    );
    assert!(
        crate::catalog::parse_session_info_limited(&oversized, 512).is_none(),
        "oversized line must not allocate/parse"
    );
    let a = SessionManager::create(&cwd, &agent_dir, None, true, Some("dup-a"), None).unwrap();
    let b = SessionManager::create(&cwd, &agent_dir, None, true, Some("dup-b"), None).unwrap();
    let path_a = a.session_file.clone().unwrap();
    let path_b = b.session_file.clone().unwrap();
    let err = crate::resolve_session_path_unique("dup", &agent_dir, None, &cwd).unwrap_err();
    assert!(err.contains("Ambiguous"), "{err}");
    assert_eq!(
        crate::resolve_session_path_unique("dup-a", &agent_dir, None, &cwd).unwrap(),
        Some(path_a)
    );
    assert_eq!(
        crate::resolve_session_path_unique(&path_b.to_string_lossy(), &agent_dir, None, &cwd)
            .unwrap(),
        Some(path_b)
    );
    let _ = std::fs::remove_dir_all(dir.path());
}

#[cfg(unix)]
#[test]
fn catalog_does_not_follow_directory_symlink_loops() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    let sessions = agent_dir.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
    let path = session.session_file.clone().unwrap();
    symlink(&sessions, sessions.join("loop")).unwrap();
    let listed = list_sessions_in_dir(&sessions);
    assert_eq!(listed.len(), 1, "symlink loop must not duplicate sessions");
    assert_eq!(listed[0].path, path);
}

#[test]
fn validate_session_file_rejects_arbitrary_and_escaped_files() {
    let root = std::env::temp_dir().join(format!(
        "dipi-session-validate-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let agent = root.join("agent");
    let cwd = root.join("cwd");
    let sessions = agent.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let arbitrary = root.join("arbitrary.jsonl");
    std::fs::write(&arbitrary, "not a session\n").unwrap();
    let session = SessionManager::create(&cwd, &agent, None, true, None, None).unwrap();
    let session_file = session.session_file.clone().unwrap();
    let roots = vec![sessions.clone()];
    assert!(
        validate_session_file_path(&session_file, &roots).is_ok(),
        "valid session should pass"
    );
    assert!(validate_session_file_path(&arbitrary, &roots).is_err());
    let outside = root.join("outside.jsonl");
    std::fs::write(&outside, std::fs::read_to_string(&session_file).unwrap()).unwrap();
    assert!(validate_session_file_path(&outside, &roots).is_err());
    let non_session_ext = root.join("notes.txt");
    std::fs::write(&non_session_ext, "hello").unwrap();
    assert!(validate_session_file_path(&non_session_ext, &roots).is_err());
    assert!(resolve_session_path("", &agent, None, &cwd).is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_resolution_prefers_exact_id_and_falls_through_non_session_files() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let exact = SessionManager::create(&cwd, &agent_dir, None, true, Some("abc"), None).unwrap();
    let exact_path = exact.session_file.clone().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let newer = SessionManager::create(&cwd, &agent_dir, None, true, Some("abcdef"), None).unwrap();
    let newer_path = newer.session_file.clone().unwrap();
    assert_ne!(exact_path, newer_path);
    assert_eq!(
        resolve_session_path("abc", &agent_dir, None, &cwd),
        Some(exact_path.clone()),
        "exact id must win over a newer prefix match"
    );
    assert_eq!(
        resolve_session_path("abcd", &agent_dir, None, &cwd),
        Some(newer_path),
        "prefix fallback still resolves when no exact id exists"
    );
    let non_session = cwd.join("abc.jsonl");
    std::fs::write(&non_session, "not a session\n").unwrap();
    assert_eq!(
        resolve_session_path("abc", &agent_dir, None, &cwd),
        Some(exact_path.clone()),
        "non-session direct file must not block id lookup"
    );
    let plain_file = cwd.join("abc");
    std::fs::write(&plain_file, "executable\n").unwrap();
    assert_eq!(
        resolve_session_path("abc", &agent_dir, None, &cwd),
        Some(exact_path.clone())
    );
    assert_eq!(
        crate::resolve_session_path_unique("abc", &agent_dir, None, &cwd).unwrap(),
        Some(exact_path)
    );
}

#[test]
fn catalog_rejects_malformed_pre_header_lines_and_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let valid = sessions.join("valid.jsonl");
    std::fs::write(
        &valid,
        "{\"type\":\"session\",\"version\":3,\"id\":\"valid1\",\"cwd\":\"/tmp\"}\n",
    )
    .unwrap();
    let bad_json = sessions.join("bad-json.jsonl");
    std::fs::write(
        &bad_json,
        "not json\n{\"type\":\"session\",\"version\":3,\"id\":\"badjson\",\"cwd\":\"/tmp\"}\n",
    )
    .unwrap();
    let bad_utf8 = sessions.join("bad-utf8.jsonl");
    let mut raw = vec![0xff, b'\n'];
    raw.extend_from_slice(
        b"{\"type\":\"session\",\"version\":3,\"id\":\"badutf8\",\"cwd\":\"/tmp\"}\n",
    );
    std::fs::write(&bad_utf8, raw).unwrap();
    assert!(parse_session_info(&bad_json).is_none());
    assert!(parse_session_info(&bad_utf8).is_none());
    let listed: Vec<String> = list_sessions_in_dir(&sessions)
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(listed, vec!["valid1".to_string()]);
}
