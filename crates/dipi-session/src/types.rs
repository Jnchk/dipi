use crate::context::parse_agent_message_value;
use dipi_ai::types::AgentMessage;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

pub const CURRENT_SESSION_VERSION: u32 = 3;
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

    pub(crate) fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        if obj.get("type").and_then(|v| v.as_str()) != Some("session") {
            return None;
        }
        let id = obj.get("id").and_then(|v| v.as_str())?.to_string();
        if crate::paths::assert_valid_session_id(&id).is_err() {
            return None;
        }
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
