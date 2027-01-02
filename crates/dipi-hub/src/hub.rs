use crate::broadcaster::{EventBroadcaster, ViewSink};
use crate::runtime;
use crate::store::ControlStore;
use dipi_ai::CancelToken;
use dipi_client::cli::CliArgs;
use dipi_client::view_model::SessionViewModel;
use dipi_core::agent::{AgentSession, EventBus};
use dipi_core::events::SessionEvent;
use dipi_session_api::{
    AggregateMode, ControlError, Requester, SessionControl, SessionControlPolicy, TargetSpec,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{Mutex, Notify};

#[derive(Debug, Clone, Default)]
pub struct HubConfig {
    pub default_agent_dir: Option<PathBuf>,
    pub policy: SessionControlPolicy,
    pub store_dir: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct HubBuilder {
    config: HubConfig,
}

impl HubBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn agent_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.config.default_agent_dir = dir;
        self
    }
    pub fn policy(mut self, policy: SessionControlPolicy) -> Self {
        self.config.policy = policy;
        self
    }
    pub fn store_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.config.store_dir = dir;
        self
    }
    pub async fn build(self) -> Result<Arc<Hub>, ControlError> {
        Hub::new(self.config).await
    }
}

fn evict_entries(entries: &mut Vec<Arc<SessionEntry>>, removed: &[Arc<SessionEntry>]) -> usize {
    let before = entries.len();
    entries.retain(|entry| {
        !removed
            .iter()
            .any(|candidate| Arc::ptr_eq(candidate, entry))
    });
    before.saturating_sub(entries.len())
}

pub struct SessionEntry {
    pub session: Arc<AgentSession>,
    pub broadcaster: Arc<EventBroadcaster>,
    pub options: CliArgs,
    pub cwd: PathBuf,
    leases: AtomicUsize,
}

impl SessionEntry {
    pub fn lease(self: &Arc<Self>) -> LeaseGuard {
        self.leases.fetch_add(1, Ordering::SeqCst);
        LeaseGuard {
            entry: self.clone(),
        }
    }

    pub fn lease_count(&self) -> usize {
        self.leases.load(Ordering::SeqCst)
    }
}

pub struct LeaseGuard {
    entry: Arc<SessionEntry>,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.entry.leases.fetch_sub(1, Ordering::SeqCst);
    }
}

impl LeaseGuard {
    pub fn is_for(&self, entry: &Arc<SessionEntry>) -> bool {
        Arc::ptr_eq(&self.entry, entry)
    }
}

impl std::fmt::Debug for LeaseGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LeaseGuard").finish()
    }
}

pub struct HubInner {
    pub config: HubConfig,
    pub policy: SessionControlPolicy,
    pub agent_dir: PathBuf,
    pub store: ControlStore,
    pub entries: StdMutex<Vec<Arc<SessionEntry>>>,
    pub create_lock: Mutex<()>,
    pub control_lock: Mutex<()>,
    pub control_notify: Arc<Notify>,
    pub shutdown: CancelToken,
    pub session_leases: StdMutex<HashMap<String, LeaseGuard>>,
    pub global_inflight: Arc<tokio::sync::Semaphore>,
    pub hub_self: OnceLock<Weak<Hub>>,
}

pub struct Hub {
    pub inner: Arc<HubInner>,
}

impl std::fmt::Debug for HubInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubInner")
            .field("agent_dir", &self.agent_dir)
            .finish()
    }
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub").field("inner", &self.inner).finish()
    }
}

impl Hub {
    pub async fn new(config: HubConfig) -> Result<Arc<Self>, ControlError> {
        let agent_dir = resolve_agent_dir(config.default_agent_dir.as_deref());
        std::fs::create_dir_all(&agent_dir)
            .map_err(|e| ControlError::storage(format!("create agent dir: {e}")))?;
        let store_root = config
            .store_dir
            .clone()
            .unwrap_or_else(|| agent_dir.clone());
        let store = ControlStore::open(&store_root)?;
        let inner = Arc::new(HubInner {
            policy: config.policy.clone(),
            config,
            agent_dir,
            store,
            entries: StdMutex::new(Vec::new()),
            create_lock: Mutex::new(()),
            control_lock: Mutex::new(()),
            control_notify: Arc::new(Notify::new()),
            shutdown: CancelToken::new(),
            session_leases: StdMutex::new(HashMap::new()),
            global_inflight: Arc::new(tokio::sync::Semaphore::new(64)),
            hub_self: OnceLock::new(),
        });
        let hub = Arc::new(Self {
            inner: inner.clone(),
        });
        let _ = inner.hub_self.set(Arc::downgrade(&hub));
        crate::engine::recover_store(&inner).await;
        crate::engine::spawn_control_loop(&inner)?;
        Ok(hub)
    }

    pub fn control(self: &Arc<Self>) -> Arc<dyn SessionControl> {
        self.clone()
    }

    pub fn agent_dir(&self) -> &Path {
        &self.inner.agent_dir
    }

    pub fn policy(&self) -> &SessionControlPolicy {
        &self.inner.policy
    }

