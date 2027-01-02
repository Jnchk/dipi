//! Shared OS path and shell helpers used across crates.
use std::path::{Path, PathBuf};

/// Escape XML attribute/text special characters (`&`, `<`, `>`, `"`, `'`).
pub fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(profile));
        }
        let drive = std::env::var_os("HOMEDRIVE");
        let path = std::env::var_os("HOMEPATH");
        if let (Some(drive), Some(path)) = (drive, path) {
            let mut joined = PathBuf::from(drive);
            joined.push(path);
            return Some(joined);
        }
    }
    None
}

pub fn expand_tilde_with_home(path: &Path, home: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        let rest = rest.trim_start_matches(['/', '\\']);
        return if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        };
    }
    path.to_path_buf()
}

pub fn expand_tilde(path: &Path) -> PathBuf {
    match home_dir() {
        Some(home) => expand_tilde_with_home(path, &home),
        None => path.to_path_buf(),
    }
}

pub fn shell_command(command: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let mut cmd = std::process::Command::new(shell);
        cmd.arg("/C").arg(command);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}

/// Read one newline-terminated line from a blocking reader while keeping at
/// most `cap` bytes in memory. Returns `(bytes, actual_line_len, had_newline)`
/// or `None` at EOF. Truncating beyond `cap` still drains the rest of the line.
pub fn read_capped_line<R: std::io::BufRead>(
    reader: &mut R,
    cap: usize,
) -> std::io::Result<Option<(Vec<u8>, usize, bool)>> {
    let mut bytes = Vec::new();
    let mut actual_len = 0usize;
    let mut had_newline = false;
    let mut any = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        any = true;
        if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let chunk = &buf[..pos];
            actual_len = actual_len.saturating_add(chunk.len());
            if bytes.len() < cap {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&chunk[..room.min(chunk.len())]);
            }
            reader.consume(pos + 1);
            had_newline = true;
            break;
        } else {
            actual_len = actual_len.saturating_add(buf.len());
            if bytes.len() < cap {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&buf[..room.min(buf.len())]);
            }
            let consumed = buf.len();
            reader.consume(consumed);
        }
    }
    if !any {
        Ok(None)
    } else {
        Ok(Some((bytes, actual_len, had_newline)))
    }
}

/// Async sibling of [`read_capped_line`] for tokio buffered readers.
pub async fn read_capped_line_async<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    cap: usize,
) -> std::io::Result<Option<(Vec<u8>, usize, bool)>> {
    use tokio::io::AsyncBufReadExt;
    let mut bytes = Vec::new();
    let mut actual_len = 0usize;
    let mut had_newline = false;
    let mut any = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            break;
        }
        any = true;
        if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let chunk = &buf[..pos];
            actual_len = actual_len.saturating_add(chunk.len());
            if bytes.len() < cap {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&chunk[..room.min(chunk.len())]);
            }
            reader.consume(pos + 1);
            had_newline = true;
            break;
        } else {
            actual_len = actual_len.saturating_add(buf.len());
            if bytes.len() < cap {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&buf[..room.min(buf.len())]);
            }
            let consumed = buf.len();
            reader.consume(consumed);
        }
    }
    if !any {
        Ok(None)
    } else {
        Ok(Some((bytes, actual_len, had_newline)))
    }
}

/// Create `path` and any missing parents, then force owner-private (0700)
/// directory permissions on Unix. On non-Unix this is plain `create_dir_all`.
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let existed = path.symlink_metadata().is_ok();
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Replace/truncate a private data file with owner-only (0600) permissions.
pub fn write_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(contents)
}

/// Atomically replace a private data file using a same-directory temp file,
/// fsync, and rename. Falls back to remove+rename on Windows when replacing an
/// existing target fails.
pub fn write_private_file_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
        seq
    ));
    let result = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        if let Err(first) = std::fs::rename(&tmp, path) {
            #[cfg(windows)]
            {
                let _ = std::fs::remove_file(path);
                std::fs::rename(&tmp, path).map_err(|e| {
                    std::io::Error::new(
                        e.kind(),
                        format!("replace {}: {e} (first: {first})", path.display()),
                    )
                })?;
            }
            #[cfg(not(windows))]
            {
                return Err(std::io::Error::new(
                    first.kind(),
                    format!("rename {}: {first}", path.display()),
                ));
            }
        }
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Resolve a path through symlinks for writing without replacing the link
/// itself. Dangling links resolve to their (possibly non-existent) target.
pub fn resolve_symlink_write_target(path: &Path) -> std::io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        let meta = match std::fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(current),
            Err(e) => return Err(e),
        };
        if !meta.file_type().is_symlink() {
            return Ok(current);
        }
        let target = std::fs::read_link(&current)?;
        current = if target.is_absolute() {
            target
        } else {
            current
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(target)
        };
    }
    Err(std::io::Error::other("Too many levels of symbolic links"))
}

/// Atomically replace a regular file using a same-directory temp file, fsync,
/// and rename. Preserves the existing target permissions when possible.
pub fn write_file_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
        seq
    ));
    let existing_permissions = std::fs::metadata(path).ok().map(|m| m.permissions());
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        if let Some(permissions) = existing_permissions {
            file.set_permissions(permissions)?;
        }
        drop(file);
        if let Err(first) = std::fs::rename(&tmp, path) {
            #[cfg(windows)]
            {
                let _ = std::fs::remove_file(path);
                std::fs::rename(&tmp, path).map_err(|e| {
                    std::io::Error::new(
                        e.kind(),
                        format!("replace {}: {e} (first: {first})", path.display()),
                    )
                })?;
            }
            #[cfg(not(windows))]
            {
                return Err(std::io::Error::new(
                    first.kind(),
                    format!("rename {}: {first}", path.display()),
                ));
            }
        }
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Append one line to a private data file, creating it with owner-only (0600)
/// permissions on Unix.
pub fn append_private_line(path: &Path, line: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(line)
}

