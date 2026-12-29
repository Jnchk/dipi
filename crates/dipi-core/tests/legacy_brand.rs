use std::path::{Path, PathBuf};

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "target" || name == ".git" {
            continue;
        }
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn contains_word_prefix(haystack: &str, prefix: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(prefix) {
        let idx = start + rel;
        let before = idx.checked_sub(1).and_then(|i| bytes.get(i)).copied();
        let boundary = before.is_none_or(|b| !(b.is_ascii_alphanumeric() || b == b'_'));
        if boundary {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let before = idx.checked_sub(1).and_then(|i| bytes.get(i)).copied();
        let after = bytes.get(idx + needle.len()).copied();
        let boundary = |c: Option<u8>| c.is_none_or(|b| !(b.is_ascii_alphanumeric() || b == b'_'));
        if boundary(before) && boundary(after) {
            return true;
        }
        start = idx + 1;
    }
    false
}

#[test]
fn working_tree_has_no_legacy_brand_residue() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let mut files = Vec::new();
    collect_files(root, &mut files);
    let env_prefix = ["p", "i"].concat();
    let mut hits = Vec::new();
    for path in files {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let lower = content.to_lowercase();
        let package_path = ["packages", "coding", "agent"].join("/");
        let upstream_name = ["marioz", "echner"].concat();
        let mut forbidden = contains_word(&lower, &env_prefix)
            || contains_word_prefix(&lower, &format!("{env_prefix}_"))
            || lower.contains(&package_path)
            || lower.contains(&upstream_name)
            || lower.contains(&format!("{env_prefix}.dev"));
        if lower.contains(&format!(".{env_prefix}"))
            && lower
                .match_indices(&format!(".{env_prefix}"))
                .any(|(idx, _)| {
                    lower[idx + 3..]
                        .chars()
                        .next()
                        .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
                })
        {
            forbidden = true;
        }
        if forbidden {
            hits.push(path.strip_prefix(root).unwrap().display().to_string());
        }
    }
    assert!(
        hits.is_empty(),
        "legacy brand references found in: {hits:?}"
    );
}
