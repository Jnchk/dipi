use dipi_session_api::{ControlError, NotifyMode, TargetSpec, WatchResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const STORE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct StoreState {
    pub version: u32,
    pub next_seq: u64,
    pub requests: BTreeMap<String, RequestRecord>,
    pub groups: BTreeMap<String, GroupRecord>,
    pub watches: BTreeMap<String, WatchRecord>,
    pub inbox: Vec<InboxRecord>,
    pub dedup_idempotency: BTreeMap<String, String>,
    /// Creation timestamps for idempotency keys so GC can age out the bounded
    /// ledger without losing entries that still reference retained groups.
    #[serde(default)]
    pub dedup_created_at: BTreeMap<String, i64>,
}

const RETAIN_TERMINAL_MS: i64 = 7 * 24 * 3600 * 1000;
const MAX_DEDUP_KEYS: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct RequestRecord {
    pub request_id: String,
    pub group_id: String,
    pub owner_session_id: Option<String>,
    /// Session id of the Agent actor that initiated the request; `None` for
    /// authenticated User RPCs. Used for Agent ownership ACL checks separately
    /// from the reply-delivery owner.
    pub requester_session_id: Option<String>,
    #[serde(default)]
    pub source_tool_call_id: Option<String>,
    pub target_session_id: String,
    pub target_session_file: Option<String>,
    pub target_cwd: String,
    pub message: String,
    pub envelope: String,
    pub chain: Vec<String>,
    pub depth: u32,
    pub callback_hops: u32,
    pub notify: NotifyMode,
    pub status: String,
    pub slot_active: bool,
    pub seq: u64,
    pub created_at: i64,
    pub deadline: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub explicit_reply: Option<Value>,
    pub result: Option<Value>,
    pub result_text: Option<String>,
    pub error: Option<String>,
    pub aborted: bool,
    pub failure_reason: Option<String>,
    pub inbox_id: Option<String>,
    pub prompt_written: bool,
    pub duplicate_reply_seen: bool,
    /// Internal ephemeral request (e.g. synchronous `session_ask`): crash
    /// recovery cancels it instead of re-dispatching after its caller is gone.
    #[serde(default)]
    pub ephemeral: bool,
}

impl RequestRecord {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "error" | "aborted" | "closed" | "timed_out" | "cancelled" | "failed"
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct GroupRecord {
    pub group_id: String,
    pub owner_session_id: Option<String>,
    pub requester_session_id: Option<String>,
    pub mode: String,
    pub quorum: Option<usize>,
    pub notify: NotifyMode,
    pub on_target_error: Option<String>,
    pub idempotency_key: Option<String>,
    pub request_ids: Vec<String>,
    pub status: String,
    pub created_at: i64,
    pub deadline: i64,
    pub finished_at: Option<i64>,
    pub result: Option<Value>,
    pub result_text: Option<String>,
    pub inbox_id: Option<String>,
    pub notified: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct WatchTargetRecord {
    pub session_id: String,
    pub session_file: Option<String>,
    pub session_cwd: String,
    pub baseline_revision: u64,
    pub baseline_message_count: u64,
    pub baseline_error_seq: u64,
    pub baseline_abort_seq: u64,
    pub since_revision: Option<u64>,
    pub since_message_count: Option<u64>,
    pub status: String,
    pub revision: u64,
    pub state: Value,
    pub last_assistant_text_preview: Option<String>,
    pub error: Option<String>,
    pub aborted: bool,
    pub abnormal_notified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct WatchRecord {
    pub watch_id: String,
    pub owner_session_id: Option<String>,
    pub targets: Vec<WatchTargetRecord>,
    pub mode: String,
    pub quorum: Option<usize>,
    pub until: String,
    pub timeout_ms: u64,
    pub notify: NotifyMode,
    pub on_target_error: Option<String>,
    pub callback_hops: u32,
    pub status: String,
    pub created_at: i64,
    pub deadline: i64,
    pub completed_at: Option<i64>,
    pub expires_at: i64,
    pub result: Option<WatchResult>,
    pub inbox_id: Option<String>,
    pub final_notified: bool,
}

impl WatchRecord {
    pub fn is_pending(&self) -> bool {
        self.status == "pending" || self.status == "pending_delivery"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct InboxRecord {
    pub inbox_id: String,
    pub message_id: String,
    pub owner_session_id: Option<String>,
    pub kind: String,
    pub from_session_id: Option<String>,
    pub request_id: Option<String>,
    pub group_id: Option<String>,
    pub watch_id: Option<String>,
    pub status: String,
    pub preview: String,
    pub result_text: String,
    pub result: Option<Value>,
    pub truncated: bool,
    pub full_ref: Option<String>,
    pub unread: bool,
    pub acked: bool,
    pub delivered: bool,
    pub delivery_status: String,
    pub delivery_attempts: u32,
    pub notify: NotifyMode,
    pub callback_hops: u32,
    /// True once delivery was attempted while the owner session was offline.
    #[serde(default)]
    pub deferred_offline: bool,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone)]
pub struct StoreCandidate {
    pub state: StoreState,
}

struct StoreLock {
    path: PathBuf,
    #[cfg(unix)]
    file: File,
    #[cfg(not(unix))]
    file: File,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = self.file.flush();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let same_file = match (std::fs::metadata(&self.path), self.file.metadata()) {
                (Ok(path_meta), Ok(file_meta)) => {
                    path_meta.dev() == file_meta.dev() && path_meta.ino() == file_meta.ino()
                }
                _ => false,
            };
            if same_file {
                let _ = std::fs::remove_file(&self.path);
            }
            // Dropping `file` releases the advisory lunch; keep it last so the
            // path is unlinked while we still own the lock.
        }
        #[cfg(not(unix))]
        {
            let ours = std::fs::read_to_string(&self.path)
                .ok()
                .and_then(|raw| raw.trim().parse::<u32>().ok())
                == Some(std::process::id());
            if ours {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

pub struct ControlStore {
    dir: PathBuf,
    state_path: PathBuf,
    lock: Mutex<Option<StoreLock>>,
    state: Mutex<StoreState>,
}

impl std::fmt::Debug for ControlStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlStore")
            .field("dir", &self.dir)
            .finish()
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(unix)]
fn set_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}
#[cfg(not(unix))]
fn set_dir_mode(_path: &Path) {}

#[cfg(unix)]
fn set_file_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn set_file_mode(_path: &Path) {}

impl ControlStore {
    pub fn open(agent_dir: &Path) -> Result<Self, ControlError> {
        let dir = agent_dir.join("session-control");
        std::fs::create_dir_all(&dir)
            .map_err(|e| ControlError::storage(format!("create control store dir: {e}")))?;
        set_dir_mode(&dir);
        let state_path = dir.join("state.json");
        let lock_path = dir.join("control.lock");
        // Keep the lock guard alive across every early-return path; dropping it
        // removes the lock file on unsupported version/load errors.
        let lock = acquire_lock(&lock_path)?;
        let (mut state, restored_from_backup) = load_state(&state_path)?;
        if state.version == 0 {
            state.version = STORE_VERSION;
        } else if state.version != STORE_VERSION {
            return Err(ControlError::storage(format!(
                "unsupported session-control store version {}",
                state.version
            )));
        }
        if restored_from_backup {
            // Re-establish the primary snapshot immediately after recovering
            // from the backup so the next startup reads a valid main file.
            write_state_atomic(&state_path, &state)?;
        }
        Ok(Self {
            dir,
            state_path,
            lock: Mutex::new(Some(lock)),
            state: Mutex::new(state),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Best-effort immediate lock release for graceful daemon shutdown paths
    /// that exit without dropping every owner.
    pub fn release_lock(&self) {
        let guard = self.lock.lock().unwrap().take();
        drop(guard);
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    pub fn snapshot(&self) -> StoreState {
        self.state.lock().unwrap().clone()
    }

    /// Read the current state without cloning the entire store.
    pub fn with_state<R>(&self, f: impl FnOnce(&StoreState) -> R) -> R {
        let guard = self.state.lock().unwrap();
        f(&guard)
    }

    /// Atomically mutate the persisted state. The on-disk candidate is written
    /// and fsynced before the in-memory state is replaced; any failure leaves
    /// both disk and memory unchanged.
    pub fn mutate<T>(
        &self,
        f: impl FnOnce(&mut StoreState) -> Result<T, ControlError>,
    ) -> Result<T, ControlError> {
        let mut guard = self.state.lock().unwrap();
        let mut candidate = guard.clone();
        let out = f(&mut candidate)?;
        candidate.version = STORE_VERSION;
        if candidate == *guard {
            return Ok(out);
        }
        write_state_atomic(&self.state_path, &candidate)?;
        *guard = candidate;
        Ok(out)
    }

    pub fn next_seq(state: &mut StoreState) -> u64 {
        state.next_seq = state.next_seq.saturating_add(1);
        state.next_seq
    }

    pub fn gc(&self) -> Result<usize, ControlError> {
        let now = now_ms();
        self.mutate(|state| {
            let before =
                state.inbox.len() + state.requests.len() + state.watches.len() + state.groups.len();
            state.inbox.retain(|m| {
                if m.acked && m.delivered {
                    return false;
                }
                now - m.created_at < RETAIN_TERMINAL_MS || m.expires_at > now
            });
            state
                .watches
                .retain(|_, w| w.is_pending() || w.expires_at > now);
            // Terminal requests/groups are retained for query/idempotency only
            // for a bounded window; queued/active or slot-pinned requests stay.
            state.requests.retain(|_, r| {
                !r.is_terminal()
                    || r.slot_active
                    || r.finished_at
                        .unwrap_or(r.created_at)
                        .saturating_add(RETAIN_TERMINAL_MS)
                        > now
                    || r.created_at.saturating_add(RETAIN_TERMINAL_MS) > now
            });
            state.groups.retain(|_, g| {
                g.status == "pending"
                    || g.finished_at
                        .unwrap_or(g.created_at)
                        .max(g.created_at)
                        .saturating_add(RETAIN_TERMINAL_MS)
                        > now
            });
            // Drop idempotency keys that cannot reference a retained group, then
            // cap the ledger to the newest MAX_DEDUP_KEYS by timestamp.
            state.dedup_idempotency.retain(|key, group_id| {
                state.groups.contains_key(group_id)
                    && state
                        .dedup_created_at
                        .get(key)
                        .copied()
                        .unwrap_or(now)
                        .saturating_add(RETAIN_TERMINAL_MS)
                        > now
            });
            state
                .dedup_created_at
                .retain(|key, _| state.dedup_idempotency.contains_key(key));
            if state.dedup_idempotency.len() > MAX_DEDUP_KEYS {
                let mut by_age: Vec<(i64, String)> = state
                    .dedup_created_at
                    .iter()
                    .map(|(k, ts)| (*ts, k.clone()))
                    .collect();
                by_age.sort();
                let remove_count = state.dedup_idempotency.len().saturating_sub(MAX_DEDUP_KEYS);
                for (_, key) in by_age.into_iter().take(remove_count) {
                    state.dedup_idempotency.remove(&key);
                    state.dedup_created_at.remove(&key);
                }
            }
            let after =
                state.inbox.len() + state.requests.len() + state.watches.len() + state.groups.len();
            Ok(before.saturating_sub(after))
        })
    }

    #[cfg(test)]
    pub fn force_corrupt_main_file_for_test(&self) {
        let _ = std::fs::write(&self.state_path, b"{not json");
    }
}

#[cfg(unix)]
fn acquire_lock(path: &Path) -> Result<StoreLock, ControlError> {
    use std::io::{Seek, SeekFrom};
    use std::os::fd::AsRawFd;
    for _ in 0..8 {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| ControlError::storage(format!("open control lock: {e}")))?;
        set_file_mode(path);
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
                return Err(ControlError::storage(format!(
                    "session-control store locked by another serve process ({})",
                    path.display()
                )));
            }
            return Err(ControlError::storage(format!("flock control lock: {err}")));
        }
        // After acquiring the advisory lock, ensure the path still points to
        // this exact file; otherwise another owner unlinked/replaced it.
        let same_file = match (std::fs::metadata(path), file.metadata()) {
            (Ok(path_meta), Ok(file_meta)) => {
                use std::os::unix::fs::MetadataExt;
                path_meta.dev() == file_meta.dev() && path_meta.ino() == file_meta.ino()
            }
            (Err(e), _) if e.kind() == std::io::ErrorKind::NotFound => false,
            _ => true,
        };
        if !same_file {
            drop(file);
            continue;
        }
        let raw = std::process::id().to_string();
        file.seek(SeekFrom::Start(0))
            .and_then(|_| file.set_len(0))
            .and_then(|_| file.write_all(raw.as_bytes()))
            .and_then(|_| file.sync_all())
            .map_err(|e| ControlError::storage(format!("write control lock: {e}")))?;
        // Keep file handle; drop closes the descriptor and releases flock.
        return Ok(StoreLock {
            path: path.to_path_buf(),
            file,
        });
    }
    Err(ControlError::storage(format!(
        "cannot acquire session-control store lock at {}",
        path.display()
    )))
}

#[cfg(not(unix))]
fn acquire_lock(path: &Path) -> Result<StoreLock, ControlError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("control.lock");
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{nanos}-{seq}",
        std::process::id()
    ));
    let created = (|| -> Result<StoreLock, ControlError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| ControlError::storage(format!("create control lock temp: {e}")))?;
        write!(file, "{}", std::process::id())
            .map_err(|e| ControlError::storage(format!("write control lock: {e}")))?;
        file.sync_all()
            .map_err(|e| ControlError::storage(format!("sync control lock: {e}")))?;
        set_file_mode(&tmp);
        match std::fs::hard_link(&tmp, path) {
            Ok(()) => Ok(StoreLock {
                path: path.to_path_buf(),
                file,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&tmp);
                if lock_is_stale(path) && reclaim_stale_lock(path) {
                    drop(file);
                    return acquire_lock(path);
                }
                Err(ControlError::storage(format!(
                    "session-control store locked by another serve process ({})",
                    path.display()
                )))
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(ControlError::storage(format!("acquire control lock: {e}")))
            }
        }
    })();
    let _ = std::fs::remove_file(&tmp);
    created
}

#[cfg(not(unix))]
/// Atomically move a stale lock out of the way before creating a new one.
/// Re-checking the moved file closes the check/remove race where another
/// process replaced the stale lock with a fresh one in between.
fn reclaim_stale_lock(path: &Path) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("control.lock");
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let quarantine = parent.join(format!(
        ".{file_name}.stale-{}-{nanos}-{seq}",
        std::process::id()
    ));
    if std::fs::rename(path, &quarantine).is_err() {
        return false;
    }
    if lock_is_stale(&quarantine) {
        let _ = std::fs::remove_file(&quarantine);
        true
    } else {
        // We raced with another owner; put its fresh lock back when possible.
        if std::fs::rename(&quarantine, path).is_err() {
            let _ = std::fs::remove_file(&quarantine);
        }
        false
    }
}

