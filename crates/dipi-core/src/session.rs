use crate::config::normalize_path;
use dipi_ai::types::{
    AgentMessage, AssistantMessage, BranchSummaryMessage, CompactionSummaryMessage, ContentBlock,
    CustomMessage, MessageContent, SystemMessage, ToolResultMessage, Usage, UserMessage, now_ms,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const CURRENT_SESSION_VERSION: u32 = 3;

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn generate_id(mut exists: impl FnMut(&str) -> bool) -> String {
    for _ in 0..100 {
        let id = Uuid::new_v4().to_string().replace('-', "");
        let short = id[..8].to_string();
        if !exists(&short) {
            return short;
        }
    }
    Uuid::new_v4().to_string()
}

fn new_session_uuid() -> String {
    Uuid::now_v7().to_string()
}

pub fn assert_valid_session_id(id: &str) -> Result<(), String> {
    let bytes = id.as_bytes();
    if bytes.is_empty() {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".into());
    }
    let is_alnum = |b: u8| b.is_ascii_alphanumeric();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".into());
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_' || *b == b'.')
    {
        return Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".into());
    }
    Ok(())
}

fn encode_cwd(cwd: &str) -> String {
    let stripped = cwd.trim_start_matches(['/', '\\']);
    let replaced = stripped.replace(['/', '\\', ':'], "-");
    format!("--{replaced}--")
}

pub fn default_session_dir(agent_dir: &Path, cwd: &Path) -> PathBuf {
    agent_dir
        .join("sessions")
        .join(encode_cwd(&normalize_path(cwd, cwd).to_string_lossy()))
}

fn file_timestamp() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H-%M-%S-%3fZ")
        .to_string()
}

#[derive(Debug, Clone)]
pub struct SessionHeader {
    pub version: u32,
    pub id: String,
    pub timestamp: String,
    pub cwd: String,
    pub parent_session: Option<String>,
    pub extra: Map<String, Value>,
}

impl SessionHeader {
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("type".into(), json!("session"));
        map.insert("version".into(), json!(self.version));
        map.insert("id".into(), json!(self.id));
        map.insert("timestamp".into(), json!(self.timestamp));
        map.insert("cwd".into(), json!(self.cwd));
        if let Some(parent) = &self.parent_session {
            map.insert("parentSession".into(), json!(parent));
        }
        for (k, v) in &self.extra {
            if !map.contains_key(k) {
                map.insert(k.clone(), v.clone());
            }
        }
        Value::Object(map)
    }

    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        if obj.get("type").and_then(|v| v.as_str()) != Some("session") {
            return None;
        }
        let id = obj.get("id").and_then(|v| v.as_str())?.to_string();
        let version = obj.get("version").and_then(|v| v.as_u64());
        let version = version.unwrap_or(1) as u32;
        let timestamp = obj
            .get("timestamp")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let cwd = obj
            .get("cwd")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let parent_session = obj
            .get("parentSession")
            .or_else(|| obj.get("branchedFrom"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let mut extra = Map::new();
        for (k, v) in obj {
            if !matches!(
                k.as_str(),
                "type" | "version" | "id" | "timestamp" | "cwd" | "parentSession" | "branchedFrom"
            ) {
                extra.insert(k.clone(), v.clone());
            }
        }
        Some(Self {
            version,
            id,
            timestamp,
            cwd,
            parent_session,
            extra,
        })
    }
}

#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub kind: String,
    pub id: String,
    pub parent_id: Option<String>,
    pub timestamp: String,
    pub fields: Map<String, Value>,
}

impl SessionEntry {
    pub fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let kind = obj.get("type").and_then(|v| v.as_str())?.to_string();
        if kind == "session" {
            return None;
        }
        let id = obj.get("id").and_then(|v| v.as_str())?.to_string();
        let parent_id = obj
            .get("parentId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let timestamp = obj
            .get("timestamp")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut fields = Map::new();
        for (k, v) in obj {
            if !matches!(k.as_str(), "type" | "id" | "parentId" | "timestamp") {
                fields.insert(k.clone(), v.clone());
            }
        }
        Some(Self {
            kind,
            id,
            parent_id,
            timestamp,
            fields,
        })
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("type".into(), json!(self.kind));
        map.insert("id".into(), json!(self.id));
        map.insert(
            "parentId".into(),
            match &self.parent_id {
                Some(p) => json!(p),
                None => Value::Null,
            },
        );
        map.insert("timestamp".into(), json!(self.timestamp));
        for (k, v) in &self.fields {
            map.insert(k.clone(), v.clone());
        }
        Value::Object(map)
    }

    pub fn from_value_owned(mut value: Value) -> Option<Self> {
        let obj = value.as_object_mut()?;
        let kind = obj.remove("type")?.as_str()?.to_string();
        if kind == "session" {
            return None;
        }
        let id = obj.remove("id")?.as_str()?.to_string();
        let parent_id = match obj.remove("parentId") {
            Some(Value::String(s)) => Some(s),
            _ => None,
        };
        let timestamp = match obj.remove("timestamp") {
            Some(Value::String(s)) => s,
            _ => String::new(),
        };
        let fields = std::mem::take(obj);
        Some(Self {
            kind,
            id,
            parent_id,
            timestamp,
            fields,
        })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.get(key)
    }
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(|v| v.as_str())
    }
    pub fn message(&self) -> Option<AgentMessage> {
        let value = self.fields.get("message")?;
        parse_agent_message_value(value)
    }
}

