use crate::context::*;
use crate::paths::*;
use crate::types::*;
use dipi_ai::types::{AgentMessage, Usage};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub fn load_raw_entries(path: &Path) -> Result<Vec<Value>, String> {
    load_raw_entries_limited(path, crate::catalog::MAX_SESSION_LINE_BYTES)
}

pub(crate) fn load_raw_entries_limited(path: &Path, max_line: usize) -> Result<Vec<Value>, String> {
    let invalid = || {
        format!(
            "Session file is not a valid dipi session: {}",
            path.display()
        )
    };
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = std::io::BufReader::new(file);
    let mut values = Vec::new();
    let mut header_seen = false;
    loop {
        let next = dipi_ai::util::read_capped_line(&mut reader, max_line)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let Some((bytes, actual_len, _)) = next else {
            break;
        };
        if actual_len > max_line {
            if !header_seen {
                return Err(invalid());
            }
            continue;
        }
        let line = match String::from_utf8(bytes) {
            Ok(line) => line,
            Err(_) => {
                if !header_seen {
                    return Err(invalid());
                }
                continue;
            }
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value = match serde_json::from_str::<Value>(line) {
            Ok(value) => value,
            Err(_) => {
                if !header_seen {
                    return Err(invalid());
                }
                continue;
            }
        };
        if !header_seen {
            if value.get("type").and_then(|v| v.as_str()) != Some("session")
                || SessionHeader::from_value(&value).is_none()
            {
                return Err(invalid());
            }
            header_seen = true;
        }
        values.push(value);
    }
    if !header_seen || values.is_empty() {
        return Err(invalid());
    }
    Ok(values)
}

pub fn migrate_entries_to_current(values: &mut [Value]) -> bool {
    let version = values
        .first()
        .and_then(|v| v.get("version"))
        .and_then(|v| v.as_u64())
        .unwrap_or(1) as u32;
    if version >= CURRENT_SESSION_VERSION {
        return false;
    }
    if version < 2 {
        let mut ids: HashSet<String> = HashSet::new();
        let mut prev_id: Option<String> = None;
        for value in values.iter_mut() {
            if value.get("type").and_then(|v| v.as_str()) == Some("session") {
                value["version"] = json!(2);
                continue;
            }
            let Some(obj) = value.as_object_mut() else {
                continue;
            };
            if !obj.contains_key("id") {
                let id = generate_id(|candidate| ids.contains(candidate));
                ids.insert(id.clone());
                obj.insert("id".into(), json!(id));
                obj.insert(
                    "parentId".into(),
                    prev_id.clone().map(Value::String).unwrap_or(Value::Null),
                );
                prev_id = obj
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
            } else if let Some(id) = obj.get("id").and_then(|v| v.as_str()) {
                ids.insert(id.to_string());
                prev_id = Some(id.to_string());
            }
        }
        // Convert firstKeptEntryIndex on compaction entries (index includes the header).
        let snapshot: Vec<Value> = values.to_vec();
        for value in values.iter_mut() {
            if value.get("type").and_then(|v| v.as_str()) == Some("compaction")
                && let Some(idx) = value.get("firstKeptEntryIndex").and_then(|v| v.as_u64())
            {
                if let Some(target) = snapshot.get(idx as usize)
                    && target.get("type").and_then(|v| v.as_str()) != Some("session")
                    && let Some(id) = target.get("id").and_then(|v| v.as_str())
                {
                    value["firstKeptEntryId"] = json!(id);
                }
                if let Some(obj) = value.as_object_mut() {
                    obj.remove("firstKeptEntryIndex");
                }
            }
        }
    }
    let version = values
        .first()
        .and_then(|v| v.get("version"))
        .and_then(|v| v.as_u64())
        .unwrap_or(2) as u32;
    if version < 3 {
        for value in values.iter_mut() {
            if value.get("type").and_then(|v| v.as_str()) == Some("session") {
                value["version"] = json!(3);
                continue;
            }
            if value.get("type").and_then(|v| v.as_str()) == Some("message")
                && let Some(msg) = value.get_mut("message").and_then(|m| m.as_object_mut())
                && msg.get("role").and_then(|v| v.as_str()) == Some("hookMessage")
            {
                msg.insert("role".into(), json!("custom"));
            }
        }
    }
    true
}

pub struct SessionManager {
    pub cwd: PathBuf,
    pub session_dir: PathBuf,
    pub session_file: Option<PathBuf>,
    pub session_id: String,
    pub header: SessionHeader,
    pub entries: Vec<SessionEntry>,
    pub leaf_id: Option<String>,
    pub persist: bool,
    pub flushed: bool,
    pub migrated: bool,
    pub agent_dir: PathBuf,
    pub custom_session_dir: Option<PathBuf>,
    pub(crate) pruned_entries: bool,
    pub(crate) pruned_stats: HistoryAggregate,
    pub(crate) pruned_thinking_level: Option<String>,
    pub(crate) pruned_model: Option<(String, String)>,
    pub(crate) pruned_session_name: Option<Option<String>>,
    pub(crate) pruned_last_assistant_text: Option<String>,
    pub(crate) pruned_first_user_message: Option<String>,
}

impl SessionManager {
    pub fn create(
        cwd: &Path,
        agent_dir: &Path,
        custom_session_dir: Option<&Path>,
        persist: bool,
        id: Option<&str>,
        parent_session: Option<&str>,
    ) -> Result<Self, String> {
        if let Some(id) = id {
            assert_valid_session_id(id)?;
        }
        let cwd = normalize_session_cwd(cwd);
        let custom = custom_session_dir.map(|p| normalize_path(p, &cwd));
        let session_dir = custom
            .clone()
            .unwrap_or_else(|| default_session_dir(agent_dir, &cwd));
        let session_id = id.map(|s| s.to_string()).unwrap_or_else(new_session_uuid);
        let timestamp = now_iso();
        let session_file = if persist {
            Some(session_dir.join(format!("{}_{}.jsonl", file_timestamp(), session_id)))
        } else {
            None
        };
        let header = SessionHeader {
            version: CURRENT_SESSION_VERSION,
            id: session_id.clone(),
            timestamp,
            cwd: cwd.to_string_lossy().into_owned(),
            parent_session: parent_session.map(|s| s.to_string()),
            extra: Map::new(),
        };
        let mut manager = Self {
            cwd,
            session_dir,
            session_file,
            session_id,
            header,
            entries: Vec::new(),
            leaf_id: None,
            persist,
            flushed: false,
            migrated: false,
            agent_dir: agent_dir.to_path_buf(),
            custom_session_dir: custom,
            pruned_entries: false,
            pruned_stats: HistoryAggregate::default(),
            pruned_thinking_level: None,
            pruned_model: None,
            pruned_session_name: None,
            pruned_last_assistant_text: None,
            pruned_first_user_message: None,
        };
        manager.persist_new_header()?;
        Ok(manager)
    }

    fn persist_new_header(&mut self) -> Result<(), String> {
        if self.persist {
            self.rewrite_file()?;
            self.flushed = true;
        }
        Ok(())
    }

    pub fn open(
        path: &Path,
        agent_dir: &Path,
        custom_session_dir: Option<&Path>,
        persist: bool,
    ) -> Result<Self, String> {
        let resolved = normalize_path(path, Path::new("."));
        let mut values = load_raw_entries(&resolved)?;
        let migrated = migrate_entries_to_current(&mut values);
        let header = SessionHeader::from_value(&values[0]).ok_or_else(|| {
            format!(
                "Session file is not a valid dipi session: {}",
                resolved.display()
            )
        })?;
        let header = SessionHeader {
            version: CURRENT_SESSION_VERSION,
            ..header
        };
        let entries: Vec<SessionEntry> = values
            .into_iter()
            .skip(1)
            .filter_map(SessionEntry::from_value_owned)
            .collect();
        let leaf_id = entries.last().map(|e| e.id.clone());
        let cwd = if header.cwd.is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            normalize_session_cwd(Path::new(&header.cwd))
        };
        let custom = custom_session_dir.map(|p| normalize_path(p, &cwd));
        let session_dir = custom
            .clone()
            .unwrap_or_else(|| default_session_dir(agent_dir, &cwd));
        Ok(Self {
            cwd,
            session_dir,
            session_file: Some(resolved),
            session_id: header.id.clone(),
            header,
            entries,
            leaf_id,
            persist,
            flushed: true,
            migrated,
            agent_dir: agent_dir.to_path_buf(),
            custom_session_dir: custom,
            pruned_entries: false,
            pruned_stats: HistoryAggregate::default(),
            pruned_thinking_level: None,
            pruned_model: None,
            pruned_session_name: None,
            pruned_last_assistant_text: None,
            pruned_first_user_message: None,
        })
    }

    pub fn path_string(&self) -> Option<String> {
        self.session_file
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
    }

    /// Update the session working-directory attribute in memory. Call
    /// `persist_snapshot` after any dependent session entries are refreshed to
    /// write the updated header/entries back to the JSONL file.
    pub fn set_cwd(&mut self, cwd: &Path) -> Result<(), String> {
        let normalized = normalize_path(cwd, &self.cwd);
        if !normalized.is_dir() {
            return Err(format!(
                "Working directory does not exist: {}",
                normalized.display()
            ));
        }
        self.cwd = normalized.clone();
        self.header.cwd = normalized.to_string_lossy().into_owned();
        Ok(())
    }

    /// Rewrite the session file after in-place metadata/system-message changes
    /// (currently working-directory changes).
    pub fn persist_snapshot(&mut self) -> Result<(), String> {
        if self.persist && self.session_file.is_some() && (self.flushed || self.has_conversation())
        {
            self.rewrite_file()?;
            self.flushed = true;
            self.migrated = false;
        }
        Ok(())
    }

    fn has_conversation(&self) -> bool {
        self.entries.iter().any(|e| {
            e.kind == "message" && matches!(entry_message_role(e), Some("user" | "assistant"))
        })
    }

    fn write_session_file(
        path: &Path,
        header: &SessionHeader,
        entries: &[SessionEntry],
    ) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            dipi_ai::util::ensure_private_dir(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut out = String::new();
        out.push_str(&serde_json::to_string(&header.to_value()).unwrap_or_default());
        out.push('\n');
        for entry in entries {
            out.push_str(&serde_json::to_string(&entry.to_value()).unwrap_or_default());
            out.push('\n');
        }
        dipi_ai::util::write_private_file_atomic(path, out.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn rewrite_file(&self) -> Result<(), String> {
        let Some(path) = &self.session_file else {
            return Ok(());
        };
        if !self.persist {
            return Ok(());
        }
        let full_entries;
        let entries: &[SessionEntry] = if self.pruned_entries {
            full_entries = self.try_load_all_entries()?;
            &full_entries
        } else {
            &self.entries
        };
        Self::write_session_file(path, &self.header, entries)
    }

    pub(crate) fn load_all_entries(&self) -> Vec<SessionEntry> {
        self.try_load_all_entries()
            .unwrap_or_else(|_| self.entries.clone())
    }

    pub(crate) fn try_load_all_entries(&self) -> Result<Vec<SessionEntry>, String> {
        if !self.pruned_entries {
            return Ok(self.entries.clone());
        }
        let Some(path) = &self.session_file else {
            return Ok(self.entries.clone());
        };
        let values = load_raw_entries(path)?;
        let mut full: Vec<SessionEntry> = values
            .into_iter()
            .skip(1)
            .filter_map(SessionEntry::from_value_owned)
            .collect();
        for entry in &self.entries {
            if let Some(slot) = full.iter_mut().find(|candidate| candidate.id == entry.id) {
                *slot = entry.clone();
            } else {
                full.push(entry.clone());
            }
        }
        Ok(full)
    }

    /// Drop entries before the compaction retention window from memory while
    /// keeping them on disk for branching/fork/tree recovery on demand. This
    /// bounds in-memory history to the post-compaction working set.
    pub fn prune_history_before(&mut self, first_kept_id: &str) {
        if !self.persist || self.session_file.is_none() {
            return;
        }
        let Some(cut) = self.entries.iter().position(|e| e.id == first_kept_id) else {
            return;
        };
        if cut == 0 {
            return;
        }
        let removed: Vec<SessionEntry> = self.entries.drain(..cut).collect();
        for entry in &removed {
            accumulate_entry_stats(entry, &mut self.pruned_stats);
            match entry.kind.as_str() {
                "session_info" => {
                    self.pruned_session_name = Some(
                        entry
                            .get_str("name")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string),
                    );
                }
                "thinking_level_change" => {
                    if let Some(level) = entry.get_str("thinkingLevel") {
                        self.pruned_thinking_level = Some(level.to_string());
                    }
                }
                "model_change" => {
                    if let Some(provider) = entry.get_str("provider")
                        && let Some(model_id) = entry.get_str("modelId")
                    {
                        self.pruned_model = Some((provider.to_string(), model_id.to_string()));
                    }
                }
                _ => {}
            }
            if self.pruned_first_user_message.is_none()
                && let Some(AgentMessage::User(user)) = entry.message()
            {
                let text = user.content.text();
                if !text.trim().is_empty() {
                    self.pruned_first_user_message = Some(text);
                }
            }
            if let Some(AgentMessage::Assistant(assistant)) = entry.message() {
                let text = assistant.text();
                if !text.trim().is_empty() {
                    self.pruned_last_assistant_text = Some(text);
                }
                if !assistant.provider.is_empty() && !assistant.model.is_empty() {
                    self.pruned_model = Some((assistant.provider.clone(), assistant.model.clone()));
                }
            }
        }
        self.pruned_entries = true;
    }

    fn reset_pruned_state(&mut self) {
        self.pruned_entries = false;
        self.pruned_stats = HistoryAggregate::default();
        self.pruned_thinking_level = None;
        self.pruned_model = None;
        self.pruned_session_name = None;
        self.pruned_last_assistant_text = None;
        self.pruned_first_user_message = None;
    }

    fn persist_entry(&mut self, entry: &SessionEntry) -> Result<(), String> {
        if !self.persist {
            return Ok(());
        }
        let Some(path) = self.session_file.clone() else {
            return Ok(());
        };
        if !self.flushed {
            if !self.has_conversation() {
                return Ok(());
            }
            if let Some(parent) = path.parent() {
                dipi_ai::util::ensure_private_dir(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let mut out = String::new();
            out.push_str(&serde_json::to_string(&self.header.to_value()).unwrap_or_default());
            out.push('\n');
            for e in &self.entries {
                out.push_str(&serde_json::to_string(&e.to_value()).unwrap_or_default());
                out.push('\n');
            }
            dipi_ai::util::write_private_file_atomic(&path, out.as_bytes())
                .map_err(|e| format!("{}: {e}", path.display()))?;
            self.flushed = true;
            return Ok(());
        }
        if self.migrated {
            self.rewrite_file()?;
            self.migrated = false;
            return Ok(());
        }
        let line = format!(
            "{}\n",
            serde_json::to_string(&entry.to_value()).unwrap_or_default()
        );
        dipi_ai::util::append_private_line(&path, line.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn append_raw(
        &mut self,
        kind: &str,
        fields: Map<String, Value>,
    ) -> Result<SessionEntry, String> {
        let id = generate_id(|candidate| self.entries.iter().any(|entry| entry.id == candidate));
        let entry = SessionEntry {
            kind: kind.to_string(),
            id,
            parent_id: self.leaf_id.clone(),
            timestamp: now_iso(),
            fields,
        };
        let previous_leaf = self.leaf_id.clone();
        self.entries.push(entry.clone());
        self.leaf_id = Some(entry.id.clone());
        if let Err(e) = self.persist_entry(&entry) {
            self.entries.pop();
            self.leaf_id = previous_leaf;
            return Err(e);
        }
        Ok(entry)
    }

    pub fn append_message(&mut self, message: &AgentMessage) -> Result<SessionEntry, String> {
        let value = serde_json::to_value(message).map_err(|e| e.to_string())?;
        let mut fields = Map::new();
        fields.insert("message".into(), value);
        self.append_raw("message", fields)
    }

    pub fn append_model_change(
        &mut self,
        provider: &str,
        model_id: &str,
    ) -> Result<SessionEntry, String> {
        let mut fields = Map::new();
        fields.insert("provider".into(), json!(provider));
        fields.insert("modelId".into(), json!(model_id));
        self.append_raw("model_change", fields)
    }

    pub fn append_thinking_level_change(&mut self, level: &str) -> Result<SessionEntry, String> {
        let mut fields = Map::new();
        fields.insert("thinkingLevel".into(), json!(level));
        self.append_raw("thinking_level_change", fields)
    }

    pub fn append_session_info(&mut self, name: Option<&str>) -> Result<SessionEntry, String> {
        let mut fields = Map::new();
        if let Some(n) = name {
            fields.insert("name".into(), json!(n));
        }
        self.append_raw("session_info", fields)
    }

    pub fn append_compaction(
        &mut self,
        summary: &str,
        first_kept_id: &str,
        tokens_before: u64,
        usage: Option<&Usage>,
        details: Option<Value>,
        system_message: Option<Value>,
    ) -> Result<SessionEntry, String> {
        let mut fields = Map::new();
        fields.insert("summary".into(), json!(summary));
        fields.insert("firstKeptEntryId".into(), json!(first_kept_id));
        fields.insert("tokensBefore".into(), json!(tokens_before));
        if let Some(u) = usage {
            fields.insert(
                "usage".into(),
                serde_json::to_value(u).unwrap_or(Value::Null),
            );
        }
        if let Some(d) = details {
            fields.insert("details".into(), d);
        }
        if let Some(sm) = system_message {
            fields.insert("systemMessage".into(), sm);
        }
        self.append_raw("compaction", fields)
    }

    pub fn append_compaction_retain_none(
        &mut self,
        summary: &str,
        tokens_before: u64,
        usage: Option<&Usage>,
        details: Option<Value>,
        system_message: Option<Value>,
    ) -> Result<SessionEntry, String> {
        let id = generate_id(|candidate| self.entries.iter().any(|entry| entry.id == candidate));
        let mut fields = Map::new();
        fields.insert("summary".into(), json!(summary));
        fields.insert("firstKeptEntryId".into(), json!(id));
        fields.insert("tokensBefore".into(), json!(tokens_before));
        if let Some(u) = usage {
            fields.insert(
                "usage".into(),
                serde_json::to_value(u).unwrap_or(Value::Null),
            );
        }
        if let Some(d) = details {
            fields.insert("details".into(), d);
        }
        if let Some(sm) = system_message {
            fields.insert("systemMessage".into(), sm);
        }
        let entry = SessionEntry {
            kind: "compaction".into(),
            id,
            parent_id: self.leaf_id.clone(),
            timestamp: now_iso(),
            fields,
        };
        let previous_leaf = self.leaf_id.clone();
        self.entries.push(entry.clone());
        self.leaf_id = Some(entry.id.clone());
        if let Err(e) = self.persist_entry(&entry) {
            self.entries.pop();
            self.leaf_id = previous_leaf;
            return Err(e);
        }
        Ok(entry)
    }

    pub fn new_session(
        &mut self,
        id: Option<&str>,
        parent_session: Option<&str>,
    ) -> Result<(), String> {
        if let Some(id) = id {
            assert_valid_session_id(id)?;
        }
        let session_id = id.map(|s| s.to_string()).unwrap_or_else(new_session_uuid);
        let timestamp = now_iso();
        let session_dir = self
            .custom_session_dir
            .clone()
            .unwrap_or_else(|| default_session_dir(&self.agent_dir, &self.cwd));
        let session_file = if self.persist {
            Some(session_dir.join(format!("{}_{}.jsonl", file_timestamp(), session_id)))
        } else {
            None
        };
        let header = SessionHeader {
            version: CURRENT_SESSION_VERSION,
            id: session_id.clone(),
            timestamp,
            cwd: self.cwd.to_string_lossy().into_owned(),
            parent_session: parent_session.map(|s| s.to_string()),
            extra: Map::new(),
        };
        if self.persist {
            let path = session_file.as_ref().expect("persisted new session path");
            Self::write_session_file(path, &header, &[])?;
        }
        // Commit in-memory state only after the new header is persisted.
        self.session_id = session_id;
        self.session_dir = session_dir;
        self.session_file = session_file;
        self.header = header;
        self.entries.clear();
        self.leaf_id = None;
        self.flushed = self.persist;
        self.migrated = false;
        self.reset_pruned_state();
        Ok(())
    }
    pub fn create_branched_session(
        &mut self,
        leaf_id: &str,
        new_id: Option<&str>,
    ) -> Result<PathBuf, String> {
        if !self.persist {
            return Err("Cannot fork or clone a non-persisted session".into());
        }
        if let Some(id) = new_id {
            assert_valid_session_id(id)?;
        }
        let path = self.try_get_branch(leaf_id)?;
        if path.is_empty() {
            return Err(format!("Entry {leaf_id} not found"));
        }
        let previous_file = self.session_file.clone();
        let new_session_id = new_id
            .map(|s| s.to_string())
            .unwrap_or_else(new_session_uuid);
        let timestamp = now_iso();
        let filename = format!("{}_{}.jsonl", file_timestamp(), new_session_id);
        let session_dir = self
            .custom_session_dir
            .clone()
            .unwrap_or_else(|| default_session_dir(&self.agent_dir, &self.cwd));
        let new_file = session_dir.join(filename);
        let header = SessionHeader {
            version: CURRENT_SESSION_VERSION,
            id: new_session_id.clone(),
            timestamp,
            cwd: self.cwd.to_string_lossy().into_owned(),
            parent_session: if self.persist {
                previous_file
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
            } else {
                None
            },
            extra: Map::new(),
        };
        let entries: Vec<SessionEntry> =
            path.iter().filter(|e| e.kind != "label").cloned().collect();
        if self.persist {
            Self::write_session_file(&new_file, &header, &entries)?;
        }
        // Commit in-memory state only after the new file is persisted.
        self.header = header;
        self.session_id = new_session_id;
        self.session_dir = session_dir;
        self.session_file = Some(new_file.clone());
        self.entries = entries;
        self.leaf_id = self.entries.last().map(|e| e.id.clone());
        self.flushed = self.persist;
        self.migrated = false;
        self.reset_pruned_state();
        Ok(new_file)
    }

    pub fn fork_from_file(
        source_path: &Path,
        target_cwd: &Path,
        agent_dir: &Path,
        custom_session_dir: Option<&Path>,
        new_id: Option<&str>,
    ) -> Result<Self, String> {
        if let Some(id) = new_id {
            assert_valid_session_id(id)?;
        }
        let mut values = load_raw_entries(source_path)?;
        migrate_entries_to_current(&mut values);
        let target_cwd = normalize_session_cwd(target_cwd);
        let new_session_id = new_id
            .map(|s| s.to_string())
            .unwrap_or_else(new_session_uuid);
        let custom = custom_session_dir.map(|p| normalize_path(p, &target_cwd));
        let session_dir = custom
            .clone()
            .unwrap_or_else(|| default_session_dir(agent_dir, &target_cwd));
        let new_file = session_dir.join(format!("{}_{}.jsonl", file_timestamp(), new_session_id));
        let resolved_source = normalize_path(source_path, Path::new("."));
        let header = SessionHeader {
            version: CURRENT_SESSION_VERSION,
            id: new_session_id.clone(),
            timestamp: now_iso(),
            cwd: target_cwd.to_string_lossy().into_owned(),
            parent_session: Some(resolved_source.to_string_lossy().into_owned()),
            extra: Map::new(),
        };
        let entries: Vec<SessionEntry> = values
            .into_iter()
            .skip(1)
            .filter_map(SessionEntry::from_value_owned)
            .collect();
        if let Some(parent) = new_file.parent() {
            dipi_ai::util::ensure_private_dir(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut out = String::new();
        out.push_str(&serde_json::to_string(&header.to_value()).unwrap_or_default());
        out.push('\n');
        for entry in &entries {
            out.push_str(&serde_json::to_string(&entry.to_value()).unwrap_or_default());
            out.push('\n');
        }
        dipi_ai::util::write_private_file_atomic(&new_file, out.as_bytes())
            .map_err(|e| format!("{}: {e}", new_file.display()))?;
        let leaf_id = entries.last().map(|e| e.id.clone());
        Ok(Self {
            cwd: target_cwd,
            session_dir,
            session_file: Some(new_file),
            session_id: new_session_id,
            header,
            entries,
            leaf_id,
            persist: true,
            flushed: true,
            migrated: false,
            agent_dir: agent_dir.to_path_buf(),
            custom_session_dir: custom,
            pruned_entries: false,
            pruned_stats: HistoryAggregate::default(),
            pruned_thinking_level: None,
            pruned_model: None,
            pruned_session_name: None,
            pruned_last_assistant_text: None,
            pruned_first_user_message: None,
        })
    }
}

#[cfg(test)]
mod line_cap_tests {
    use super::*;

    #[test]
    fn load_raw_entries_skips_oversized_lines_and_rejects_oversized_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let header = json!({"type": "session", "version": 3, "id": "s1", "cwd": "/tmp"});
        let long_line = format!("{{\"type\":\"message\",\"pad\":\"{}\"}}", "x".repeat(200));
        let message = json!({"type": "message", "id": "e1", "message": {"role": "user", "content": "ok", "timestamp": 1}});
        std::fs::write(&path, format!("{header}\n{long_line}\n{message}\n")).unwrap();
        let loaded = load_raw_entries_limited(&path, 120).unwrap();
        assert_eq!(loaded.len(), 2, "{loaded:?}");
        assert_eq!(loaded[1]["id"], "e1");

        let header_path = dir.path().join("huge-header.jsonl");
        std::fs::write(
            &header_path,
            format!(
                "{{\"type\":\"session\",\"id\":\"s1\",\"pad\":\"{}\"}}\n",
                "x".repeat(200)
            ),
        )
        .unwrap();
        assert!(load_raw_entries_limited(&header_path, 120).is_err());

        let malformed_pre_header = dir.path().join("malformed-preheader.jsonl");
        std::fs::write(&malformed_pre_header, format!("not json\n{header}\n")).unwrap();
        assert!(load_raw_entries_limited(&malformed_pre_header, 1024).is_err());

        let invalid_utf8_after_header = dir.path().join("invalid-utf8.jsonl");
        let mut raw = format!("{header}\n").into_bytes();
        raw.extend_from_slice(b"{\"type\":\"message\",\"pad\":\"");
        raw.push(0xff);
        raw.extend_from_slice(b"\"}\n");
        raw.extend_from_slice(format!("{message}\n").as_bytes());
        std::fs::write(&invalid_utf8_after_header, raw).unwrap();
        let loaded = load_raw_entries_limited(&invalid_utf8_after_header, 1024).unwrap();
        assert_eq!(loaded.len(), 2, "{loaded:?}");
        assert_eq!(loaded[1]["id"], "e1");
    }
}

#[cfg(test)]
mod eleventh_branch_integrity_tests {
    use super::*;
    use dipi_ai::types::AgentMessage;

    #[test]
    fn branch_creation_fails_closed_when_pruned_history_cannot_reload() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        let cwd = dir.path().join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let mut manager = SessionManager::create(&cwd, &agent, None, true, None, None).unwrap();
        manager
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "old",
            )))
            .unwrap();
        let keep = manager
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "keep",
            )))
            .unwrap();
        manager.prune_history_before(&keep.id);
        let original_file = manager.session_file.clone().unwrap();
        std::fs::remove_file(&original_file).unwrap();
        let err = manager
            .create_branched_session(&keep.id, Some("branch1"))
            .unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(manager.session_file, Some(original_file));
        assert_ne!(manager.session_id, "branch1");
    }

    #[test]
    fn branched_session_updates_session_dir_after_cwd_change() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        let cwd = dir.path().join("cwd");
        let other = dir.path().join("other");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let mut manager = SessionManager::create(&cwd, &agent, None, true, None, None).unwrap();
        let entry = manager
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text("x")))
            .unwrap();
        manager.set_cwd(&other).unwrap();
        let file = manager
            .create_branched_session(&entry.id, Some("branch2"))
            .unwrap();
        assert_eq!(manager.session_dir, file.parent().unwrap().to_path_buf());
        assert_eq!(manager.session_file.as_ref(), Some(&file));
    }

    #[test]
    fn persist_snapshot_clears_migrated_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.jsonl");
        let header = json!({"type":"session","version":2,"id":"legacy1","timestamp":"2020-01-01T00:00:00.000Z","cwd":"/tmp"});
        let msg = json!({"type":"message","id":"m1","parentId":null,"timestamp":"2020-01-01T00:00:00.000Z","message":{"role":"user","content":"hi","timestamp":1}});
        std::fs::write(&path, format!("{header}\n{msg}\n")).unwrap();
        let mut manager = SessionManager::open(&path, dir.path(), None, true).unwrap();
        assert!(manager.migrated);
        manager.persist_snapshot().unwrap();
        assert!(!manager.migrated);
    }
}