#[cfg(not(unix))]
fn lock_is_stale(path: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return true;
    };
    let Ok(pid) = raw.trim().parse::<u32>() else {
        return true;
    };
    if pid == std::process::id() {
        return false;
    }
    #[cfg(windows)]
    {
        !windows_process_alive(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

#[cfg(windows)]
fn windows_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut exit_code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

enum LoadCandidate {
    Missing,
    Valid(StoreState),
    Corrupt,
}

fn backup_path_for(path: &Path) -> PathBuf {
    path.with_extension("backup.json")
}

fn quarantine_corrupt(path: &Path) {
    let backup = path.with_extension(format!("corrupt-{}.json", now_ms()));
    let _ = std::fs::rename(path, &backup);
}

fn load_candidate(path: &Path) -> Result<LoadCandidate, ControlError> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LoadCandidate::Missing),
        Err(e) => return Err(ControlError::storage(format!("read control store: {e}"))),
    };
    match serde_json::from_slice::<StoreState>(&raw) {
        Ok(state) => Ok(LoadCandidate::Valid(state)),
        Err(_) => Ok(LoadCandidate::Corrupt),
    }
}

fn fresh_state() -> StoreState {
    StoreState {
        version: STORE_VERSION,
        ..Default::default()
    }
}

fn load_state(path: &Path) -> Result<(StoreState, bool), ControlError> {
    let backup_path = backup_path_for(path);
    match load_candidate(path)? {
        LoadCandidate::Valid(state) => Ok((state, false)),
        LoadCandidate::Missing => match load_candidate(&backup_path)? {
            LoadCandidate::Valid(state) => Ok((state, true)),
            LoadCandidate::Corrupt => {
                quarantine_corrupt(&backup_path);
                Ok((fresh_state(), false))
            }
            LoadCandidate::Missing => Ok((fresh_state(), false)),
        },
        LoadCandidate::Corrupt => {
            // Corrupt store: quarantine the bad primary file and fall back to
            // the last known-good backup snapshot before starting clean.
            quarantine_corrupt(path);
            match load_candidate(&backup_path)? {
                LoadCandidate::Valid(state) => Ok((state, true)),
                LoadCandidate::Corrupt => {
                    quarantine_corrupt(&backup_path);
                    Ok((fresh_state(), false))
                }
                LoadCandidate::Missing => Ok((fresh_state(), false)),
            }
        }
    }
}