/// Keep only the newest `keep_newest` temporary output files with `prefix` in
/// `dir`, deleting older ones. Used for truncated tool/MCP outputs so repeated
/// large outputs do not accumulate unbounded temp files.
pub fn prune_temp_outputs(dir: &Path, prefix: &str, keep_newest: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(prefix) {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            let modified = metadata
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, entry.path()))
        })
        .collect();
    if files.len() <= keep_newest {
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let remove_count = files.len().saturating_sub(keep_newest);
    for (_, path) in files.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod escape_xml_tests {
    use super::escape_xml;

    #[test]
    fn escapes_all_xml_special_characters() {
        assert_eq!(escape_xml("a&b<c>\"d'"), "a&amp;b&lt;c&gt;&quot;d&apos;");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn private_files_and_dirs_use_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "dipi-util-private-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        ensure_private_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let file = dir.join("data.jsonl");
        write_private_file(&file, b"one\n").unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        append_private_line(&file, b"two\n").unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\ntwo\n");
        write_private_file_atomic(&file, b"atomic\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "atomic\n");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn write_file_atomic_preserves_permissions_and_cleans_temp_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "dipi-util-atomic-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.txt");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_file_atomic(&path, b"new content").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new content");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_write_target_follows_links_and_handles_dangling_targets() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!(
            "dipi-util-symlink-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.txt");
        std::fs::write(&target, "old").unwrap();
        let link = dir.join("link.txt");
        symlink("target.txt", &link).unwrap();
        assert_eq!(resolve_symlink_write_target(&link).unwrap(), target);
        let dangling = dir.join("dangling.txt");
        symlink("missing.txt", &dangling).unwrap();
        assert_eq!(
            resolve_symlink_write_target(&dangling).unwrap(),
            dir.join("missing.txt")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_capped_line_handles_limits_and_async() {
        let data = b"short\n0123456789\nlast";
        let mut reader = std::io::BufReader::new(&data[..]);
        let (bytes, len, nl) = read_capped_line(&mut reader, 64).unwrap().unwrap();
        assert_eq!((bytes.as_slice(), len, nl), (&b"short"[..], 5, true));
        let (bytes, len, nl) = read_capped_line(&mut reader, 4).unwrap().unwrap();
        assert_eq!((bytes.as_slice(), len, nl), (&b"0123"[..], 10, true));
        let (bytes, len, nl) = read_capped_line(&mut reader, 64).unwrap().unwrap();
        assert_eq!((bytes.as_slice(), len, nl), (&b"last"[..], 4, false));
        assert!(read_capped_line(&mut reader, 64).unwrap().is_none());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut reader = tokio::io::BufReader::new(&data[..]);
            let (bytes, len, nl) = read_capped_line_async(&mut reader, 64)
                .await
                .unwrap()
                .unwrap();
            assert_eq!((bytes.as_slice(), len, nl), (&b"short"[..], 5, true));
            let (bytes, len, nl) = read_capped_line_async(&mut reader, 4)
                .await
                .unwrap()
                .unwrap();
            assert_eq!((bytes.as_slice(), len, nl), (&b"0123"[..], 10, true));
            let (bytes, len, nl) = read_capped_line_async(&mut reader, 64)
                .await
                .unwrap()
                .unwrap();
            assert_eq!((bytes.as_slice(), len, nl), (&b"last"[..], 4, false));
            assert!(
                read_capped_line_async(&mut reader, 64)
                    .await
                    .unwrap()
                    .is_none()
            );
        });
    }

    #[test]
    fn prune_temp_outputs_keeps_newest_files() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-util-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Vec::new();
        for i in 0..5 {
            let path = dir.join(format!("dipi-test-{i}.log"));
            std::fs::write(&path, format!("{i}")).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
            paths.push(path);
        }
        prune_temp_outputs(&dir, "dipi-test-", 2);
        let remaining: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(remaining.len(), 2, "{remaining:?}");
        assert!(remaining.contains(&"dipi-test-3.log".to_string()));
        assert!(remaining.contains(&"dipi-test-4.log".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_temp_outputs_does_not_delete_live_bash_files() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-util-live-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let live = dir.join("dipi-live-bash-1-1.log");
        std::fs::write(&live, "active").unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("dipi-bash-{i}.log")), "done").unwrap();
        }
        prune_temp_outputs(&dir, "dipi-bash-", 2);
        assert!(live.exists(), "active live output file must not be pruned");
        let remaining: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(remaining.len(), 3, "{remaining:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod eleventh_path_helper_tests {
    use super::*;

    #[test]
    fn tilde_double_separator_stays_under_home() {
        let home = Path::new("/srv/home/user");
        assert_eq!(
            expand_tilde_with_home(Path::new("~//etc/passwd"), home),
            home.join("etc/passwd")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("~///etc/passwd"), home),
            home.join("etc/passwd")
        );
        let windows = expand_tilde_with_home(Path::new(r"~\\\etc\passwd"), home);
        assert!(windows.starts_with(home), "{}", windows.display());
        assert_eq!(windows, home.join(r"etc\passwd"));
        assert_eq!(expand_tilde_with_home(Path::new("~//"), home), home);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_leaves_existing_directory_permissions_unchanged() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "dipi-util-existing-dir-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
