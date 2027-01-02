use super::response::*;
use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dipi-modes-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn workspace_file_listing_and_safe_read() {
    let dir = temp_dir("files");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("target")).unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(dir.join("notes.txt"), "hello\n").unwrap();
    std::fs::write(dir.join("target/hidden.txt"), "skip\n").unwrap();
    let tree = search_workspace_files(&dir);
    assert!(
        tree["dirs"].as_array().unwrap().contains(&json!("src")),
        "{tree}"
    );
    assert!(
        tree["files"]
            .as_array()
            .unwrap()
            .contains(&json!("src/main.rs")),
        "{tree}"
    );
    assert!(
        !tree["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d == "target"),
        "{tree}"
    );
    let root = list_workspace_dir(&dir, "").unwrap();
    assert!(
        root["dirs"].as_array().unwrap().contains(&json!("src")),
        "{root}"
    );
    assert!(
        root["files"]
            .as_array()
            .unwrap()
            .contains(&json!("notes.txt")),
        "{root}"
    );
    assert!(
        !root["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d == "target"),
        "{root}"
    );
    assert_eq!(root["path"], "");
    assert!(root["parent"].is_null());
    let sub = list_workspace_dir(&dir, "src").unwrap();
    assert_eq!(sub["path"], "src");
    assert_eq!(sub["parent"], "");
    assert!(
        sub["files"]
            .as_array()
            .unwrap()
            .contains(&json!("src/main.rs")),
        "{sub}"
    );

    let data = read_workspace_file(&dir, "notes.txt").unwrap();
    assert_eq!(data["path"], "notes.txt");
    assert_eq!(data["content"], "hello\n");
    assert_eq!(data["truncated"], false);
    assert!(read_workspace_file(&dir, "../escape.txt").is_err());
    assert!(read_workspace_file(&dir, "src").is_err());
    std::fs::write(dir.join("binary.bin"), [0u8, 1, 2, 3]).unwrap();
    assert!(read_workspace_file(&dir, "binary.bin").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_listing_and_tree_are_bounded_and_sorted() {
    let dir = temp_dir("bounded-files");
    for i in 0..(MAX_FILE_ENTRIES + 5) {
        std::fs::write(dir.join(format!("f{i:05}.txt")), "x").unwrap();
    }
    let root = list_workspace_dir(&dir, "").unwrap();
    assert_eq!(root["truncated"], true, "{root}");
    let files = root["files"].as_array().unwrap();
    assert_eq!(files.len(), MAX_FILE_ENTRIES);
    assert_eq!(files[0], "f00000.txt");
    assert_eq!(
        files[MAX_FILE_ENTRIES - 1],
        format!("f{:05}.txt", MAX_FILE_ENTRIES - 1)
    );
    let tree = search_workspace_files(&dir);
    assert_eq!(tree["files"].as_array().unwrap().len(), MAX_FILE_ENTRIES);
    assert_eq!(tree["truncated"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_request_validation_rejects_oversized_images() {
    use crate::presentation::attachments::max_image_base64_len;
    let max_b64 = max_image_base64_len();
    let ok = json!({"type": "prompt", "message": "hi", "images": [{"data": "A".repeat(max_b64), "mimeType": "image/png"}]});
    assert!(validate_prompt_request("hi", &ok).is_ok());
    let bad = json!({"type": "prompt", "message": "hi", "images": [{"data": "A".repeat(max_b64 + 1), "mimeType": "image/png"}]});
    let err = validate_prompt_request("hi", &bad).unwrap_err();
    assert!(err.contains("too large"), "{err}");
    let response = response_error(Some(json!(7)), "prompt", err);
    assert_eq!(response["type"], "response");
    assert_eq!(response["command"], "prompt");
    assert_eq!(response["success"], false);
    assert_eq!(response["id"], 7);
}

#[test]
fn read_attachment_payload_loads_text_and_images_with_shared_limits() {
    let dir = tempfile::tempdir().unwrap();
    // Use a distinctive root to exercise relative path resolution.
    std::fs::write(dir.path().join("notes.txt"), "hello\n").unwrap();
    let png = b"\x89PNG\r\n\x1a\n_test";
    std::fs::write(dir.path().join("pic.png"), png).unwrap();
    let text = read_attachment_payload(dir.path(), "notes.txt").unwrap();
    assert_eq!(text["kind"], "text");
    assert_eq!(text["name"], "notes.txt");
    assert_eq!(text["content"], "hello\n");
    assert_eq!(text["size"], 6);
    assert_eq!(text["truncated"], false);

    let image = read_attachment_payload(dir.path(), "pic.png").unwrap();
    assert_eq!(image["kind"], "image");
    assert_eq!(image["name"], "pic.png");
    assert_eq!(image["mimeType"], "image/png");
    assert_eq!(image["size"], png.len() as u64);
    assert!(image["data"].as_str().unwrap().starts_with("iVBORw0KGg"));

    let missing = read_attachment_payload(dir.path(), "missing.txt").unwrap_err();
    assert!(missing.starts_with("file not found:"), "{missing}");
    let dir_err = read_attachment_payload(dir.path(), ".").unwrap_err();
    assert!(dir_err.starts_with("is a directory:"), "{dir_err}");
    std::fs::write(dir.path().join("bin.dat"), [0u8, 1, 2]).unwrap();
    let bin_err = read_attachment_payload(dir.path(), "bin.dat").unwrap_err();
    assert!(
        bin_err.starts_with("binary file not supported:"),
        "{bin_err}"
    );
    assert!(read_attachment_payload(dir.path(), "  ").is_err());
}
#[test]
fn file_args_use_shared_attachment_limits() {
    let dir = temp_dir("file-args");
    let binary = dir.join("binary.txt");
    std::fs::write(&binary, [0u8, 1, 2, 3]).unwrap();
    let err = process_file_args(&[binary.to_string_lossy().into_owned()], &dir).unwrap_err();
    assert!(err.contains("binary file not supported"), "{err}");
    let huge_image = dir.join("huge.png");
    let file = std::fs::File::create(&huge_image).unwrap();
    file.set_len(10 * 1024 * 1024 + 1).unwrap();
    let err = process_file_args(&[huge_image.to_string_lossy().into_owned()], &dir).unwrap_err();
    assert!(err.contains("image too large"), "{err}");
    let big_text = dir.join("big.txt");
    std::fs::write(&big_text, vec![b'a'; 600 * 1024]).unwrap();
    let (text, _) = process_file_args(&[big_text.to_string_lossy().into_owned()], &dir).unwrap();
    assert!(text.len() < 600 * 1024, "text attachment must be capped");
    let _ = std::fs::remove_dir_all(&dir);
}
#[cfg(unix)]
#[test]
fn workspace_tree_does_not_follow_symlink_directories_or_escape_root() {
    use std::os::unix::fs::symlink;
    let dir = temp_dir("symlink-tree");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    symlink(&dir, dir.join("loop")).unwrap();
    let outside = temp_dir("symlink-outside");
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    symlink(outside.join("secret.txt"), dir.join("outside.txt")).unwrap();
    let tree = search_workspace_files(&dir);
    let dirs: Vec<String> = tree["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let files: Vec<String> = tree["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(dirs.contains(&"src".to_string()), "{dirs:?}");
    assert!(
        !dirs.iter().any(|d| d == "loop" || d.starts_with("loop/")),
        "{dirs:?}"
    );
    assert!(files.contains(&"src/main.rs".to_string()), "{files:?}");
    assert!(!files.iter().any(|f| f == "outside.txt"), "{files:?}");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&outside);
}
#[test]
fn read_attachment_payload_rejects_workspace_escapes() {
    let dir = tempfile::tempdir().unwrap();
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = outside_dir.path().join("secret.txt");
    std::fs::write(&outside, "secret").unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    assert!(read_attachment_payload(&work, "../escape.txt").is_err());
    let abs = outside.to_string_lossy().to_string();
    let err = read_attachment_payload(&work, &abs).unwrap_err();
    assert!(err.contains("outside the working directory"), "{err}");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, work.join("link.txt")).unwrap();
        let err = read_attachment_payload(&work, "link.txt").unwrap_err();
        assert!(err.contains("outside the working directory"), "{err}");
        let inside = work.join("inside.txt");
        std::fs::write(&inside, "inside").unwrap();
        let ok = read_attachment_payload(&work, "inside.txt").unwrap();
        assert_eq!(ok["content"], "inside");
    }
}
#[test]
fn json_mode_exit_code_matches_prompt_result() {
    use dipi_core::agent::PromptRunResult;
    assert_eq!(json_mode_exit_code(None), 0);
    assert_eq!(json_mode_exit_code(Some(&PromptRunResult::default())), 0);
    assert_eq!(
        json_mode_exit_code(Some(&PromptRunResult {
            aborted: true,
            ..Default::default()
        })),
        1
    );
    assert_eq!(
        json_mode_exit_code(Some(&PromptRunResult {
            error: Some("boom".into()),
            ..Default::default()
        })),
        1
    );
}