    pub fn control_store(&self) -> &ControlStore {
        &self.inner.store
    }

    pub fn notify_control(&self) {
        self.inner.control_notify.notify_waiters();
    }

    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
        self.inner.control_notify.notify_waiters();
    }

    pub fn release_store_lock(&self) {
        self.inner.store.release_lock();
    }

    pub fn launch_dirs(
        &self,
        options: Option<&CliArgs>,
        launch_cwd: Option<&Path>,
    ) -> (PathBuf, Option<PathBuf>, PathBuf) {
        let base_cwd = launch_cwd
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let cwd = dipi_core::config::normalize_path(&base_cwd, &base_cwd);
        let _ = options;
        // Server-owned configuration and storage roots: connection/request
        // options must never redirect config resolution or session roots.
        let agent_dir = self.inner.agent_dir.clone();
        let custom_session_dir = if let Some(env) = dipi_core::config::env_path("DIPI_SESSION_DIR")
        {
            Some(dipi_core::config::normalize_path(&env, &cwd))
        } else {
            let (settings, _) = dipi_core::config::load_settings(&agent_dir, &cwd, false);
            settings
                .session_dir
                .as_ref()
                .map(|dir| dipi_core::config::normalize_path(Path::new(dir), &cwd))
        };
        (agent_dir, custom_session_dir, cwd)
    }

    fn make_event_callback(
        inner: &Arc<HubInner>,
        broadcaster: Arc<EventBroadcaster>,
        session_id: String,
    ) -> EventBus {
        let weak: Weak<HubInner> = Arc::downgrade(inner);
        EventBus::callback(Arc::new(move |event: SessionEvent| {
            broadcaster.emit(event.clone());
            if let Some(inner) = weak.upgrade() {
                match &event {
                    SessionEvent::AgentSettled { .. }
                    | SessionEvent::CompactionEnd { .. }
                    | SessionEvent::QueueUpdate { .. }
                    | SessionEvent::QuestionAnswered { .. } => {
                        inner.control_notify.notify_waiters();
                    }
                    _ => {}
                }
                let _ = session_id;
            }
        }))
    }

    fn same_file(a: &str, b: &str) -> bool {
        if a.is_empty() || b.is_empty() {
            return false;
        }
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }

    async fn find_live_entry_for_selection(
        &self,
        args: &CliArgs,
        cwd_path: &Path,
    ) -> Option<Arc<SessionEntry>> {
        if args.no_session || args.fork.is_some() {
            return None;
        }
        let (agent_dir, custom_session_dir, _) = self.launch_dirs(Some(args), Some(cwd_path));
        let target_file = if let Some(query) = &args.session {
            dipi_session::resolve_session_path(
                query,
                &agent_dir,
                custom_session_dir.as_deref(),
                cwd_path,
            )
            .map(|path| path.to_string_lossy().to_string())
        } else if args.session_id.is_none() && (args.continue_session || args.resume) {
            dipi_session::find_most_recent_session(
                &agent_dir,
                custom_session_dir.as_deref(),
                cwd_path,
            )
            .map(|path| path.to_string_lossy().to_string())
        } else {
            None
        };
        let target_id = args.session_id.as_deref();
        if target_file.is_none() && target_id.is_none() {
            return None;
        }
        let entries = self.inner.entries.lock().unwrap().clone();
        for entry in entries {
            let state = entry.session.get_state().await;
            let candidate_id = state.get("sessionId").and_then(Value::as_str).unwrap_or("");
            let candidate_file = state
                .get("sessionFile")
                .and_then(Value::as_str)
                .unwrap_or("");
            let id_matches = target_id.is_some_and(|id| candidate_id == id);
            let file_matches = target_file.as_deref().is_some_and(|file| {
                candidate_file == file || Self::same_file(candidate_file, file)
            });
            if id_matches || file_matches {
                return Some(entry);
            }
        }
        None
    }

    pub async fn build_entry(
        &self,
        mut args: CliArgs,
        cwd_path: PathBuf,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<String>), String> {
        let _create_guard = self.inner.create_lock.lock().await;
        args.agent_dir = Some(self.inner.agent_dir.clone());
        args.session_dir = None;
        if let Some(existing) = self.find_live_entry_for_selection(&args, &cwd_path).await {
            if let Some(name) = &args.name {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    existing.session.set_session_name(trimmed).await?;
                }
            }
            let state = existing.session.get_state().await;
            return Ok((existing, state, Vec::new()));
        }
        let setup = runtime::setup(&args, cwd_path.clone()).await?;
        let new_session = setup.session;
        if let Some(name) = &args.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                new_session.set_session_name(trimmed).await?;
            }
        }
        let state = new_session.get_state().await;
        let sid = state
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let session_file = state
            .get("sessionFile")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let entries_snapshot = self.inner.entries.lock().unwrap().clone();
        let mut existing: Option<(Arc<SessionEntry>, Value)> = None;
        for entry in entries_snapshot {
            let candidate_state = entry.session.get_state().await;
            let candidate_id = candidate_state
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let candidate_file = candidate_state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if (!sid.is_empty() && candidate_id == sid)
                || (!session_file.is_empty() && candidate_file == session_file)
            {
                existing = Some((entry, candidate_state));
                break;
            }
        }

        let (entry, state) = if let Some(found) = existing {
            found
        } else {
            let (seed_messages, seed_live) = new_session.get_messages_and_live_state().await;
            let seed =
                SessionViewModel::seed_from_history(&sid, &seed_messages, &seed_live, &state);
            let broadcaster = Arc::new(EventBroadcaster::new(seed));
            let events = Self::make_event_callback(&self.inner, broadcaster.clone(), sid.clone());
            new_session.set_events(events);
            new_session.set_max_pending_prompts(self.inner.policy.max_pending());
            if let Some(hub) = self.inner.hub_self.get().and_then(Weak::upgrade) {
                let control: Arc<dyn SessionControl> = hub;
                new_session.set_session_control(Some(control));
            }
            let stored_cwd = state
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or(cwd_path);
            let entry = Arc::new(SessionEntry {
                session: new_session,
                broadcaster,
                options: args,
                cwd: stored_cwd,
                leases: AtomicUsize::new(0),
            });
            self.inner.entries.lock().unwrap().push(entry.clone());
            (entry, state)
        };
        Ok((entry, state, setup.diagnostics))
    }

    pub async fn create_session(
        &self,
        options_value: Value,
        cwd: String,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<String>), String> {
        let mut args: CliArgs = if options_value.is_null() {
            CliArgs::default()
        } else {
            serde_json::from_value(options_value).map_err(|e| format!("Invalid options: {e}"))?
        };
        if args.agent_dir.is_none() {
            args.agent_dir = self.inner.config.default_agent_dir.clone();
        }
        let cwd_path = if cwd.trim().is_empty() {
            std::env::current_dir().map_err(|e| format!("cannot determine cwd: {e}"))?
        } else {
            PathBuf::from(cwd)
        };
        self.build_entry(args, cwd_path).await
    }

    pub fn resolve_working_dir(base_cwd: &Path, raw: &str) -> Result<PathBuf, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(base_cwd.to_path_buf());
        }
        let expanded = dipi_core::config::expand_tilde(Path::new(trimmed));
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            base_cwd.join(expanded)
        };
        let normalized = dipi_core::config::normalize_path(&candidate, base_cwd);
        if !normalized.is_dir() {
            return Err(format!(
                "Working directory does not exist: {}",
                normalized.display()
            ));
        }
        Ok(normalized)
    }

    pub async fn new_session_like(
        &self,
        source: &SessionEntry,
        cwd_override: Option<&str>,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<String>), String> {
        let state = source.session.get_state().await;
        let mut args = source.options.clone();
        args.session = None;
        args.session_id = None;
        args.continue_session = false;
        args.resume = false;
        args.fork = None;
        args.name = None;
        args.messages.clear();
        args.file_args.clear();
        if let Some(model) = state.get("model") {
            if let Some(provider) = model.get("provider").and_then(Value::as_str) {
                args.provider = Some(provider.to_string());
            }
            if let Some(id) = model.get("id").and_then(Value::as_str) {
                args.model = Some(id.to_string());
            }
        }
        if let Some(level) = state
            .get("thinkingLevel")
            .and_then(Value::as_str)
            .and_then(dipi_ai::ThinkingLevel::parse)
        {
            args.thinking = Some(level);
        }
        let base_cwd = state
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| source.cwd.clone());
        let cwd = match cwd_override {
            Some(raw) if !raw.trim().is_empty() => Self::resolve_working_dir(&base_cwd, raw)?,
            _ => base_cwd,
        };
        self.build_entry(args, cwd).await
    }

    pub async fn new_session_from_launch(
        &self,
        options: Option<CliArgs>,
        launch_cwd: PathBuf,
        cwd_override: Option<&str>,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<String>), String> {
        let mut args = options.unwrap_or_default();
        args.session = None;
        args.session_id = None;
        args.fork = None;
        args.continue_session = false;
        args.resume = false;
        args.name = None;
        args.messages.clear();
        args.file_args.clear();
        args.no_session = false;
        if args.agent_dir.is_none() {
            args.agent_dir = self.inner.config.default_agent_dir.clone();
        }
        let cwd = match cwd_override {
            Some(raw) if !raw.trim().is_empty() => Self::resolve_working_dir(&launch_cwd, raw)?,
            _ => launch_cwd,
        };
        self.build_entry(args, cwd).await
    }

    pub async fn open_session_from_launch(
        &self,
        query: &str,
        mut options: CliArgs,
        launch_cwd: PathBuf,
        custom_session_dir: Option<PathBuf>,
    ) -> Result<(Arc<SessionEntry>, Value, Vec<String>), String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("session_open requires sessionId, sessionPath, or query".into());
        }
        match self.find_live_unique(query).await {
            Ok(Some((entry, state))) => return Ok((entry, state, Vec::new())),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
        let (agent_dir, session_dir, _) = self.launch_dirs(Some(&options), Some(&launch_cwd));
        let path = dipi_session::resolve_session_path(
            query,
            &agent_dir,
            custom_session_dir.as_deref().or(session_dir.as_deref()),
            &launch_cwd,
        )
        .ok_or_else(|| format!("Session not found: {query}"))?;
        let resolved = path.to_string_lossy().to_string();
        options.session = Some(resolved);
        options.session_id = None;
        options.continue_session = false;
        options.resume = false;
        options.fork = None;
        options.name = None;
        options.messages.clear();
        options.file_args.clear();
        options.provider = None;
        options.model = None;
        options.thinking = None;
        options.no_session = false;
        if options.agent_dir.is_none() {
            options.agent_dir = self.inner.config.default_agent_dir.clone();
        }
        self.build_entry(options, launch_cwd).await
    }

    /// Resolve a live session for destructive operations: exact id/path matches
    /// win, and id prefixes are accepted only when unique.
    pub async fn find_live_unique(
        &self,
        query: &str,
    ) -> Result<Option<(Arc<SessionEntry>, Value)>, String> {
        let entries = self.inner.entries.lock().unwrap().clone();
        let mut exact = Vec::new();
        let mut prefix = Vec::new();
        for entry in entries {
            let state = entry.session.get_state().await;
            let sid = state
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let file = state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let file_matches = !file.is_empty()
                && !query.is_empty()
                && (file == query
                    || match (
                        std::fs::canonicalize(file).ok(),
                        std::fs::canonicalize(query).ok(),
                    ) {
                        (Some(a), Some(b)) => a == b,
                        _ => false,
                    });
            if file_matches || sid == query {
                exact.push((entry, state));
            } else if !query.is_empty() && sid.starts_with(query) {
                prefix.push((entry, state));
            }
        }
        if exact.len() == 1 {
            return Ok(Some(exact.remove(0)));
        }
        if exact.len() > 1 {
            return Err(format!(
                "Ambiguous session query '{query}': matches {} live sessions",
                exact.len()
            ));
        }
        if prefix.len() == 1 {
            return Ok(Some(prefix.remove(0)));
        }
        if prefix.len() > 1 {
            return Err(format!(
                "Ambiguous session id prefix '{query}': matches {} live sessions",
                prefix.len()
            ));
        }
        Ok(None)
    }

    pub async fn resolve_live(&self, session_id: &str) -> Option<(Arc<SessionEntry>, Value)> {
        let entries = self.inner.entries.lock().unwrap().clone();
        for entry in entries {
            let state = entry.session.get_state().await;
            let sid = state
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if sid == session_id {
                return Some((entry, state));
            }
        }
        None
    }

    pub async fn ensure_live_target(
        &self,
        session_id: &str,
        session_file: Option<&str>,
        cwd: &str,
    ) -> Option<Arc<SessionEntry>> {
        if let Some((entry, _)) = self.resolve_live(session_id).await {
            return Some(entry);
        }
        let file = session_file?.to_string();
        let cwd_buf = if cwd.trim().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(cwd)
        };
        let args = CliArgs {
            session: Some(file),
            agent_dir: Some(self.inner.agent_dir.clone()),
            ..Default::default()
        };
        let preexisting = self.inner.entries.lock().unwrap().clone();
        match self.build_entry(args, cwd_buf).await {
            Ok((entry, state, _)) => {
                let opened_sid = state.get("sessionId").and_then(Value::as_str).unwrap_or("");
                if opened_sid == session_id {
                    Some(entry)
                } else {
                    // The requested session file belongs to a different
                    // session. Never treat that entry as the requested target,
                    // and drop it from the live index if this call opened it.
                    if !preexisting.iter().any(|e| Arc::ptr_eq(e, &entry)) {
                        let mut entries = self.inner.entries.lock().unwrap();
                        entries.retain(|e| !Arc::ptr_eq(e, &entry));
                    }
                    crate::debug_log_event(
                        "ensure_live_target_mismatch",
                        json!({"sessionId": session_id, "openedSessionId": opened_sid}),
                    );
                    None
                }
            }
            Err(e) => {
                crate::debug_log_event(
                    "ensure_live_failed",
                    json!({"sessionId": session_id, "error": dipi_ai::redact::redact_sensitive(&e)}),
                );
                None
            }
        }
    }

    pub async fn remove_live_by_file(&self, file: &str) {
        if file.is_empty() {
            return;
        }
        let snapshot = self.inner.entries.lock().unwrap().clone();
        let mut matched = Vec::new();
        for entry in snapshot {
            let state = entry.session.get_state().await;
            let candidate = state
                .get("sessionFile")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let matches = !candidate.is_empty()
                && (candidate == file
                    || match (
                        std::fs::canonicalize(candidate),
                        std::fs::canonicalize(file),
                    ) {
                        (Ok(a), Ok(b)) => a == b,
                        _ => false,
                    });
            if matches {
                matched.push(entry);
            }
        }
        if matched.is_empty() {
            return;
        }
        for entry in &matched {
            let _ = entry.session.clear_queue().await;
            let _ = entry.session.abort().await;
            let _ = entry.session.clear_queue().await;
        }
        let mut entries = self.inner.entries.lock().unwrap();
        entries.retain(|entry| !matched.iter().any(|m| Arc::ptr_eq(m, entry)));
    }

    pub async fn delete_live_by_session(&self, session_id: &str) {
        let snapshot = self.inner.entries.lock().unwrap().clone();
        let mut matched = Vec::new();
        for entry in snapshot {
            let state = entry.session.get_state().await;
            if state.get("sessionId").and_then(Value::as_str) == Some(session_id) {
                matched.push(entry);
            }
        }
        if matched.is_empty() {
            return;
        }
        self.inner
            .entries
            .lock()
            .unwrap()
            .retain(|entry| !matched.iter().any(|m| Arc::ptr_eq(m, entry)));
        crate::engine::cleanup_session_control(self.inner.as_ref(), session_id, None).await;
    }

    pub fn subscribe_broadcaster(&self, entry: &Arc<SessionEntry>, sink: Arc<dyn ViewSink>) -> u64 {
        entry.broadcaster.subscribe(sink)
    }

    pub async fn list_live_values(&self) -> Vec<Value> {
        let entries = self.inner.entries.lock().unwrap().clone();
        let mut out = Vec::new();
        for entry in entries {
            let state = entry.session.get_state().await;
            let revision = entry.session.revision();
            let last_assistant_preview = entry
                .session
                .get_last_assistant_text()
                .await
                .map(|text| crate::hub::truncate_text(&text, 2048));
            let first_message = entry
                .session
                .get_first_user_message()
                .await
                .map(|text| crate::hub::truncate_text(&text, 2048))
                .unwrap_or_default();
            out.push(json!({
                "sessionId": state.get("sessionId"),
                "sessionName": state.get("sessionName"),
                "workspaceName": state.get("workspaceName"),
                "sessionFile": state.get("sessionFile"),
                "cwd": state.get("cwd"),
                "created": state.get("sessionCreated"),
                "model": state.get("model"),
                "thinkingLevel": state.get("thinkingLevel"),
                "isStreaming": state.get("isStreaming"),
                "isCompacting": state.get("isCompacting"),
                "messageCount": state.get("messageCount"),
                "pendingMessageCount": state.get("pendingMessageCount"),
                "compaction": state.get("compaction"),
                "revision": revision,
                "lastAssistantTextPreview": last_assistant_preview,
                "firstMessage": first_message,
            }));
        }
        out
    }

    pub async fn sync_leases(&self) {
        let wanted: HashSet<String> = self.inner.store.with_state(|state| {
            let mut wanted: HashSet<String> = HashSet::new();
            for request in state.requests.values() {
                if request.slot_active || !request.is_terminal() {
                    wanted.insert(request.target_session_id.clone());
                }
            }
            for watch in state.watches.values() {
                if watch.is_pending() {
                    for target in &watch.targets {
                        if matches!(target.status.as_str(), "" | "active") {
                            wanted.insert(target.session_id.clone());
                        }
                    }
                }
            }
            wanted
        });
        let mut live_entries = Vec::new();
        for sid in wanted {
            if let Some((entry, _)) = self.resolve_live(&sid).await {
                live_entries.push((sid, entry));
            }
        }
        let mut leases = self.inner.session_leases.lock().unwrap();
        let wanted_ids: HashSet<String> = live_entries.iter().map(|(sid, _)| sid.clone()).collect();
        leases.retain(|sid, _| wanted_ids.contains(sid));
        for (sid, entry) in live_entries {
            // A live session can be evicted and reopened under the same id; a
            // stale guard for the old SessionEntry would keep the old entry
            // pinned while leaving the current entry unleased. Replace any guard
            // that no longer belongs to the resolved entry.
            let current = leases.get(&sid).is_some_and(|guard| guard.is_for(&entry));
            if !current {
                leases.insert(sid, entry.lease());
            }
        }
    }

    pub fn prune_inactive(&self, ttl: Duration) -> usize {
        let snapshot = self.inner.entries.lock().unwrap().clone();
        let removed_entries: Vec<Arc<SessionEntry>> = snapshot
            .into_iter()
            .filter(|entry| {
                let busy = entry.session.is_streaming()
                    || entry.session.is_compacting.load(Ordering::SeqCst)
                    || entry.lease_count() > 0;
                !busy && entry.broadcaster.is_idle_for(ttl)
            })
            .collect();
        if removed_entries.is_empty() {
            return 0;
        }
        let removed = {
            let mut entries = self.inner.entries.lock().unwrap();
            evict_entries(&mut entries, &removed_entries)
        };
        if removed > 0 {
            crate::broadcaster::release_free_memory();
        }
        removed
    }

    pub async fn live_summary(&self, entry: &SessionEntry) -> Value {
        let state = entry.session.get_state().await;
        let last_assistant_preview = entry
            .session
            .get_last_assistant_text()
            .await
            .filter(|text| !text.trim().is_empty())
            .map(|text| crate::hub::truncate_text(&text, 2048));
        let (steering_count, follow_up_count) = entry.session.queue_counts().await;
        json!({
            "sessionId": state.get("sessionId"),
            "sessionName": state.get("sessionName"),
            "workspaceName": state.get("workspaceName"),
            "sessionFile": state.get("sessionFile"),
            "cwd": state.get("cwd"),
            "isStreaming": entry.session.is_streaming(),
            "isCompacting": entry.session.is_compacting.load(Ordering::SeqCst),
            "messageCount": state.get("messageCount"),
            "pendingMessageCount": steering_count + follow_up_count,
            "steeringCount": steering_count,
            "followUpCount": follow_up_count,
            "questionPending": entry.session.has_pending_question(),
            "compaction": state.get("compaction"),
            "revision": entry.session.revision(),
            "lastAssistantTextPreview": last_assistant_preview,
            "model": state.get("model"),
            "thinkingLevel": state.get("thinkingLevel"),
        })
    }

    pub fn policy_action_allowed(&self, req: &Requester, action: &str) -> Result<(), ControlError> {
        if let Requester::Agent { session_id, .. } = req {
            let policy = &self.inner.policy;
            if policy.enabled == Some(false) {
                return Err(ControlError::forbidden(format!(
                    "Session control is disabled for agent session {session_id}"
                )));
            }
            if !policy.allowed_actions.is_empty()
                && !policy
                    .allowed_actions
                    .iter()
                    .any(|a| action_matches(a, action))
            {
                return Err(ControlError::forbidden(format!(
                    "Session control action '{action}' is not allowed"
                )));
            }
        }
        Ok(())
    }

    pub fn policy_target_allowed(&self, req: &Requester, session_id: &str, cwd: &str) -> bool {
        if !req.is_agent() {
            return true;
        }
        let allowed = &self.inner.policy.allowed_targets;
        if allowed.is_empty() {
            return true;
        }
        allowed.iter().any(|pattern| {
            if pattern == "*" || pattern == session_id {
                return true;
            }
            if let Some(path) = pattern.strip_prefix("cwd:") {
                let path = dipi_core::config::expand_tilde(Path::new(path));
                let cwd_path = dipi_core::config::expand_tilde(Path::new(cwd));
                return cwd_path == path || cwd_path.starts_with(&path);
            }
            false
        })
    }

    pub async fn check_target(
        &self,
        req: &Requester,
        action: &str,
        session_id: &str,
        reject_self: bool,
    ) -> Result<(Arc<SessionEntry>, Value), ControlError> {
        self.policy_action_allowed(req, action)?;
        if let Requester::Agent {
            session_id: self_id,
            ..
        } = req
            && reject_self
            && self_id == session_id
        {
            return Err(ControlError::self_target());
        }
        let Some((entry, state)) = self.resolve_live(session_id).await else {
            let snapshot = self.inner.store.snapshot();
            let known_persisted = snapshot
                .requests
                .values()
                .any(|r| r.target_session_id == session_id)
                || snapshot
                    .watches
                    .values()
                    .any(|w| w.targets.iter().any(|t| t.session_id == session_id))
                || dipi_session::resolve_session_path(
                    session_id,
                    &self.inner.agent_dir,
                    None,
                    &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                )
                .is_some();
            return Err(if known_persisted {
                ControlError::not_live(session_id)
            } else {
                ControlError::not_found(session_id)
            });
        };
        let cwd = state.get("cwd").and_then(Value::as_str).unwrap_or("");
        if !self.policy_target_allowed(req, session_id, cwd) {
            return Err(ControlError::forbidden(format!(
                "Session control target {session_id} is not allowed"
            )));
        }
        Ok((entry, state))
    }

    pub async fn caller_origin(&self, req: &Requester) -> (Vec<String>, u32, u32) {
        let Requester::Agent { session_id, .. } = req else {
            return (Vec::new(), 0, 0);
        };
        if let Some((entry, _)) = self.resolve_live(session_id).await
            && let Some(origin) = entry.session.current_origin()
        {
            return (origin.chain, origin.depth, origin.callback_hops);
        }
        (Vec::new(), 0, 0)
    }

    pub async fn check_sync_chain(
        &self,
        req: &Requester,
        target_session_id: &str,
        action: &str,
    ) -> Result<(Vec<String>, u32, u32), ControlError> {
        if req.is_user() {
            return Ok((Vec::new(), 0, 0));
        }
        let Requester::Agent {
            session_id: caller_id,
            ..
        } = req
        else {
            unreachable!()
        };
        let (mut chain, depth, hops) = self.caller_origin(req).await;
        if target_session_id == caller_id || chain.iter().any(|c| c == target_session_id) {
            return Err(ControlError::new(
                "cycle_detected",
                format!("Session cycle detected targeting {target_session_id}"),
            ));
        }
        let next_depth = depth.saturating_add(1);
        if next_depth > self.inner.policy.max_depth() {
            return Err(ControlError::new(
                "max_depth_exceeded",
                format!(
                    "Cross-session call depth exceeds maximum {}",
                    self.inner.policy.max_depth()
                ),
            ));
        }
        if hops >= self.inner.policy.max_callback_hops()
            && matches!(action, "request" | "ask" | "watch")
        {
            return Err(ControlError::new(
                "max_callback_hops_exceeded",
                format!(
                    "Callback hops exceed maximum {}",
                    self.inner.policy.max_callback_hops()
                ),
            ));
        }
        chain.push(caller_id.clone());
        Ok((chain, next_depth, hops))
    }

    pub async fn source_header(&self, req: &Requester) -> String {
        match req {
            Requester::User => "user".into(),
            Requester::Agent { session_id, .. } => {
                let name = if let Some((entry, _)) = self.resolve_live(session_id).await {
                    entry
                        .session
                        .get_session_name()
                        .await
                        .unwrap_or_else(|| "session".into())
                } else {
                    "session".into()
                };
                format!("[dipi session message from {name} ({session_id})]")
            }
        }
    }
}