fn write_file_atomic(path: &Path, raw: &[u8]) -> Result<(), ControlError> {
    let parent = path
        .parent()
        .ok_or_else(|| ControlError::storage("invalid control store path"))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        now_ms()
    ));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| ControlError::storage(format!("create control store temp: {e}")))?;
        set_file_mode(&tmp);
        file.write_all(raw)
            .map_err(|e| ControlError::storage(format!("write control store: {e}")))?;
        file.sync_all()
            .map_err(|e| ControlError::storage(format!("fsync control store: {e}")))?;
    }
    if let Err(first) = std::fs::rename(&tmp, path) {
        #[cfg(windows)]
        {
            let _ = std::fs::remove_file(path);
            std::fs::rename(&tmp, path).map_err(|e| {
                ControlError::storage(format!("replace control store: {e} (first: {first})"))
            })?;
        }
        #[cfg(not(windows))]
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(ControlError::storage(format!(
                "rename control store: {first}"
            )));
        }
    }
    // Best-effort directory fsync for durability of the rename on Unix.
    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn write_state_atomic(path: &Path, state: &StoreState) -> Result<(), ControlError> {
    let raw = serde_json::to_vec(state)
        .map_err(|e| ControlError::storage(format!("serialize control store: {e}")))?;
    write_file_atomic(path, &raw)?;
    // Keep a best-effort previous/current backup snapshot so a corrupt main
    // file can recover state instead of starting empty. Failure to update the
    // backup must not invalidate the already-committed primary write.
    let backup_path = backup_path_for(path);
    let _ = write_file_atomic(&backup_path, &raw);
    Ok(())
}

