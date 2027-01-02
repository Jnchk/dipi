use crate::store::SessionManager;
use crate::types::{SessionContext, SessionEntry};
use dipi_ai::types::{
    AgentMessage, BranchSummaryMessage, CompactionSummaryMessage, ContentBlock, CustomMessage,
    MessageContent, Usage, now_ms,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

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

pub(crate) fn message_value_role(value: &Value) -> Option<&str> {
    value.get("role").and_then(|v| v.as_str())
}

pub(crate) fn entry_message_role(entry: &SessionEntry) -> Option<&str> {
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

pub fn estimate_tokens_message_value(value: &Value) -> u64 {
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
            if value.get("excludeFromContext").and_then(Value::as_bool) == Some(true) {
                return 0;
            }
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
pub(crate) struct HistoryAggregate {
    pub(crate) user_messages: u64,
    pub(crate) assistant_messages: u64,
    pub(crate) tool_calls: u64,
    pub(crate) tool_results: u64,
    pub(crate) total_messages: u64,
    pub(crate) tokens: Usage,
}

pub(crate) fn accumulate_entry_stats(entry: &SessionEntry, stats: &mut HistoryAggregate) {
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

impl SessionManager {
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

    pub fn try_get_branch(&self, leaf_id: &str) -> Result<Vec<SessionEntry>, String> {
        if self.pruned_entries {
            let entries = self.try_load_all_entries()?;
            return Ok(
                Self::build_path_refs_in(&entries, Some(leaf_id), self.leaf_id.as_deref())
                    .into_iter()
                    .cloned()
                    .collect(),
            );
        }
        Ok(self.build_path(Some(leaf_id)))
    }

    pub fn get_branch(&self, leaf_id: &str) -> Vec<SessionEntry> {
        self.try_get_branch(leaf_id).unwrap_or_default()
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
        if context.iter().any(|entry| entry.kind == "context_edit") {
            let mut edits: HashMap<&str, &SessionEntry> = HashMap::new();
            for entry in &context {
                if entry.kind == "context_edit"
                    && let Some(target) = entry.get_str("targetId")
                {
                    edits.insert(target, entry);
                }
            }
            let mut total = 0u64;
            for (index, entry) in context.iter().enumerate() {
                if entry.kind == "compaction" && index > 0 {
                    continue;
                }
                let messages = project_entry_messages(entry, edits.get(entry.id.as_str()).copied());
                for message in messages {
                    if let Ok(value) = serde_json::to_value(&message) {
                        total = total.saturating_add(estimate_tokens_message_value(&value));
                    }
                }
            }
            return total;
        }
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

    fn entry_timestamp_ms(entry: &SessionEntry) -> i64 {
        chrono::DateTime::parse_from_rfc3339(&entry.timestamp)
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(|_| now_ms())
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
                    timestamp: Self::entry_timestamp_ms(entry),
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
                        timestamp: Self::entry_timestamp_ms(entry),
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
                    timestamp: Self::entry_timestamp_ms(entry),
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
                            .filter(|s| !s.is_empty());
                        let model_id = message
                            .get("model")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        if let (Some(provider), Some(model_id)) = (provider, model_id) {
                            model = Some((provider.to_string(), model_id.to_string()));
                        }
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
                apply_context_edit(&mut projected, edit);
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
        fn build_node<'a>(
            root: &'a SessionEntry,
            children: &'a HashMap<Option<String>, Vec<&'a SessionEntry>>,
            labels: &HashMap<String, (String, String)>,
        ) -> Value {
            struct Frame<'a> {
                entry: &'a SessionEntry,
                child_list: Option<&'a [&'a SessionEntry]>,
                next_child: usize,
                built_children: Vec<Value>,
            }
            let root_children = children
                .get(&Some(root.id.clone()))
                .map(|list| list.as_slice());
            let mut stack = vec![Frame {
                entry: root,
                child_list: root_children,
                next_child: 0,
                built_children: Vec::new(),
            }];
            loop {
                let next_child = {
                    let frame = stack.last_mut().expect("non-empty stack");
                    match frame.child_list {
                        Some(list) if frame.next_child < list.len() => {
                            let child = list[frame.next_child];
                            frame.next_child += 1;
                            Some(child)
                        }
                        _ => None,
                    }
                };
                if let Some(child) = next_child {
                    let child_list = children
                        .get(&Some(child.id.clone()))
                        .map(|list| list.as_slice());
                    stack.push(Frame {
                        entry: child,
                        child_list,
                        next_child: 0,
                        built_children: Vec::new(),
                    });
                    continue;
                }
                let frame = stack.pop().expect("non-empty stack");
                let mut node = Map::new();
                node.insert("entry".into(), frame.entry.to_value());
                node.insert("children".into(), Value::Array(frame.built_children));
                if let Some((label, ts)) = labels.get(&frame.entry.id) {
                    node.insert("label".into(), json!(label));
                    node.insert("labelTimestamp".into(), json!(ts));
                }
                let value = Value::Object(node);
                if let Some(parent) = stack.last_mut() {
                    parent.built_children.push(value);
                } else {
                    return value;
                }
            }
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

    pub fn get_first_user_message(&self) -> Option<String> {
        if let Some(text) = &self.pruned_first_user_message {
            return Some(text.clone());
        }
        let path = self.build_path_refs(None);
        for entry in &path {
            if entry.kind == "message"
                && let Some(AgentMessage::User(u)) = entry.message()
            {
                let text = u.content.text();
                if !text.trim().is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }

    pub fn get_last_assistant_text(&self) -> Option<String> {
        let path = self.build_path_refs(None);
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
        self.pruned_last_assistant_text.clone()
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

/// Apply a stored `context_edit` entry's replacement to projected messages.
/// Shared by normal context projection and compaction summarization.
pub fn apply_context_edit(messages: &mut Vec<AgentMessage>, edit: &SessionEntry) {
    let replacement = edit.get("replacement");
    match replacement {
        None | Some(Value::Null) => messages.clear(),
        Some(rep) => {
            let content = rep.get("content").cloned().unwrap_or(json!(""));
            for msg in messages {
                match msg {
                    AgentMessage::User(u) => {
                        u.content = normalize_edit_content(&u.content, &content);
                    }
                    AgentMessage::Assistant(a) => {
                        a.content = replace_blocks(&a.content, &content);
                    }
                    AgentMessage::ToolResult(r) => {
                        r.content = replace_blocks(&r.content, &content);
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

/// Project one entry to context messages, applying an optional `context_edit`.
pub fn project_entry_messages(
    entry: &SessionEntry,
    edit: Option<&SessionEntry>,
) -> Vec<AgentMessage> {
    let mut messages = SessionManager::entry_to_context_messages(entry);
    if let Some(edit) = edit {
        apply_context_edit(&mut messages, edit);
    }
    messages
}

#[cfg(test)]
mod eleventh_projection_fidelity_tests {
    use super::*;
    use crate::store::SessionManager;
    use dipi_ai::types::{AssistantMessage, ContentBlock, Model, StopReason, SystemMessage};

    fn model() -> Model {
        serde_json::from_value(json!({
            "id": "mock-model", "name": "Mock", "api": "openai-completions",
            "provider": "p", "baseUrl": "http://127.0.0.1:1"
        }))
        .unwrap()
    }

    #[test]
    fn stored_entry_timestamps_survive_projection() {
        let entry = SessionEntry {
            kind: "compaction".into(),
            id: "c1".into(),
            parent_id: None,
            timestamp: "2020-01-01T00:00:00.000Z".into(),
            fields: Map::from_iter([("summary".into(), json!("old summary"))]),
        };
        let messages = SessionManager::entry_to_context_messages(&entry);
        assert_eq!(messages[0].timestamp(), 1_577_836_800_000);
    }

    #[test]
    fn legacy_assistant_with_empty_model_does_not_override_model_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager =
            SessionManager::create(dir.path(), dir.path(), None, false, None, None).unwrap();
        manager.append_model_change("p", "mock-model").unwrap();
        let mut assistant = AssistantMessage::empty(&model());
        assistant.provider.clear();
        assistant.model.clear();
        assistant.stop_reason = StopReason::Stop;
        assistant.content = vec![ContentBlock::text("answer")];
        manager
            .append_message(&AgentMessage::Assistant(assistant))
            .unwrap();
        let context = manager.build_session_context(None);
        assert_eq!(context.model, Some(("p".into(), "mock-model".into())));
    }

    #[test]
    fn pruned_assistant_model_is_retained_in_projection() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        let cwd = dir.path().join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let mut manager = SessionManager::create(&cwd, &agent, None, true, None, None).unwrap();
        manager
            .append_message(&AgentMessage::System(SystemMessage::with_text("s")))
            .unwrap();
        manager.append_model_change("p", "a").unwrap();
        let mut assistant = AssistantMessage::empty(&model());
        assistant.stop_reason = StopReason::Stop;
        assistant.content = vec![ContentBlock::text("old")];
        manager
            .append_message(&AgentMessage::Assistant(assistant))
            .unwrap();
        let keep = manager
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "keep",
            )))
            .unwrap();
        manager.prune_history_before(&keep.id);
        let context = manager.build_session_context(None);
        assert_eq!(context.model, Some(("p".into(), "mock-model".into())));
    }
}