pub fn normalize_message_value(value: &Value) -> Value {
    let mut v = value.clone();
    if let Some(obj) = v.as_object_mut() {
        let role_owned = obj
            .get("role")
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .to_string();
        let role = role_owned.as_str();
        if role == "system" && obj.get("content").is_none_or(|c| c.is_null()) {
            obj.insert("content".into(), json!(""));
        }
        if matches!(role, "user" | "assistant" | "toolResult")
            && obj.get("content").is_none_or(|c| c.is_null())
        {
            obj.insert("content".into(), json!([]));
        }
        if role == "assistant" {
            if obj.get("content").is_none_or(|c| c.is_null()) {
                obj.insert("content".into(), json!([]));
            }
            if obj.get("usage").is_none() {
                obj.insert("usage".into(), json!({
                    "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}
                }));
            }
            if obj.get("stopReason").is_none() {
                obj.insert("stopReason".into(), json!("stop"));
            }
            if obj.get("api").is_none() {
                obj.insert("api".into(), json!("unknown"));
            }
            if obj.get("provider").is_none() {
                obj.insert("provider".into(), json!("unknown"));
            }
            if obj.get("model").is_none() {
                obj.insert("model".into(), json!("unknown"));
            }
            if obj.get("timestamp").is_none() {
                obj.insert("timestamp".into(), json!(now_ms()));
            }
        }
        if (role == "user" || role == "toolResult") && obj.get("timestamp").is_none() {
            obj.insert("timestamp".into(), json!(now_ms()));
        }
    }
    v
}

fn message_value_needs_normalization(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return true;
    };
    let role = obj.get("role").and_then(|v| v.as_str()).unwrap_or("");
    if role == "system" && obj.get("content").is_none_or(|c| c.is_null()) {
        return true;
    }
    if matches!(role, "user" | "assistant" | "toolResult")
        && obj.get("content").is_none_or(|c| c.is_null())
    {
        return true;
    }
    if role == "assistant" {
        for key in [
            "usage",
            "stopReason",
            "api",
            "provider",
            "model",
            "timestamp",
        ] {
            if obj.get(key).is_none() {
                return true;
            }
        }
    }
    matches!(role, "user" | "toolResult") && obj.get("timestamp").is_none()
}

pub fn parse_agent_message_value(value: &Value) -> Option<AgentMessage> {
    // Avoid cloning twice for already-normalized session JSONL entries.
    if message_value_needs_normalization(value) {
        let normalized = normalize_message_value(value);
        serde_json::from_value::<AgentMessage>(normalized).ok()
    } else {
        serde_json::from_value::<AgentMessage>(value.clone()).ok()
    }
}

fn message_value_role(value: &Value) -> Option<&str> {
    value.get("role").and_then(|v| v.as_str())
}

fn entry_message_role(entry: &SessionEntry) -> Option<&str> {
    entry.get("message").and_then(|m| message_value_role(m))
}

fn usage_total_value(usage: &Value) -> u64 {
    if let Some(total) = usage.get("totalTokens").and_then(Value::as_u64)
        && total > 0
    {
        return total;
    }
    ["input", "output", "cacheRead", "cacheWrite"]
        .iter()
        .map(|key| usage.get(*key).and_then(Value::as_u64).unwrap_or(0))
        .sum()
}

fn estimate_block_chars_value(block: &Value) -> usize {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => block
            .get("text")
            .and_then(Value::as_str)
            .map(|s| s.chars().count())
            .unwrap_or(0),
        Some("thinking") => block
            .get("thinking")
            .and_then(Value::as_str)
            .map(|s| s.chars().count())
            .unwrap_or(0),
        Some("image") => 4800,
        Some("toolCall") => {
            let name_len = block
                .get("name")
                .and_then(Value::as_str)
                .map(str::len)
                .unwrap_or(0);
            let args_len = block
                .get("arguments")
                .and_then(|v| serde_json::to_string(v).ok())
                .map(|s| s.len())
                .unwrap_or(0);
            name_len + args_len
        }
        _ => 0,
    }
}

fn estimate_content_chars_value(content: &Value) -> usize {
    match content {
        Value::String(s) => s.chars().count(),
        Value::Array(blocks) => blocks.iter().map(estimate_block_chars_value).sum(),
        _ => 0,
    }
}

fn system_text_chars_value(value: &Value) -> usize {
    match value.get("content") {
        Some(Value::String(s)) if !s.is_empty() => s.chars().count(),
        Some(Value::Array(blocks)) => {
            let parts: Vec<&str> = blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect();
            parts.join("\n").chars().count()
        }
        _ => value
            .get("sections")
            .and_then(Value::as_object)
            .map(|sections| {
                let mut parts: Vec<&str> = Vec::new();
                if let Some(preamble) = sections.get("preamble").and_then(Value::as_str) {
                    parts.push(preamble);
                }
                for (name, section) in sections {
                    if name == "preamble" {
                        continue;
                    }
                    if let Some(text) = section.as_str() {
                        parts.push(text);
                    }
                }
                parts.join("\n\n").chars().count()
            })
            .unwrap_or(0),
    }
}

pub(crate) fn estimate_tokens_message_value(value: &Value) -> u64 {
    match message_value_role(value).unwrap_or("") {
        "system" => system_text_chars_value(value).div_ceil(4) as u64 + 4,
        "user" | "assistant" | "custom" => {
            estimate_content_chars_value(value.get("content").unwrap_or(&Value::Null)).div_ceil(4)
                as u64
                + 4
        }
        "toolResult" => {
            let content = value.get("content").and_then(Value::as_array);
            let chars: usize = content
                .map(|blocks| {
                    blocks
                        .iter()
                        .map(|block| match block.get("type").and_then(Value::as_str) {
                            Some("text") => block
                                .get("text")
                                .and_then(Value::as_str)
                                .map(|s| s.chars().count())
                                .unwrap_or(0),
                            Some("image") => 4800,
                            _ => 0,
                        })
                        .sum()
                })
                .unwrap_or_else(|| {
                    estimate_content_chars_value(value.get("content").unwrap_or(&Value::Null))
                });
            chars.div_ceil(4) as u64 + 4
        }
        "bashExecution" => {
            let chars = value
                .get("output")
                .and_then(Value::as_str)
                .map(|s| s.chars().count())
                .unwrap_or(0);
            chars.div_ceil(4) as u64 + 10
        }
        "branchSummary" | "compactionSummary" => {
            let chars = value
                .get("summary")
                .and_then(Value::as_str)
                .map(|s| s.chars().count())
                .unwrap_or(0);
            chars.div_ceil(4) as u64 + 10
        }
        _ => 0,
    }
}