pub fn resolve_agent_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir.to_path_buf();
    }
    if let Some(env) = dipi_core::config::env_path("DIPI_AGENT_DIR") {
        return env;
    }
    dipi_core::config::default_agent_dir()
}

fn action_matches(pattern: &str, action: &str) -> bool {
    if pattern == "*" || pattern == action {
        return true;
    }
    matches!(
        (pattern, action),
        ("messages", "messages")
            | ("read", "messages")
            | ("read", "read")
            | ("messages", "read")
            | ("watch_cancel", "watch_cancel")
            | ("watch", "watch_cancel")
            | ("watch_list", "watch_list")
            | ("watch", "watch_list")
            | ("request_status", "request_status")
            | ("request", "request_status")
            | ("request_cancel", "request_cancel")
            | ("request", "request_cancel")
    )
}

pub(crate) fn truncate_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated]", &text[..end])
}

pub(crate) fn make_target_spec(session_id: &str) -> TargetSpec {
    TargetSpec {
        session_id: session_id.to_string(),
        since_revision: None,
        since_message_count: None,
    }
}

pub(crate) fn parse_aggregate_targets(
    targets: &[TargetSpec],
    mode: AggregateMode,
    quorum: Option<usize>,
    default_quorum: usize,
) -> Result<(usize, Option<usize>), ControlError> {
    if targets.is_empty() {
        return Err(ControlError::invalid_argument(
            "at least one target is required",
        ));
    }
    let quorum_value = match mode {
        AggregateMode::Quorum => {
            let q = quorum.unwrap_or(default_quorum);
            if q == 0 || q > targets.len() {
                return Err(ControlError::invalid_argument(format!(
                    "quorum must be between 1 and {}",
                    targets.len()
                )));
            }
            Some(q)
        }
        _ => None,
    };
    Ok((targets.len(), quorum_value))
}