/// Build a target-spec-independent persisted baseline helper used by tests.
pub fn sample_target(session_id: &str) -> TargetSpec {
    TargetSpec {
        session_id: session_id.to_string(),
        since_revision: None,
        since_message_count: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_mutation_roundtrip_and_corruption_recovery() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        {
            let store = ControlStore::open(&agent).unwrap();
            store
                .mutate(|state| {
                    let seq = ControlStore::next_seq(state);
                    state.dedup_idempotency.insert("k".into(), "g".into());
                    state.requests.insert(
                        "r".into(),
                        RequestRecord {
                            request_id: "r".into(),
                            status: "queued".into(),
                            seq,
                            created_at: now_ms(),
                            deadline: now_ms() + 1000,
                            ..Default::default()
                        },
                    );
                    Ok(())
                })
                .unwrap();
            assert!(store.state_path().exists());
        }
        let store2 = ControlStore::open(&agent).unwrap();
        let snap = store2.snapshot();
        assert_eq!(snap.version, STORE_VERSION);
        assert_eq!(
            snap.dedup_idempotency.get("k").map(String::as_str),
            Some("g")
        );
        assert_eq!(snap.requests.len(), 1);
        drop(store2);

        // Simulate a half-written/corrupt primary file; reopen recovers the
        // last known-good backup snapshot and quarantines the bad file.
        std::fs::write(agent.join("session-control/state.json"), b"{broken").unwrap();
        let store3 = ControlStore::open(&agent).unwrap();
        let recovered = store3.snapshot();
        assert_eq!(recovered.requests.len(), 1);
        assert_eq!(recovered.requests["r"].status, "queued");
        assert_eq!(
            recovered.dedup_idempotency.get("k").map(String::as_str),
            Some("g")
        );
        let has_corrupt = std::fs::read_dir(agent.join("session-control"))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("corrupt-"));
        assert!(has_corrupt);
        // The main snapshot was restored and parses cleanly.
        let restored_raw = std::fs::read(agent.join("session-control/state.json")).unwrap();
        let restored: StoreState = serde_json::from_slice(&restored_raw).unwrap();
        assert_eq!(restored.requests.len(), 1);
    }

    #[test]
    fn corrupt_primary_and_backup_falls_back_to_clean_store() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        store
            .mutate(|state| {
                state.dedup_idempotency.insert("k".into(), "g".into());
                Ok(())
            })
            .unwrap();
        drop(store);
        let dir = agent.join("session-control");
        std::fs::write(dir.join("state.json"), b"{broken-main").unwrap();
        std::fs::write(dir.join("state.backup.json"), b"{broken-backup").unwrap();
        let reopened = ControlStore::open(&agent).unwrap();
        assert!(reopened.snapshot().dedup_idempotency.is_empty());
        let quarantined = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("corrupt-"))
            .count();
        assert!(quarantined >= 2, "expected both corrupt files quarantined");
    }

    #[test]
    fn store_lock_rejects_concurrent_writer() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        let err = ControlStore::open(&agent).unwrap_err();
        assert_eq!(err.code, "storage_error");
        drop(store);
        let reopened = ControlStore::open(&agent).unwrap();
        assert!(reopened.snapshot().requests.is_empty());
    }

    #[test]
    fn noop_mutation_does_not_rewrite_state_files() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        store
            .mutate(|state| {
                state.dedup_idempotency.insert("k".into(), "g".into());
                Ok(())
            })
            .unwrap();
        let state_path = store.state_path();
        let backup_path = state_path.with_extension("backup.json");
        let before_state = std::fs::read(state_path).unwrap();
        let before_backup = std::fs::read(&backup_path).unwrap();
        let before_modified = std::fs::metadata(state_path).unwrap().modified().unwrap();
        let before_backup_modified = std::fs::metadata(&backup_path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        store.mutate(|_| Ok(())).unwrap();
        assert_eq!(std::fs::read(state_path).unwrap(), before_state);
        assert_eq!(std::fs::read(&backup_path).unwrap(), before_backup);
        assert_eq!(
            std::fs::metadata(state_path).unwrap().modified().unwrap(),
            before_modified
        );
        assert_eq!(
            std::fs::metadata(&backup_path).unwrap().modified().unwrap(),
            before_backup_modified
        );
    }

    #[test]
    fn failed_mutation_does_not_change_memory_or_disk() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        let err = store
            .mutate(|state| {
                state.dedup_idempotency.insert("x".into(), "y".into());
                Err::<(), ControlError>(ControlError::storage("boom"))
            })
            .unwrap_err();
        assert_eq!(err.code, "storage_error");
        assert!(store.snapshot().dedup_idempotency.is_empty());
    }

    #[test]
    fn failed_open_removes_lock_file_for_retry() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        let control_dir = agent.join("session-control");
        std::fs::create_dir_all(&control_dir).unwrap();
        std::fs::write(control_dir.join("state.json"), br#"{"version":999}"#).unwrap();
        let err = ControlStore::open(&agent).unwrap_err();
        assert_eq!(err.code, "storage_error");
        assert!(
            !control_dir.join("control.lock").exists(),
            "failed open must release the lock file"
        );
        std::fs::remove_file(control_dir.join("state.json")).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        assert!(store.snapshot().requests.is_empty());
    }

    #[test]
    fn concurrent_open_allows_exactly_one_writer_with_pid_present() {
        use std::sync::{Arc, Barrier};
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let mut threads = Vec::new();
        for _ in 0..8 {
            let agent = agent.clone();
            let barrier = barrier.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                ControlStore::open(&agent).inspect(|_| {
                    let lock = std::fs::read_to_string(agent.join("session-control/control.lock"))
                        .unwrap();
                    assert_eq!(lock.trim().parse::<u32>().unwrap(), std::process::id());
                })
            }));
        }
        let mut ok = 0usize;
        let mut held = 0usize;
        let mut stores = Vec::new();
        for thread in threads {
            match thread.join().unwrap() {
                Ok(store) => {
                    ok += 1;
                    stores.push(store);
                }
                Err(e) if e.code == "storage_error" => held += 1,
                Err(e) => panic!("unexpected error: {e:?}"),
            }
        }
        assert_eq!(ok, 1);
        assert_eq!(held, 7);
        drop(stores);
    }

    #[test]
    fn stale_lock_from_exited_process_is_reclaimed() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        let control_dir = agent.join("session-control");
        std::fs::create_dir_all(&control_dir).unwrap();
        #[cfg(windows)]
        let status = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"])
            .status()
            .unwrap();
        #[cfg(not(windows))]
        let status = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .status()
            .unwrap();
        assert!(status.success());
        // Use a high PID unlikely to be reused within this test while still a
        // valid numeric lock payload, then verify stale-owner reclamation.
        let stale_pid = 4_000_000u32;
        std::fs::write(control_dir.join("control.lock"), stale_pid.to_string()).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        assert!(store.snapshot().requests.is_empty());
        assert!(
            std::fs::read_to_string(control_dir.join("control.lock"))
                .unwrap()
                .trim()
                .parse::<u32>()
                .is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn store_lock_drop_only_removes_its_own_lock_file() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        let lock_path = agent.join("session-control/control.lock");
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::write(&lock_path, b"replacement").unwrap();
        drop(store);
        assert_eq!(std::fs::read(&lock_path).unwrap(), b"replacement");
    }

    #[test]
    fn gc_bounds_terminal_records_and_dedup_ledger() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let store = ControlStore::open(&agent).unwrap();
        let now = now_ms();
        let old = now - RETAIN_TERMINAL_MS - 1000;
        store
            .mutate(|state| {
                let mut terminal = RequestRecord {
                    request_id: "old-terminal".into(),
                    group_id: "old-group".into(),
                    status: "completed".into(),
                    created_at: old,
                    finished_at: Some(old),
                    ..Default::default()
                };
                terminal.slot_active = false;
                state.requests.insert(terminal.request_id.clone(), terminal);
                state.groups.insert(
                    "old-group".into(),
                    GroupRecord {
                        group_id: "old-group".into(),
                        status: "completed".into(),
                        created_at: old,
                        ..Default::default()
                    },
                );
                state
                    .dedup_idempotency
                    .insert("old-key".into(), "old-group".into());
                state.dedup_created_at.insert("old-key".into(), old);

                let active = RequestRecord {
                    request_id: "active".into(),
                    group_id: "active-group".into(),
                    status: "active".into(),
                    slot_active: true,
                    created_at: old,
                    ..Default::default()
                };
                state.requests.insert(active.request_id.clone(), active);
                state.groups.insert(
                    "active-group".into(),
                    GroupRecord {
                        group_id: "active-group".into(),
                        status: "pending".into(),
                        created_at: old,
                        ..Default::default()
                    },
                );
                state.groups.insert(
                    "long-finished-group".into(),
                    GroupRecord {
                        group_id: "long-finished-group".into(),
                        status: "completed".into(),
                        created_at: old,
                        finished_at: Some(now - 1000),
                        ..Default::default()
                    },
                );
                state.watches.insert(
                    "old-watch".into(),
                    WatchRecord {
                        watch_id: "old-watch".into(),
                        status: "satisfied".into(),
                        expires_at: now - 1000,
                        created_at: old,
                        ..Default::default()
                    },
                );
                for idx in 0..(MAX_DEDUP_KEYS + 10) {
                    let group_id = format!("g-{idx}");
                    let key = format!("k-{idx}");
                    state.groups.insert(
                        group_id.clone(),
                        GroupRecord {
                            group_id: group_id.clone(),
                            status: "completed".into(),
                            created_at: now,
                            ..Default::default()
                        },
                    );
                    state.dedup_idempotency.insert(key.clone(), group_id);
                    state.dedup_created_at.insert(key, now + idx as i64);
                }
                Ok(())
            })
            .unwrap();
        store.gc().unwrap();
        let snap = store.snapshot();
        assert!(!snap.requests.contains_key("old-terminal"));
        assert!(!snap.groups.contains_key("old-group"));
        assert!(!snap.dedup_idempotency.contains_key("old-key"));
        assert!(snap.requests.contains_key("active"));
        assert!(snap.groups.contains_key("active-group"));
        assert!(snap.groups.contains_key("long-finished-group"));
        assert!(!snap.watches.contains_key("old-watch"));
        assert_eq!(snap.dedup_idempotency.len(), MAX_DEDUP_KEYS);
        assert!(!snap.dedup_idempotency.contains_key("k-0"));
        assert!(
            snap.dedup_idempotency
                .contains_key(&format!("k-{}", MAX_DEDUP_KEYS + 9))
        );
    }
}