fn estimate_tokens_entry_value(entry: &SessionEntry) -> u64 {
    match entry.kind.as_str() {
        "message" => entry
            .get("message")
            .map(estimate_tokens_message_value)
            .unwrap_or(0),
        "custom_message" => {
            estimate_content_chars_value(entry.get("content").unwrap_or(&Value::Null)).div_ceil(4)
                as u64
                + 4
        }
        "branch_summary" => entry
            .get_str("summary")
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().count().div_ceil(4) as u64 + 10)
            .unwrap_or(0),
        "compaction" => {
            let mut total = 0u64;
            if let Some(system) = entry.get("systemMessage") {
                total += estimate_tokens_message_value(system);
            }
            if let Some(summary) = entry.get_str("summary") {
                total += summary.chars().count().div_ceil(4) as u64 + 10;
            }
            total
        }
        _ => 0,
    }
}

/// Load raw JSON lines from a session file and migrate v1/v2 entries to v3 values.
pub fn load_raw_entries(path: &Path) -> Result<Vec<Value>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut values = Vec::new();
    for line in std::io::BufRead::lines(std::io::BufReader::new(file)) {
        let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(v) => values.push(v),
            Err(_) => continue,
        }
    }
    if values.is_empty() {
        return Err(format!(
            "Session file is not a valid dipi session: {}",
            path.display()
        ));
    }
    if values[0].get("type").and_then(|v| v.as_str()) != Some("session")
        || values[0].get("id").and_then(|v| v.as_str()).is_none()
    {
        return Err(format!(
            "Session file is not a valid dipi session: {}",
            path.display()
        ));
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

#[derive(Debug, Clone, Default)]
pub struct SessionContext {
    pub messages: Vec<AgentMessage>,
    pub thinking_level: String,
    pub model: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub path: PathBuf,
    pub id: String,
    pub cwd: String,
    pub name: Option<String>,
    pub workspace_name: Option<String>,
    pub created: String,
    pub modified_ms: i64,
    pub message_count: usize,
    pub first_message: String,
}

fn accumulate_usage(tokens: &mut Usage, u: &Usage) {
    tokens.input += u.input;
    tokens.output += u.output;
    tokens.cache_read += u.cache_read;
    tokens.cache_write += u.cache_write;
    tokens.total_tokens += u.total();
    tokens.cost.input += u.cost.input;
    tokens.cost.output += u.cost.output;
    tokens.cost.cache_read += u.cost.cache_read;
    tokens.cost.cache_write += u.cost.cache_write;
    tokens.cost.total += u.cost.total;
}

#[derive(Debug, Clone, Default)]
struct HistoryAggregate {
    user_messages: u64,
    assistant_messages: u64,
    tool_calls: u64,
    tool_results: u64,
    total_messages: u64,
    tokens: Usage,
}

fn accumulate_entry_stats(entry: &SessionEntry, stats: &mut HistoryAggregate) {
    match entry.kind.as_str() {
        "message" => {
            if let Some(msg) = entry.get("message") {
                stats.total_messages += 1;
                match message_value_role(msg).unwrap_or("") {
                    "user" => stats.user_messages += 1,
                    "assistant" => {
                        stats.assistant_messages += 1;
                        stats.tool_calls += msg
                            .get("content")
                            .and_then(Value::as_array)
                            .map(|blocks| {
                                blocks
                                    .iter()
                                    .filter(|b| {
                                        matches!(
                                            b.get("type").and_then(Value::as_str),
                                            Some("toolCall" | "tool_call")
                                        )
                                    })
                                    .count()
                            })
                            .unwrap_or(0) as u64;
                        if let Some(usage) = msg.get("usage")
                            && let Ok(parsed) = serde_json::from_value::<Usage>(usage.clone())
                        {
                            accumulate_usage(&mut stats.tokens, &parsed);
                        }
                    }
                    "toolResult" => {
                        stats.tool_results += 1;
                        if let Some(usage) = msg.get("usage")
                            && let Ok(parsed) = serde_json::from_value::<Usage>(usage.clone())
                        {
                            accumulate_usage(&mut stats.tokens, &parsed);
                        }
                    }
                    _ => {}
                }
            }
        }
        "compaction" | "branch_summary" => {
            if let Some(u) = entry
                .get("usage")
                .and_then(|v| serde_json::from_value::<Usage>(v.clone()).ok())
            {
                accumulate_usage(&mut stats.tokens, &u);
            }
        }
        "usage" => {
            if let Some(u) = entry
                .get("usage")
                .and_then(|v| serde_json::from_value::<Usage>(v.clone()).ok())
            {
                accumulate_usage(&mut stats.tokens, &u);
            }
        }
        _ => {}
    }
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
    pruned_entries: bool,
    pruned_stats: HistoryAggregate,
    pruned_thinking_level: Option<String>,
    pruned_model: Option<(String, String)>,
    pruned_session_name: Option<Option<String>>,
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
        let cwd = normalize_path(cwd, cwd);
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
            normalize_path(Path::new(&header.cwd), Path::new("."))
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
        }
        Ok(())
    }

    fn has_conversation(&self) -> bool {
        self.entries.iter().any(|e| {
            e.kind == "message" && matches!(entry_message_role(e), Some("user" | "assistant"))
        })
    }

    fn rewrite_file(&self) -> Result<(), String> {
        let Some(path) = &self.session_file else {
            return Ok(());
        };
        if !self.persist {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            dipi_ai::util::ensure_private_dir(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let full_entries;
        let entries: &[SessionEntry] = if self.pruned_entries {
            full_entries = self.load_all_entries();
            &full_entries
        } else {
            &self.entries
        };
        let mut out = String::new();
        out.push_str(&serde_json::to_string(&self.header.to_value()).unwrap_or_default());
        out.push('\n');
        for entry in entries {
            out.push_str(&serde_json::to_string(&entry.to_value()).unwrap_or_default());
            out.push('\n');
        }
        dipi_ai::util::write_private_file_atomic(path, out.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn load_all_entries(&self) -> Vec<SessionEntry> {
        if !self.pruned_entries {
            return self.entries.clone();
        }
        let Some(path) = &self.session_file else {
            return self.entries.clone();
        };
        let Ok(values) = load_raw_entries(path) else {
            return self.entries.clone();
        };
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
        full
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
        }
        self.pruned_entries = true;
    }

    fn reset_pruned_state(&mut self) {
        self.pruned_entries = false;
        self.pruned_stats = HistoryAggregate::default();
        self.pruned_thinking_level = None;
        self.pruned_model = None;
        self.pruned_session_name = None;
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
            self.migrated = false;
            self.rewrite_file()?;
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
        self.session_id = id.map(|s| s.to_string()).unwrap_or_else(new_session_uuid);
        let timestamp = now_iso();
        let session_dir = self
            .custom_session_dir
            .clone()
            .unwrap_or_else(|| default_session_dir(&self.agent_dir, &self.cwd));
        self.session_dir = session_dir.clone();
        self.session_file = if self.persist {
            Some(session_dir.join(format!("{}_{}.jsonl", file_timestamp(), self.session_id)))
        } else {
            None
        };
        self.header = SessionHeader {
            version: CURRENT_SESSION_VERSION,
            id: self.session_id.clone(),
            timestamp,
            cwd: self.cwd.to_string_lossy().into_owned(),
            parent_session: parent_session.map(|s| s.to_string()),
            extra: Map::new(),
        };
        self.entries.clear();
        self.leaf_id = None;
        self.flushed = false;
        self.migrated = false;
        self.reset_pruned_state();
        self.persist_new_header()?;
        Ok(())
    }

    fn build_path_refs_in<'a>(
        entries: &'a [SessionEntry],
        leaf_id: Option<&str>,
        default_leaf: Option<&str>,
    ) -> Vec<&'a SessionEntry> {
        let index: HashMap<&str, &SessionEntry> = entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        let leaf = match leaf_id {
            Some(id) => index.get(id).copied(),
            None => default_leaf.and_then(|id| index.get(id).copied()),
        };
        let mut path = Vec::new();
        let mut current = leaf;
        let mut guard = 0;
        while let Some(entry) = current {
            path.push(entry);
            guard += 1;
            if guard > 100_000 {
                break;
            }
            current = entry
                .parent_id
                .as_deref()
                .and_then(|parent| index.get(parent).copied());
        }
        path.reverse();
        path
    }

    fn build_path_refs(&self, leaf_id: Option<&str>) -> Vec<&SessionEntry> {
        Self::build_path_refs_in(&self.entries, leaf_id, self.leaf_id.as_deref())
    }

    pub fn build_path(&self, leaf_id: Option<&str>) -> Vec<SessionEntry> {
        self.build_path_refs(leaf_id).into_iter().cloned().collect()
    }

    pub fn get_branch(&self, leaf_id: &str) -> Vec<SessionEntry> {
        if self.pruned_entries {
            let entries = self.load_all_entries();
            return Self::build_path_refs_in(&entries, Some(leaf_id), self.leaf_id.as_deref())
                .into_iter()
                .cloned()
                .collect();
        }
        self.build_path(Some(leaf_id))
    }

    fn context_entry_refs_from_path<'a>(
        &self,
        path: &[&'a SessionEntry],
    ) -> (Vec<&'a SessionEntry>, usize) {
        let latest_compaction = path.iter().rposition(|entry| entry.kind == "compaction");
        let Some(compaction_idx) = latest_compaction else {
            return (path.to_vec(), 0);
        };
        let compaction = path[compaction_idx];
        let first_kept = compaction.get_str("firstKeptEntryId").unwrap_or("");
        let mut context = vec![compaction];
        let mut found = false;
        for entry in &path[..compaction_idx] {
            if entry.id == first_kept {
                found = true;
            }
            if found {
                let is_system_message =
                    entry.kind == "message" && entry_message_role(entry) == Some("system");
                if !is_system_message {
                    context.push(entry);
                }
            }
        }
        let fresh_start = context.len();
        context.extend(path[compaction_idx + 1..].iter().copied());
        (context, fresh_start)
    }

    pub fn build_context_entries(&self, leaf_id: Option<&str>) -> Vec<SessionEntry> {
        let path = self.build_path_refs(leaf_id);
        let (context, _) = self.context_entry_refs_from_path(&path);
        context.into_iter().cloned().collect()
    }

    /// Estimate projected context tokens directly from JSONL entries without
    /// cloning/parsing the full conversation into `AgentMessage` values. Used by
    /// frequent stats/header refreshes and the auto-compaction threshold check.
    pub fn estimate_context_tokens_fast(&self) -> u64 {
        let path = self.build_path_refs(None);
        let (context, fresh_start) = self.context_entry_refs_from_path(&path);
        let last_usage =
            context
                .iter()
                .enumerate()
                .skip(fresh_start)
                .rev()
                .find_map(|(index, entry)| {
                    if entry.kind != "message" {
                        return None;
                    }
                    let message = entry.get("message")?;
                    if message_value_role(message) != Some("assistant") {
                        return None;
                    }
                    let stop_reason = message
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if matches!(stop_reason, "aborted" | "error") {
                        return None;
                    }
                    let usage = message.get("usage")?;
                    let total = usage_total_value(usage);
                    (total > 0).then_some((index, total))
                });
        if let Some((index, usage_total)) = last_usage {
            let mut total = usage_total;
            for entry in &context[index + 1..] {
                total += estimate_tokens_entry_value(entry);
            }
            return total;
        }
        context
            .iter()
            .map(|entry| estimate_tokens_entry_value(entry))
            .sum()
    }

    pub fn entry_to_context_messages(entry: &SessionEntry) -> Vec<AgentMessage> {
        match entry.kind.as_str() {
            "message" => entry.message().into_iter().collect(),
            "custom_message" => {
                let custom_type = entry.get_str("customType").unwrap_or("").to_string();
                let content_value = entry.get("content").cloned().unwrap_or(json!(""));
                let content: MessageContent = serde_json::from_value(content_value)
                    .unwrap_or(MessageContent::Text(String::new()));
                vec![AgentMessage::Custom(CustomMessage {
                    custom_type,
                    content,
                    display: entry
                        .get("display")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    details: entry.get("details").cloned(),
                    timestamp: entry
                        .get("timestamp")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(now_ms()),
                })]
            }
            "branch_summary" => {
                let summary = entry.get_str("summary").unwrap_or("").to_string();
                if summary.is_empty() {
                    vec![]
                } else {
                    vec![AgentMessage::BranchSummary(BranchSummaryMessage {
                        summary,
                        from_id: entry.get_str("fromId").map(|s| s.to_string()),
                        timestamp: entry
                            .get("timestamp")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(now_ms()),
                    })]
                }
            }
            "compaction" => {
                let summary = entry.get_str("summary").unwrap_or("").to_string();
                let tokens_before = entry
                    .get("tokensBefore")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let mut out = Vec::new();
                if let Some(sm) = entry.get("systemMessage")
                    && let Some(AgentMessage::System(sys)) = parse_agent_message_value(sm)
                {
                    out.push(AgentMessage::System(sys));
                }
                out.push(AgentMessage::CompactionSummary(CompactionSummaryMessage {
                    summary,
                    tokens_before,
                    timestamp: entry
                        .get("timestamp")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(now_ms()),
                }));
                out
            }
            _ => vec![],
        }
    }

    pub fn build_projection(
        &self,
        leaf_id: Option<&str>,
    ) -> (Vec<AgentMessage>, String, Option<(String, String)>) {
        let path = self.build_path_refs(leaf_id);
        let mut thinking_level = self
            .pruned_thinking_level
            .clone()
            .unwrap_or_else(|| "off".to_string());
        let mut model: Option<(String, String)> = self.pruned_model.clone();
        for entry in &path {
            match entry.kind.as_str() {
                "thinking_level_change" => {
                    if let Some(level) = entry.get_str("thinkingLevel") {
                        thinking_level = level.to_string();
                    }
                }
                "model_change" => {
                    if let (Some(p), Some(m)) =
                        (entry.get_str("provider"), entry.get_str("modelId"))
                    {
                        model = Some((p.to_string(), m.to_string()));
                    }
                }
                "message" => {
                    if let Some(message) = entry.get("message")
                        && message_value_role(message) == Some("assistant")
                    {
                        let provider = message
                            .get("provider")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let model_id = message
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        model = Some((provider, model_id));
                    }
                }
                _ => {}
            }
        }
        let (context_entries, _) = self.context_entry_refs_from_path(&path);
        let mut edits: HashMap<&str, &SessionEntry> = HashMap::new();
        for entry in &context_entries {
            if entry.kind == "context_edit"
                && let Some(target) = entry.get_str("targetId")
            {
                edits.insert(target, entry);
            }
        }
        let mut messages = Vec::new();
        for (index, entry) in context_entries.iter().enumerate() {
            if entry.kind == "compaction" && index > 0 {
                continue;
            }
            let mut projected = Self::entry_to_context_messages(entry);
            if let Some(edit) = edits.get(entry.id.as_str()) {
                let replacement = edit.get("replacement");
                match replacement {
                    None | Some(Value::Null) => projected.clear(),
                    Some(rep) => {
                        let content = rep.get("content").cloned().unwrap_or(json!(""));
                        for msg in &mut projected {
                            match msg {
                                AgentMessage::User(u) => {
                                    let normalized = normalize_edit_content(&u.content, &content);
                                    u.content = normalized;
                                }
                                AgentMessage::Assistant(a) => {
                                    let blocks = replace_blocks(&a.content, &content);
                                    a.content = blocks;
                                }
                                AgentMessage::ToolResult(r) => {
                                    let blocks = replace_blocks(&r.content, &content);
                                    r.content = blocks;
                                }
                                AgentMessage::Custom(c) => {
                                    c.content = normalize_edit_content(&c.content, &content);
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            messages.extend(projected);
        }
        (messages, thinking_level, model)
    }

    pub fn build_session_context(&self, leaf_id: Option<&str>) -> SessionContext {
        let (messages, thinking_level, model) = self.build_projection(leaf_id);
        SessionContext {
            messages,
            thinking_level,
            model,
        }
    }

    pub fn get_entries(&self) -> Vec<SessionEntry> {
        self.load_all_entries()
    }

    pub fn get_leaf_id(&self) -> Option<&str> {
        self.leaf_id.as_deref()
    }

    pub fn get_tree_value(&self) -> Value {
        let all_entries = self.load_all_entries();
        let entries = &all_entries;
        let ids: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        let mut children: HashMap<Option<String>, Vec<&SessionEntry>> = HashMap::new();
        for entry in entries {
            let parent = entry
                .parent_id
                .as_ref()
                .filter(|p| ids.contains(p.as_str()))
                .cloned();
            children.entry(parent).or_default().push(entry);
        }
        let mut labels: HashMap<String, (String, String)> = HashMap::new();
        for entry in entries {
            if entry.kind == "label"
                && let Some(target) = entry.get_str("targetId")
            {
                if let Some(label) = entry.get_str("label") {
                    labels.insert(
                        target.to_string(),
                        (label.to_string(), entry.timestamp.clone()),
                    );
                } else {
                    labels.remove(target);
                }
            }
        }
        fn build_node(
            entry: &SessionEntry,
            children: &HashMap<Option<String>, Vec<&SessionEntry>>,
            labels: &HashMap<String, (String, String)>,
        ) -> Value {
            let kids: Vec<Value> = children
                .get(&Some(entry.id.clone()))
                .map(|list| {
                    list.iter()
                        .map(|c| build_node(c, children, labels))
                        .collect()
                })
                .unwrap_or_default();
            let mut node = Map::new();
            node.insert("entry".into(), entry.to_value());
            node.insert("children".into(), Value::Array(kids));
            if let Some((label, ts)) = labels.get(&entry.id) {
                node.insert("label".into(), json!(label));
                node.insert("labelTimestamp".into(), json!(ts));
            }
            Value::Object(node)
        }
        let roots: Vec<Value> = children
            .get(&None)
            .map(|list| {
                list.iter()
                    .map(|r| build_node(r, &children, &labels))
                    .collect()
            })
            .unwrap_or_default();
        Value::Array(roots)
    }

    pub fn get_session_name(&self) -> Option<String> {
        let mut name = None;
        for entry in &self.entries {
            if entry.kind == "session_info" {
                name = Some(
                    entry
                        .get_str("name")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                );
            }
        }
        match name {
            Some(name) => name,
            None => self.pruned_session_name.clone().flatten(),
        }
    }

    /// Session-scoped workspace label persisted in the JSONL header as
    /// `workspaceName`. Legacy sessions without the field return `None`.
    pub fn get_workspace_name(&self) -> Option<String> {
        self.header
            .extra
            .get("workspaceName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn set_workspace_name(&mut self, name: Option<&str>) -> Result<(), String> {
        match name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => {
                self.header
                    .extra
                    .insert("workspaceName".into(), json!(name));
            }
            None => {
                self.header.extra.remove("workspaceName");
            }
        }
        Ok(())
    }

    pub fn get_last_assistant_text(&self) -> Option<String> {
        let all_entries;
        let entries: &[SessionEntry] = if self.pruned_entries {
            all_entries = self.load_all_entries();
            &all_entries
        } else {
            &self.entries
        };
        let path = Self::build_path_refs_in(entries, None, self.leaf_id.as_deref());
        for entry in path.iter().rev() {
            if entry.kind == "message"
                && let Some(AgentMessage::Assistant(a)) = entry.message()
            {
                let text = a.text();
                if !text.trim().is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }

    pub fn get_fork_messages(&self) -> Vec<(String, String)> {
        let all_entries;
        let entries: &[SessionEntry] = if self.pruned_entries {
            all_entries = self.load_all_entries();
            &all_entries
        } else {
            &self.entries
        };
        let path = Self::build_path_refs_in(entries, None, self.leaf_id.as_deref());
        let mut out = Vec::new();
        for entry in path {
            if entry.kind == "message"
                && let Some(AgentMessage::User(u)) = entry.message()
            {
                out.push((entry.id.clone(), u.content.text()));
            }
        }
        out
    }

    pub fn message_count(&self) -> usize {
        self.pruned_stats.total_messages as usize
            + self.entries.iter().filter(|e| e.kind == "message").count()
    }

    pub fn compute_stats(&self, context_tokens: Option<u64>, context_window: Option<u64>) -> Value {
        let mut stats = self.pruned_stats.clone();
        for entry in &self.entries {
            accumulate_entry_stats(entry, &mut stats);
        }
        let user_messages = stats.user_messages;
        let assistant_messages = stats.assistant_messages;
        let tool_calls = stats.tool_calls;
        let tool_results = stats.tool_results;
        let total_messages = stats.total_messages;
        let tokens = stats.tokens;
        let mut out = Map::new();
        out.insert(
            "sessionFile".into(),
            match &self.session_file {
                Some(p) => json!(p.to_string_lossy()),
                None => Value::Null,
            },
        );
        out.insert("sessionId".into(), json!(self.session_id));
        out.insert("userMessages".into(), json!(user_messages));
        out.insert("assistantMessages".into(), json!(assistant_messages));
        out.insert("toolCalls".into(), json!(tool_calls));
        out.insert("toolResults".into(), json!(tool_results));
        out.insert("totalMessages".into(), json!(total_messages));
        out.insert(
            "tokens".into(),
            json!({
                "input": tokens.input,
                "output": tokens.output,
                "cacheRead": tokens.cache_read,
                "cacheWrite": tokens.cache_write,
                "total": tokens.total_tokens
            }),
        );
        out.insert("cost".into(), json!(tokens.cost.total));
        if let Some(context_tokens) = context_tokens {
            let window = context_window.unwrap_or(0);
            out.insert(
                "contextUsage".into(),
                json!({
                    "tokens": context_tokens,
                    "contextWindow": window,
                    "percent": if window > 0 {
                        (context_tokens as f64 / window as f64 * 100.0).round()
                    } else {
                        0.0
                    }
                }),
            );
        }
        Value::Object(out)
    }

    pub fn create_branched_session(
        &mut self,
        leaf_id: &str,
        new_id: Option<&str>,
    ) -> Result<PathBuf, String> {
        if let Some(id) = new_id {
            assert_valid_session_id(id)?;
        }
        let path = self.get_branch(leaf_id);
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
        self.header = header;
        self.session_id = new_session_id;
        self.session_file = Some(new_file.clone());
        self.entries = entries;
        self.leaf_id = self.entries.last().map(|e| e.id.clone());
        self.flushed = false;
        self.migrated = false;
        self.reset_pruned_state();
        if self.persist && self.has_conversation() {
            self.rewrite_file()?;
            self.flushed = true;
        }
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
        let target_cwd = normalize_path(target_cwd, target_cwd);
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
        })
    }
}

fn normalize_edit_content(_existing: &MessageContent, replacement: &Value) -> MessageContent {
    match replacement {
        Value::String(s) => MessageContent::Text(s.clone()),
        Value::Array(_) => serde_json::from_value(replacement.clone())
            .unwrap_or(MessageContent::Text(String::new())),
        _ => MessageContent::Text(replacement.to_string()),
    }
}

fn replace_blocks(_existing: &[ContentBlock], replacement: &Value) -> Vec<ContentBlock> {
    match replacement {
        Value::String(s) => vec![ContentBlock::text(s.clone())],
        Value::Array(_) => serde_json::from_value(replacement.clone()).unwrap_or_default(),
        _ => vec![ContentBlock::text(replacement.to_string())],
    }
}

fn parse_session_header(path: &Path) -> Option<SessionHeader> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed).ok()?;
        return SessionHeader::from_value(&value);
    }
}

pub fn parse_session_info(path: &Path) -> Option<SessionInfo> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    let mut header: Option<SessionHeader> = None;
    let mut message_count = 0usize;
    let mut first_message = String::new();
    let mut name = None;
    let mut last_activity: Option<i64> = None;
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if header.is_none() {
            header = SessionHeader::from_value(&value);
            header.as_ref()?;
            continue;
        }
        let kind = value.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "session_info" {
            name = value
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if kind != "message" {
            continue;
        }
        message_count += 1;
        let Some(msg) = value.get("message") else {
            continue;
        };
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        if let Some(ts) = msg.get("timestamp").and_then(|v| v.as_i64()) {
            last_activity = Some(last_activity.unwrap_or(0).max(ts));
        }
        if first_message.is_empty() && role == "user" {
            let text = match msg.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(blocks)) => blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => String::new(),
            };
            if !text.is_empty() {
                first_message = text;
            }
        }
    }
    let header = header?;
    let workspace_name = header
        .extra
        .get("workspaceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let modified_ms = last_activity.unwrap_or_else(|| {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    });
    Some(SessionInfo {
        path: path.to_path_buf(),
        id: header.id,
        cwd: header.cwd,
        name,
        workspace_name,
        created: header.timestamp,
        modified_ms,
        message_count,
        first_message: if first_message.is_empty() {
            "(no messages)".into()
        } else {
            first_message
        },
    })
}

pub fn list_sessions_in_dir(dir: &Path) -> Vec<SessionInfo> {
    let mut out = Vec::new();
    for path in list_jsonl_files(dir, true) {
        if let Some(info) = parse_session_info(&path) {
            out.push(info);
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.modified_ms));
    out
}

/// Human-readable fallback title for an unnamed/empty session.
pub fn default_session_title(created: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(created)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("Session %m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| "Session".into())
}

fn list_jsonl_files(dir: &Path, recursive: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if recursive {
                out.extend(list_jsonl_files(&path, true));
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
    out
}

/// Validate that `path` is an existing session JSONL file located under one
/// of the supplied session storage roots. Rejects arbitrary files, symlink
/// escapes, and files whose header is not a dipi session header.
pub fn validate_session_file_path(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let real = std::fs::canonicalize(path)
        .map_err(|e| format!("Cannot open session file {}: {e}", path.display()))?;
    if real.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
        return Err("Refusing to access a non-session file".into());
    }
    let mut under_root = false;
    for root in roots {
        if let Ok(root) = std::fs::canonicalize(root)
            && real.starts_with(&root)
        {
            under_root = true;
            break;
        }
    }
    if !under_root {
        return Err("Refusing to access a file outside session storage".into());
    }
    if parse_session_header(&real).is_none() {
        return Err("Refusing to access a non-session file".into());
    }
    Ok(real)
}

/// Find session by path or full/partial ID across agent session storage.
pub fn resolve_session_path(
    query: &str,
    agent_dir: &Path,
    custom_session_dir: Option<&Path>,
    cwd: &Path,
) -> Option<PathBuf> {
    if query.trim().is_empty() {
        return None;
    }
    let direct = normalize_path(Path::new(query), cwd);
    if direct.is_file() {
        if direct.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
            && parse_session_header(&direct).is_some()
        {
            return Some(direct);
        }
        return None;
    }
    let mut roots = Vec::new();
    if let Some(custom) = custom_session_dir {
        roots.push(normalize_path(custom, cwd));
    } else {
        roots.push(agent_dir.join("sessions"));
    }
    let mut candidates = Vec::new();
    for root in roots {
        for path in list_jsonl_files(&root, true) {
            let Some(header) = parse_session_header(&path) else {
                continue;
            };
            if header.id == query || header.id.starts_with(query) {
                let modified_ms = parse_session_info(&path)
                    .map(|info| info.modified_ms)
                    .or_else(|| {
                        std::fs::metadata(&path)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_millis() as i64)
                    })
                    .unwrap_or(0);
                candidates.push((modified_ms, path));
            }
        }
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

pub fn find_most_recent_session(
    agent_dir: &Path,
    custom_session_dir: Option<&Path>,
    _cwd: &Path,
) -> Option<PathBuf> {
    let sessions = if let Some(custom) = custom_session_dir {
        list_sessions_in_dir(custom)
    } else {
        list_sessions_in_dir(&agent_dir.join("sessions"))
    };
    sessions.into_iter().next().map(|s| s.path)
}

/// Export a session to HTML (basic compatible viewer).
pub fn export_session_html(
    session: &SessionManager,
    output_path: Option<&Path>,
) -> Result<PathBuf, String> {
    let path = output_path.map(|p| p.to_path_buf()).unwrap_or_else(|| {
        let dir = session
            .session_file
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| session.cwd.clone());
        dir.join(format!("{}.html", session.session_id))
    });
    let mut body = String::new();
    let context = session.build_session_context(None);
    for msg in &context.messages {
        match msg {
            AgentMessage::User(u) => body.push_str(&format!(
                "<div class=\"user\"><pre>{}</pre></div>\n",
                html_escape(&u.content.text())
            )),
            AgentMessage::Assistant(a) => {
                for block in &a.content {
                    match block {
                        ContentBlock::Text { text, .. } => body.push_str(&format!(
                            "<div class=\"assistant\"><pre>{}</pre></div>\n",
                            html_escape(text)
                        )),
                        ContentBlock::ToolCall {
                            name, arguments, ..
                        } => body.push_str(&format!(
                            "<div class=\"tool-call\"><pre>{} {}</pre></div>\n",
                            html_escape(name),
                            html_escape(&arguments.to_string())
                        )),
                        ContentBlock::Thinking { thinking, .. } => body.push_str(&format!(
                            "<details><summary>Thinking</summary><pre>{}</pre></details>\n",
                            html_escape(thinking)
                        )),
                        ContentBlock::Image { .. } => {
                            body.push_str("<div class=\"image\">[image]</div>\n")
                        }
                    }
                }
            }
            AgentMessage::ToolResult(r) => body.push_str(&format!(
                "<div class=\"tool-result\"><pre>{}</pre></div>\n",
                html_escape(&r.content_text())
            )),
            AgentMessage::CompactionSummary(c) => body.push_str(&format!(
                "<div class=\"compaction\"><pre>{}</pre></div>\n",
                html_escape(&c.summary)
            )),
            _ => {}
        }
    }
    let html = format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>dipi Session {}</title><style>body{{font-family:sans-serif;max-width:960px;margin:2rem auto;padding:0 1rem}}pre{{white-space:pre-wrap;word-wrap:break-word}}.user{{background:#eef}}.assistant{{background:#f8f8f8}}.tool-call,.tool-result{{background:#fafafa;border-left:3px solid #ccc;padding-left:8px}}</style></head><body><h1>Session {}</h1>{}</body></html>",
        html_escape(&session.session_id),
        html_escape(&session.session_id),
        body
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, html).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// Kept imports for API completeness.
#[allow(dead_code)]
fn _unused(_: SystemMessage, _: UserMessage, _: AssistantMessage, _: ToolResultMessage) {}

#[cfg(test)]
mod tests {
    use super::*;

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
            SessionManager::create(&cwd1, &agent_dir, None, true, Some("cwd-session"), None)
                .unwrap();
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
            SessionManager::create(&cwd, &agent_dir, None, true, Some("test-session"), None)
                .unwrap();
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

    fn manager_assistant(mgr: &mut SessionManager, assistant: AssistantMessage) {
        mgr.append_message(&AgentMessage::Assistant(assistant))
            .unwrap();
    }

    #[test]
    fn fast_context_token_estimate_matches_message_projection() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-session-fast-estimate-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let agent_dir = dir.join("agent");
        let cwd = dir.join("project");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let mut mgr = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let model = &dipi_ai::models::builtin_models()[0];
        mgr.append_message(&AgentMessage::User(UserMessage::text("hello world")))
            .unwrap();
        let mut assistant = AssistantMessage::empty(model);
        assistant.stop_reason = dipi_ai::StopReason::ToolUse;
        assistant.content = vec![
            ContentBlock::thinking("think about it"),
            ContentBlock::text("answer text"),
            ContentBlock::tool_call("c1", "bash", json!({"command": "echo hi"})),
        ];
        assistant.usage.total_tokens = 120;
        mgr.append_message(&AgentMessage::Assistant(assistant))
            .unwrap();
        mgr.append_message(&AgentMessage::ToolResult(ToolResultMessage {
            tool_call_id: "c1".into(),
            tool_name: "bash".into(),
            content: vec![ContentBlock::text("output result")],
            details: Some(json!({})),
            usage: None,
            nested_calls: None,
            is_error: false,
            duration_ms: Some(1),
            timestamp: now_ms(),
        }))
        .unwrap();
        let regular =
            crate::compaction::estimate_context_tokens(&mgr.build_session_context(None).messages);
        let fast = mgr.estimate_context_tokens_fast();
        assert_eq!(regular, fast);

        let mut compacted =
            SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        compacted
            .append_message(&AgentMessage::User(UserMessage::text("old question")))
            .unwrap();
        let mut old_assistant = AssistantMessage::empty(model);
        old_assistant.stop_reason = dipi_ai::StopReason::Stop;
        old_assistant.content = vec![ContentBlock::text("old answer")];
        old_assistant.usage.total_tokens = 5000;
        compacted
            .append_message(&AgentMessage::Assistant(old_assistant))
            .unwrap();
        let usage = Usage {
            input: 100,
            output: 20,
            total_tokens: 120,
            ..Default::default()
        };
        compacted
            .append_compaction_retain_none(
                "compacted summary text",
                120,
                Some(&usage),
                Some(json!({"readFiles": [], "modifiedFiles": []})),
                None,
            )
            .unwrap();
        compacted
            .append_message(&AgentMessage::User(UserMessage::text("new question")))
            .unwrap();
        let regular2 = crate::compaction::estimate_context_tokens(
            &compacted.build_session_context(None).messages,
        );
        let fast2 = compacted.estimate_context_tokens_fast();
        assert_eq!(regular2, fast2);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(all(test, unix))]
mod private_permissions_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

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
    #[test]
    fn parse_session_info_streams_and_finds_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        let cwd = dir.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let mut mgr =
            SessionManager::create(&cwd, &agent_dir, None, true, Some("streaming-id"), None)
                .unwrap();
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
}

#[cfg(test)]
mod session_path_validation_tests {
    use super::*;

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
}