#[cfg(test)]
mod prune_inactive_tests {
    use super::*;

    async fn make_entry(hub: &Arc<Hub>, cwd: &Path) -> Arc<SessionEntry> {
        let args = CliArgs {
            no_session: true,
            no_mcp: true,
            no_skills: true,
            no_prompt_templates: true,
            no_context_files: true,
            ..Default::default()
        };
        hub.build_entry(args, cwd.to_path_buf()).await.unwrap().0
    }

    #[tokio::test]
    async fn eviction_keeps_entries_added_after_snapshot() {
        let root = std::env::temp_dir().join(format!(
            "dipi-hub-prune-race-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let agent = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::new(HubConfig {
            default_agent_dir: Some(agent),
            ..Default::default()
        })
        .await
        .unwrap();
        let entry = make_entry(&hub, &cwd).await;
        let added_later = Arc::new(SessionEntry {
            session: entry.session.clone(),
            broadcaster: entry.broadcaster.clone(),
            options: entry.options.clone(),
            cwd: entry.cwd.clone(),
            leases: AtomicUsize::new(0),
        });
        let mut entries = vec![entry.clone(), added_later.clone()];
        let removed = evict_entries(&mut entries, &[entry]);
        assert_eq!(removed, 1);
        assert_eq!(entries.len(), 1);
        assert!(Arc::ptr_eq(&entries[0], &added_later));
        hub.shutdown();
        hub.release_store_lock();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn prune_removes_idle_entry_and_keeps_streaming_entry() {
        let root = std::env::temp_dir().join(format!(
            "dipi-hub-prune-idle-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let agent = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::new(HubConfig {
            default_agent_dir: Some(agent),
            ..Default::default()
        })
        .await
        .unwrap();
        let idle = make_entry(&hub, &cwd).await;
        let busy = make_entry(&hub, &cwd).await;
        busy.session.is_streaming.store(true, Ordering::SeqCst);
        let removed = hub.prune_inactive(Duration::ZERO);
        assert_eq!(removed, 1);
        let entries = hub.inner.entries.lock().unwrap();
        assert!(!entries.iter().any(|e| Arc::ptr_eq(e, &idle)));
        assert!(entries.iter().any(|e| Arc::ptr_eq(e, &busy)));
        drop(entries);
        hub.shutdown();
        hub.release_store_lock();
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod remove_live_by_file_tests {
    use super::*;

    #[tokio::test]
    async fn missing_files_do_not_cross_match_on_remove() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let hub = Hub::new(HubConfig {
            default_agent_dir: Some(agent.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        let session = dipi_session::SessionManager::create(
            &cwd,
            &agent,
            None,
            true,
            Some("missingfile1"),
            None,
        )
        .unwrap();
        let session_path = session.session_file.clone().unwrap();
        drop(session);
        let (entry, _, _) = hub
            .create_session(
                json!({"session": session_path.to_string_lossy()}),
                cwd.to_string_lossy().into_owned(),
            )
            .await
            .unwrap();
        std::fs::remove_file(&session_path).unwrap();
        hub.remove_live_by_file("/definitely/not/the/session.jsonl")
            .await;
        let entries = hub.inner.entries.lock().unwrap();
        assert!(
            entries
                .iter()
                .any(|candidate| Arc::ptr_eq(candidate, &entry)),
            "unrelated live entry with missing file must not be removed"
        );
        drop(entries);
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod lease_replacement_tests {
    use super::*;

    #[tokio::test]
    async fn sync_leases_replaces_stale_guard_for_reopened_entry() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let session = dipi_session::SessionManager::create(
            &cwd,
            &agent,
            None,
            true,
            Some("lease-session"),
            None,
        )
        .unwrap();
        let session_path = session.session_file.clone().unwrap();
        let sid = session.session_id.clone();
        drop(session);
        let hub = Hub::new(HubConfig {
            default_agent_dir: Some(agent.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        let (old, state, _) = hub
            .create_session(
                json!({"session": session_path.to_string_lossy()}),
                cwd.to_string_lossy().into_owned(),
            )
            .await
            .unwrap();
        assert_eq!(state["sessionId"], sid);
        let watch = hub
            .watch(
                &Requester::User,
                dipi_session_api::WatchRequest {
                    targets: vec![TargetSpec {
                        session_id: sid.clone(),
                        since_revision: None,
                        since_message_count: None,
                    }],
                    mode: AggregateMode::All,
                    quorum: None,
                    until: dipi_session_api::WaitUntil::RevisionChanged,
                    timeout_ms: Some(60_000),
                    notify: dipi_session_api::NotifyMode::None,
                    on_target_error: None,
                    owner_session_id: None,
                },
            )
            .await
            .unwrap();
        assert!(watch.watch_id.is_some());
        assert_eq!(old.lease_count(), 1);

        // Simulate pruning/reopen of the same session file under the same id.
        {
            let mut entries = hub.inner.entries.lock().unwrap();
            entries.retain(|entry| !Arc::ptr_eq(entry, &old));
        }
        let args = CliArgs {
            session: Some(session_path.to_string_lossy().into_owned()),
            no_mcp: true,
            no_skills: true,
            no_prompt_templates: true,
            no_context_files: true,
            ..Default::default()
        };
        let (reopened, _, _) = hub.build_entry(args, cwd.clone()).await.unwrap();
        assert_ne!(Arc::as_ptr(&reopened), Arc::as_ptr(&old));
        assert_eq!(reopened.lease_count(), 0);

        hub.sync_leases().await;
        assert_eq!(reopened.lease_count(), 1);
        assert_eq!(old.lease_count(), 0);
        assert_eq!(hub.prune_inactive(Duration::ZERO), 0);

        // Clean up watch, stop hub and remove temp files.
        let _ = hub
            .watch_cancel(&Requester::User, &watch.watch_id.unwrap())
            .await;
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}

#[cfg(test)]
mod ensure_live_target_tests {
    use super::*;

    #[tokio::test]
    async fn mismatched_session_file_is_rejected_and_not_indexed() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let other = dipi_session::SessionManager::create(
            &cwd,
            &agent,
            None,
            true,
            Some("other-session"),
            None,
        )
        .unwrap();
        let other_path = other
            .session_file
            .clone()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        drop(other);
        let hub = Hub::new(HubConfig {
            default_agent_dir: Some(agent.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
        let result = hub
            .ensure_live_target("requested-sid", Some(&other_path), &cwd.to_string_lossy())
            .await;
        assert!(result.is_none(), "wrong session id must not be returned");
        assert!(
            hub.inner.entries.lock().unwrap().is_empty(),
            "wrong file opened for target must not stay indexed"
        );

        // When the wrong session is already live for its own id, reject without evicting it.
        let live = hub
            .create_session(
                json!({"session": other_path}),
                cwd.to_string_lossy().into_owned(),
            )
            .await
            .unwrap()
            .0;
        let result = hub
            .ensure_live_target("requested-sid", Some(&other_path), &cwd.to_string_lossy())
            .await;
        assert!(result.is_none());
        let entries = hub.inner.entries.lock().unwrap();
        assert!(
            entries.iter().any(|e| Arc::ptr_eq(e, &live)),
            "existing live session for another id must remain indexed"
        );
        drop(entries);
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);
        let _ = std::fs::remove_dir_all(root.path());
    }
}
