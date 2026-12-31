//! Pure semantic session view model shared by serve (authoritative store) and
//! TUI/GUI frontends (local projection). Snapshot + revisioned patch sync.

use crate::presentation::tool_summary::tool_result_status;
use dipi_ai::types::{AgentMessage, ContentBlock, MessageContent, StopReason};
use dipi_core::agent::{CompactionStatus, LiveState, PendingPromptInfo};
use dipi_core::events::{SessionEvent, tool_result_to_event_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const VIEW_PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewItemKind {
    User {
        text: String,
        image_count: usize,
    },
    Assistant {
        blocks: Vec<ContentBlock>,
        stop_reason: StopReason,
        error_message: Option<String>,
        streaming: bool,
        tokens: u64,
    },
    Tool {
        tool_call_id: String,
        name: String,
        args: Value,
        status: String,
        output: String,
        duration_ms: Option<u64>,
    },
    ToolResult {
        tool_call_id: String,
        name: String,
        content: String,
        is_error: bool,
    },
    Info {
        text: String,
    },
    CompactionSummary {
        summary: String,
        tokens_before: u64,
        tokens_after: Option<u64>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ViewItem {
    pub id: String,
    pub version: u64,
    #[serde(flatten)]
    pub kind: ViewItemKind,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ViewQuestion {
    pub question_id: String,
    pub question: String,
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ViewMeta {
    pub session_id: String,
    pub session_file: String,
    pub cwd: String,
    pub session_name: Option<String>,
    pub workspace_name: Option<String>,
    pub model: Option<Value>,
    pub thinking_level: Option<String>,
    pub streaming: bool,
    pub is_compacting: bool,
    pub steering_items: Vec<PendingPromptInfo>,
    pub follow_up_items: Vec<PendingPromptInfo>,
    pub question: Option<ViewQuestion>,
    pub compaction: Option<CompactionStatus>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SessionSnapshot {
    pub protocol_version: u32,
    pub session_id: String,
    pub revision: u64,
    pub items: Vec<ViewItem>,
    pub meta: ViewMeta,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ViewOp {
    Upsert {
        item: ViewItem,
    },
    Remove {
        item_id: String,
    },
    AppendText {
        item_id: String,
        content_index: usize,
        text: String,
    },
    AppendThinking {
        item_id: String,
        content_index: usize,
        text: String,
    },
    ToolCallMeta {
        item_id: String,
        content_index: usize,
        id: String,
        name: String,
    },
    AppendToolArgs {
        item_id: String,
        content_index: usize,
        delta: String,
    },
    AssistantTokens {
        item_id: String,
        tokens: u64,
        streaming: bool,
    },
    SetToolOutput {
        item_id: String,
        output: String,
    },
    AppendToolOutput {
        item_id: String,
        delta: String,
    },
    SetToolEnd {
        item_id: String,
        status: String,
        output: String,
        duration_ms: Option<u64>,
    },
    SetMeta {
        meta: ViewMeta,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewEffect {
    AgentSettled {
        aborted: bool,
    },
    CompactionChanged,
    AutoRetryStart {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        error_message: String,
    },
    AutoRetryEnd {
        success: bool,
        attempt: u32,
        final_error: Option<String>,
    },
    CwdChanged {
        cwd: String,
    },
    SessionInfoChanged {
        name: Option<String>,
    },
    ThinkingLevelChanged {
        level: String,
    },
    BashExecutionUpdate {
        delta: String,
    },
    QuestionAnswered {
        answer: Option<String>,
        cancelled: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SessionPatch {
    pub protocol_version: u32,
    pub session_id: String,
    pub base_revision: u64,
    pub revision: u64,
    pub ops: Vec<ViewOp>,
    pub effects: Vec<ViewEffect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchError {
    ProtocolVersion(u32),
    StaleSession { expected: String, got: String },
    RevisionMismatch { expected: u64, got: u64 },
}

pub fn event_result_text(value: &Value) -> String {
    if let Some(content) = value.get("content").and_then(|v| v.as_array()) {
        let mut parts = Vec::new();
        for block in content {
            if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                parts.push(text.to_string());
            } else if block.get("type").and_then(|v| v.as_str()) == Some("image") {
                parts.push("[image]".into());
            }
        }
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if let Some(sc) = value.get("structuredContent") {
        return serde_json::to_string_pretty(sc).unwrap_or_default();
    }
    String::new()
}

pub fn message_to_view_item(msg: &AgentMessage, index: usize) -> Option<ViewItem> {
    let id = format!("m:{index}");
    let kind = match msg {
        AgentMessage::User(u) => {
            let images = match &u.content {
                MessageContent::Blocks(blocks) => blocks.iter().filter(|b| b.is_image()).count(),
                MessageContent::Text(_) => 0,
            };
            Some(ViewItemKind::User {
                text: u.content.text(),
                image_count: images,
            })
        }
        AgentMessage::Assistant(a) => Some(ViewItemKind::Assistant {
            blocks: a.content.clone(),
            stop_reason: a.stop_reason,
            error_message: a.error_message.clone(),
            streaming: false,
            tokens: a.usage.total(),
        }),
        AgentMessage::ToolResult(r) => Some(ViewItemKind::ToolResult {
            tool_call_id: r.tool_call_id.clone(),
            name: r.tool_name.clone(),
            content: r.content_text(),
            is_error: r.is_error,
        }),
        AgentMessage::CompactionSummary(c) => Some(ViewItemKind::CompactionSummary {
            summary: c.summary.clone(),
            tokens_before: c.tokens_before,
            tokens_after: None,
        }),
        AgentMessage::BranchSummary(b) => Some(ViewItemKind::Info {
            text: format!("Branch summary: {}", b.summary.lines().next().unwrap_or("")),
        }),
        AgentMessage::Custom(c) => Some(ViewItemKind::Info {
            text: c.content.text(),
        }),
        AgentMessage::BashExecution(b) => Some(ViewItemKind::Info {
            text: format!("$ {}\n{}", b.command, b.output),
        }),
        AgentMessage::System(_) => None,
    }?;
    Some(ViewItem {
        id,
        version: 1,
        kind,
    })
}

pub fn meta_from_state(state: &Value, session_id: &str) -> ViewMeta {
    let mut meta = ViewMeta {
        session_id: session_id.to_string(),
        session_file: state
            .get("sessionFile")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        cwd: state
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        session_name: state
            .get("sessionName")
            .and_then(Value::as_str)
            .map(str::to_string),
        workspace_name: state
            .get("workspaceName")
            .and_then(Value::as_str)
            .map(str::to_string),
        model: state.get("model").cloned(),
        thinking_level: state
            .get("thinkingLevel")
            .and_then(Value::as_str)
            .map(str::to_string),
        streaming: state
            .get("isStreaming")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_compacting: state
            .get("isCompacting")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ..Default::default()
    };
    if let Some(q) = state.get("question") {
        meta.question = serde_json::from_value::<ViewQuestion>(q.clone()).ok();
    }
    if let Some(c) = state.get("compaction") {
        meta.compaction = serde_json::from_value::<CompactionStatus>(c.clone()).ok();
    }
    meta
}

#[derive(Clone, Debug, Default)]
pub struct SessionViewModel {
    pub session_id: String,
    pub revision: u64,
    pub items: Vec<ViewItem>,
    pub meta: ViewMeta,
    next_seq: u64,
    active_assistant: Option<String>,
    last_tool_preview: std::collections::HashMap<String, String>,
}

impl SessionViewModel {
    pub fn new(session_id: impl Into<String>) -> Self {
        let session_id = session_id.into();
        Self {
            session_id,
            revision: 0,
            items: Vec::new(),
            meta: ViewMeta::default(),
            next_seq: 1,
            active_assistant: None,
            last_tool_preview: std::collections::HashMap::new(),
        }
    }

    pub fn seed_from_history(
        session_id: &str,
        messages: &[AgentMessage],
        live: &LiveState,
        state: &Value,
    ) -> Self {
        let mut view = Self::new(session_id);
        view.meta = meta_from_state(state, session_id);
        view.meta.streaming = live.streaming || live.assistant.is_some() || !live.tools.is_empty();
        for (idx, msg) in messages.iter().enumerate() {
            if let Some(item) = message_to_view_item(msg, idx + 1) {
                view.items.push(item);
            }
        }
        view.next_seq = messages.len() as u64 + 1;
        if let Some(assistant) = &live.assistant {
            let id = view.alloc_id();
            view.items.push(ViewItem {
                id: id.clone(),
                version: 1,
                kind: ViewItemKind::Assistant {
                    blocks: assistant.content.clone(),
                    stop_reason: assistant.stop_reason,
                    error_message: assistant.error_message.clone(),
                    streaming: true,
                    tokens: assistant.usage.total(),
                },
            });
            view.active_assistant = Some(id);
        }
        let completed: BTreeSet<String> = messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ToolResult(r) => Some(r.tool_call_id.clone()),
                _ => None,
            })
            .collect();
        for tool in &live.tools {
            if completed.contains(&tool.tool_call_id) {
                continue;
            }
            let output = event_result_text(&tool.output);
            let id = format!("tool:{}", tool.tool_call_id);
            view.items.push(ViewItem {
                id,
                version: 1,
                kind: ViewItemKind::Tool {
                    tool_call_id: tool.tool_call_id.clone(),
                    name: tool.tool_name.clone(),
                    args: tool.args.clone(),
                    status: tool.status.clone(),
                    output,
                    duration_ms: tool.duration_ms,
                },
            });
        }
        view.meta.steering_items = live.steering_items.clone();
        view.meta.follow_up_items = live.follow_up_items.clone();
        if let Some(q) = &live.question {
            view.meta.question = Some(ViewQuestion {
                question_id: q.question_id.clone(),
                question: q.question.clone(),
                options: q.options.clone(),
            });
        }
        view.meta.compaction = live.compaction.clone();
        view
    }

    fn alloc_id(&mut self) -> String {
        let id = format!("m:{}", self.next_seq);
        self.next_seq += 1;
        id
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let mut meta = self.meta.clone();
        meta.session_id = self.session_id.clone();
        SessionSnapshot {
            protocol_version: VIEW_PROTOCOL_VERSION,
            session_id: self.session_id.clone(),
            revision: self.revision,
            items: self.items.clone(),
            meta,
        }
    }

    pub fn from_snapshot(snapshot: SessionSnapshot) -> Result<Self, PatchError> {
        if snapshot.protocol_version != VIEW_PROTOCOL_VERSION {
            return Err(PatchError::ProtocolVersion(snapshot.protocol_version));
        }
        let mut view = Self::new(snapshot.session_id.clone());
        view.revision = snapshot.revision;
        view.meta = snapshot.meta;
        view.meta.session_id = snapshot.session_id.clone();
        let max_seq = snapshot
            .items
            .iter()
            .filter_map(|item| item.id.strip_prefix("m:"))
            .filter_map(|n| n.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        view.next_seq = max_seq + 1;
        view.active_assistant = snapshot
            .items
            .iter()
            .rev()
            .find(|item| {
                matches!(
                    item.kind,
                    ViewItemKind::Assistant {
                        streaming: true,
                        ..
                    }
                )
            })
            .map(|item| item.id.clone());
        view.items = snapshot.items;
        Ok(view)
    }

    pub fn apply_patch(&mut self, patch: &SessionPatch) -> Result<Vec<String>, PatchError> {
        if patch.protocol_version != VIEW_PROTOCOL_VERSION {
            return Err(PatchError::ProtocolVersion(patch.protocol_version));
        }
        if patch.session_id != self.session_id {
            return Err(PatchError::StaleSession {
                expected: self.session_id.clone(),
                got: patch.session_id.clone(),
            });
        }
        if patch.base_revision != self.revision {
            return Err(PatchError::RevisionMismatch {
                expected: self.revision,
                got: patch.base_revision,
            });
        }
        let mut dirty = Vec::new();
        for op in &patch.ops {
            self.apply_op(op, &mut dirty);
        }
        self.revision = patch.revision;
        Ok(dirty)
    }

    fn apply_op(&mut self, op: &ViewOp, dirty: &mut Vec<String>) {
        match op {
            ViewOp::Upsert { item } => {
                self.put_item(item.id.clone(), item.clone(), dirty);
            }
            ViewOp::Remove { item_id } => {
                self.items.retain(|item| item.id != *item_id);
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendText {
                item_id,
                content_index,
                text,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        while blocks.len() <= *content_index {
                            blocks.push(ContentBlock::text(""));
                        }
                        match &mut blocks[*content_index] {
                            ContentBlock::Text { text: existing, .. } => existing.push_str(text),
                            other => *other = ContentBlock::text(text.clone()),
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendThinking {
                item_id,
                content_index,
                text,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        while blocks.len() <= *content_index {
                            blocks.push(ContentBlock::thinking(""));
                        }
                        match &mut blocks[*content_index] {
                            ContentBlock::Thinking { thinking, .. } => thinking.push_str(text),
                            other => *other = ContentBlock::thinking(text.clone()),
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::ToolCallMeta {
                item_id,
                content_index,
                id,
                name,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        while blocks.len() <= *content_index {
                            blocks.push(ContentBlock::tool_call("", "", Value::Null));
                        }
                        match &mut blocks[*content_index] {
                            ContentBlock::ToolCall {
                                id: existing_id,
                                name: existing_name,
                                arguments,
                                ..
                            } => {
                                if !id.is_empty() {
                                    *existing_id = id.clone();
                                }
                                if !name.is_empty() {
                                    *existing_name = name.clone();
                                }
                                if !arguments.is_string() {
                                    *arguments = Value::String(String::new());
                                }
                            }
                            other => {
                                *other = ContentBlock::tool_call(
                                    id.clone(),
                                    name.clone(),
                                    Value::String(String::new()),
                                )
                            }
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendToolArgs {
                item_id,
                content_index,
                delta,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        while blocks.len() <= *content_index {
                            blocks.push(ContentBlock::tool_call(
                                "",
                                "",
                                Value::String(String::new()),
                            ));
                        }
                        match &mut blocks[*content_index] {
                            ContentBlock::ToolCall { arguments, .. } => {
                                let mut current = match &*arguments {
                                    Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                };
                                current.push_str(delta);
                                *arguments = Value::String(current);
                            }
                            other => {
                                *other =
                                    ContentBlock::tool_call("", "", Value::String(delta.clone()))
                            }
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AssistantTokens {
                item_id,
                tokens,
                streaming,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Assistant {
                        tokens: t,
                        streaming: s,
                        ..
                    } = &mut item.kind
                    {
                        *t = *tokens;
                        *s = *streaming;
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::SetToolOutput { item_id, output } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Tool { output: o, .. } = &mut item.kind {
                        *o = output.clone();
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendToolOutput { item_id, delta } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Tool { output, .. } = &mut item.kind {
                        output.push_str(delta);
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::SetToolEnd {
                item_id,
                status,
                output,
                duration_ms,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version += 1;
                    if let ViewItemKind::Tool {
                        status: s,
                        output: o,
                        duration_ms: d,
                        ..
                    } = &mut item.kind
                    {
                        *s = status.clone();
                        *o = output.clone();
                        *d = *duration_ms;
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::SetMeta { meta } => {
                self.meta = meta.clone();
                self.meta.session_id = self.session_id.clone();
            }
        }
    }

    fn put_item(&mut self, id: String, item: ViewItem, dirty: &mut Vec<String>) {
        if let Some(existing) = self.items.iter_mut().find(|i| i.id == id) {
            *existing = item;
        } else {
            self.items.push(item);
        }
        if !dirty.contains(&id) {
            dirty.push(id);
        }
    }

    pub fn item(&self, id: &str) -> Option<&ViewItem> {
        self.items.iter().find(|i| i.id == id)
    }

    fn item_mut(&mut self, id: &str) -> Option<&mut ViewItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    fn bump_or_insert(&mut self, id: String, kind: ViewItemKind) -> ViewItem {
        let version = self
            .items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.version + 1)
            .unwrap_or(1);
        ViewItem { id, version, kind }
    }

    fn push_upsert(&mut self, item: ViewItem, ops: &mut Vec<ViewOp>) {
        let mut dirty = Vec::new();
        self.put_item(item.id.clone(), item.clone(), &mut dirty);
        ops.push(ViewOp::Upsert { item });
    }

    fn push_op(&mut self, op: ViewOp, ops: &mut Vec<ViewOp>) {
        let mut dirty = Vec::new();
        self.apply_op(&op, &mut dirty);
        ops.push(op);
    }

    fn push_meta(&mut self, ops: &mut Vec<ViewOp>) {
        self.meta.session_id = self.session_id.clone();
        ops.push(ViewOp::SetMeta {
            meta: self.meta.clone(),
        });
    }

    /// Reduce an agent event into semantic ops/effects and update this model.
    pub fn record_event(&mut self, event: &SessionEvent) -> (Vec<ViewOp>, Vec<ViewEffect>) {
        let mut ops = Vec::new();
        let mut effects = Vec::new();
        match event {
            SessionEvent::AgentStart => {
                self.meta.streaming = true;
                self.push_meta(&mut ops);
            }
            SessionEvent::AgentSettled { aborted } => {
                self.meta.streaming = false;
                self.active_assistant = None;
                self.last_tool_preview.clear();
                self.push_meta(&mut ops);
                effects.push(ViewEffect::AgentSettled { aborted: *aborted });
            }
            SessionEvent::TurnStart => {
                self.meta.streaming = true;
                self.push_meta(&mut ops);
            }
            SessionEvent::MessageStart { message } => match message {
                AgentMessage::User(u) => {
                    let images = match &u.content {
                        MessageContent::Blocks(blocks) => {
                            blocks.iter().filter(|b| b.is_image()).count()
                        }
                        MessageContent::Text(_) => 0,
                    };
                    let id = self.alloc_id();
                    let item = self.bump_or_insert(
                        id,
                        ViewItemKind::User {
                            text: u.content.text(),
                            image_count: images,
                        },
                    );
                    self.push_upsert(item, &mut ops);
                }
                AgentMessage::Assistant(a) => {
                    let id = self.alloc_id();
                    let tokens = a.usage.total();
                    let item = self.bump_or_insert(
                        id.clone(),
                        ViewItemKind::Assistant {
                            blocks: a.content.clone(),
                            stop_reason: a.stop_reason,
                            error_message: a.error_message.clone(),
                            streaming: true,
                            tokens,
                        },
                    );
                    self.active_assistant = Some(id);
                    self.push_upsert(item, &mut ops);
                }
                AgentMessage::ToolResult(r) => {
                    self.record_tool_result(r, &mut ops);
                }
                _ => {}
            },
            SessionEvent::MessageUpdate { message, event } => {
                let Some(item_id) = self.active_assistant.clone().or_else(|| {
                    self.items.iter().rev().find_map(|item| match &item.kind {
                        ViewItemKind::Assistant {
                            streaming: true, ..
                        } => Some(item.id.clone()),
                        _ => None,
                    })
                }) else {
                    return (ops, effects);
                };
                self.active_assistant = Some(item_id.clone());
                let tokens = message.usage.total();
                let current_tokens = self
                    .item(&item_id)
                    .and_then(|item| match &item.kind {
                        ViewItemKind::Assistant { tokens, .. } => Some(*tokens),
                        _ => None,
                    })
                    .unwrap_or(0);
                if tokens != current_tokens {
                    self.push_op(
                        ViewOp::AssistantTokens {
                            item_id: item_id.clone(),
                            tokens,
                            streaming: true,
                        },
                        &mut ops,
                    );
                }
                match event {
                    dipi_ai::types::AssistantStreamEvent::TextDelta {
                        content_index,
                        delta,
                        ..
                    } => {
                        if !delta.is_empty() {
                            self.push_op(
                                ViewOp::AppendText {
                                    item_id,
                                    content_index: *content_index,
                                    text: delta.clone(),
                                },
                                &mut ops,
                            );
                        }
                    }
                    dipi_ai::types::AssistantStreamEvent::ThinkingDelta {
                        content_index,
                        delta,
                        ..
                    } => {
                        if !delta.is_empty() {
                            self.push_op(
                                ViewOp::AppendThinking {
                                    item_id,
                                    content_index: *content_index,
                                    text: delta.clone(),
                                },
                                &mut ops,
                            );
                        }
                    }
                    dipi_ai::types::AssistantStreamEvent::ToolcallStart {
                        content_index,
                        partial,
                    }
                    | dipi_ai::types::AssistantStreamEvent::ToolcallEnd {
                        content_index,
                        partial,
                    } => {
                        if let Some(ContentBlock::ToolCall { id, name, .. }) =
                            partial.content.get(*content_index)
                        {
                            self.push_op(
                                ViewOp::ToolCallMeta {
                                    item_id,
                                    content_index: *content_index,
                                    id: id.clone(),
                                    name: name.clone(),
                                },
                                &mut ops,
                            );
                        }
                    }
                    dipi_ai::types::AssistantStreamEvent::ToolcallDelta {
                        content_index,
                        delta,
                        partial,
                    } => {
                        if let Some(ContentBlock::ToolCall { id, name, .. }) =
                            partial.content.get(*content_index)
                        {
                            self.push_op(
                                ViewOp::ToolCallMeta {
                                    item_id: item_id.clone(),
                                    content_index: *content_index,
                                    id: id.clone(),
                                    name: name.clone(),
                                },
                                &mut ops,
                            );
                        }
                        if !delta.is_empty() {
                            self.push_op(
                                ViewOp::AppendToolArgs {
                                    item_id,
                                    content_index: *content_index,
                                    delta: delta.clone(),
                                },
                                &mut ops,
                            );
                        }
                    }
                    _ => {}
                }
            }
            SessionEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(a) => {
                    let id = self
                        .active_assistant
                        .take()
                        .or_else(|| {
                            self.items.iter().rev().find_map(|item| match item.kind {
                                ViewItemKind::Assistant { .. } => Some(item.id.clone()),
                                _ => None,
                            })
                        })
                        .unwrap_or_else(|| self.alloc_id());
                    let item = self.bump_or_insert(
                        id,
                        ViewItemKind::Assistant {
                            blocks: a.content.clone(),
                            stop_reason: a.stop_reason,
                            error_message: a.error_message.clone(),
                            streaming: false,
                            tokens: a.usage.total(),
                        },
                    );
                    self.push_upsert(item, &mut ops);
                }
                AgentMessage::User(u) => {
                    let images = match &u.content {
                        MessageContent::Blocks(blocks) => {
                            blocks.iter().filter(|b| b.is_image()).count()
                        }
                        MessageContent::Text(_) => 0,
                    };
                    let text = u.content.text();
                    if let Some(item) = self
                        .items
                        .iter()
                        .rev()
                        .find(|item| matches!(item.kind, ViewItemKind::User { .. }))
                        && let ViewItemKind::User {
                            text: existing_text,
                            image_count,
                        } = &item.kind
                        && (*existing_text != text || *image_count != images)
                    {
                        let mut updated = item.clone();
                        updated.version += 1;
                        updated.kind = ViewItemKind::User {
                            text,
                            image_count: images,
                        };
                        self.push_upsert(updated, &mut ops);
                    }
                }
                AgentMessage::ToolResult(r) => {
                    self.record_tool_result(r, &mut ops);
                }
                _ => {}
            },
            SessionEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => {
                let id = format!("tool:{tool_call_id}");
                let item = self.bump_or_insert(
                    id,
                    ViewItemKind::Tool {
                        tool_call_id: tool_call_id.clone(),
                        name: tool_name.clone(),
                        args: args.clone(),
                        status: "running".into(),
                        output: String::new(),
                        duration_ms: None,
                    },
                );
                self.last_tool_preview.remove(tool_call_id);
                self.push_upsert(item, &mut ops);
            }
            SessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => {
                let id = format!("tool:{tool_call_id}");
                let output = event_result_text(partial_result);
                if self.item(&id).is_none() {
                    let item = self.bump_or_insert(
                        id.clone(),
                        ViewItemKind::Tool {
                            tool_call_id: tool_call_id.clone(),
                            name: String::new(),
                            args: Value::Null,
                            status: "running".into(),
                            output: String::new(),
                            duration_ms: None,
                        },
                    );
                    self.push_upsert(item, &mut ops);
                }
                let previous = self.last_tool_preview.get(tool_call_id).cloned();
                if let Some(prev) = previous
                    && output.starts_with(&prev)
                    && output.len() > prev.len()
                {
                    let delta = output[prev.len()..].to_string();
                    self.last_tool_preview.insert(tool_call_id.clone(), output);
                    self.push_op(ViewOp::AppendToolOutput { item_id: id, delta }, &mut ops);
                } else {
                    self.last_tool_preview
                        .insert(tool_call_id.clone(), output.clone());
                    self.push_op(
                        ViewOp::SetToolOutput {
                            item_id: id,
                            output,
                        },
                        &mut ops,
                    );
                }
            }
            SessionEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                duration_ms,
            } => {
                self.last_tool_preview.remove(tool_call_id);
                let id = format!("tool:{tool_call_id}");
                let output = event_result_text(result);
                let status = tool_result_status(*is_error, &output).to_string();
                if self.item(&id).is_none() {
                    let item = self.bump_or_insert(
                        id.clone(),
                        ViewItemKind::Tool {
                            tool_call_id: tool_call_id.clone(),
                            name: tool_name.clone(),
                            args: Value::Null,
                            status: "running".into(),
                            output: String::new(),
                            duration_ms: None,
                        },
                    );
                    self.push_upsert(item, &mut ops);
                }
                self.push_op(
                    ViewOp::SetToolEnd {
                        item_id: id,
                        status,
                        output,
                        duration_ms: *duration_ms,
                    },
                    &mut ops,
                );
            }
            SessionEvent::QueueUpdate {
                steering_items,
                follow_up_items,
            } => {
                self.meta.steering_items = steering_items.clone();
                self.meta.follow_up_items = follow_up_items.clone();
                self.push_meta(&mut ops);
            }
            SessionEvent::SessionInfoChanged { name } => {
                self.meta.session_name = name.clone();
                self.push_meta(&mut ops);
                effects.push(ViewEffect::SessionInfoChanged { name: name.clone() });
            }
            SessionEvent::ThinkingLevelChanged { level } => {
                self.meta.thinking_level = Some(level.clone());
                self.push_meta(&mut ops);
                effects.push(ViewEffect::ThinkingLevelChanged {
                    level: level.clone(),
                });
            }
            SessionEvent::CompactionStart { reason } => {
                self.meta.is_compacting = true;
                self.meta.compaction = Some(CompactionStatus {
                    id: CompactionStatus::new_id(),
                    reason: reason.clone(),
                    status: "running".into(),
                    tokens_before: None,
                    tokens_after: None,
                    error_message: None,
                });
                self.push_meta(&mut ops);
                effects.push(ViewEffect::CompactionChanged);
            }
            SessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                error_message,
                ..
            } => {
                let id = self
                    .meta
                    .compaction
                    .as_ref()
                    .map(|c| c.id.clone())
                    .unwrap_or_else(CompactionStatus::new_id);
                let status = if result.is_some() {
                    "done"
                } else if *aborted {
                    "cancelled"
                } else {
                    "error"
                };
                self.meta.is_compacting = false;
                self.meta.compaction = Some(CompactionStatus {
                    id,
                    reason: reason.clone(),
                    status: status.into(),
                    tokens_before: result.as_ref().map(|r| r.tokens_before),
                    tokens_after: result.as_ref().and_then(|r| r.estimated_tokens_after),
                    error_message: error_message.clone(),
                });
                self.push_meta(&mut ops);
                if let Some(result) = result {
                    if !result.context_messages.is_empty() {
                        self.replace_items_from_messages(
                            &result.context_messages,
                            result.tokens_before,
                            result.estimated_tokens_after,
                            &mut ops,
                        );
                    } else {
                        let item_id = self.alloc_id();
                        let item = self.bump_or_insert(
                            item_id,
                            ViewItemKind::CompactionSummary {
                                summary: result.summary.clone(),
                                tokens_before: result.tokens_before,
                                tokens_after: result.estimated_tokens_after,
                            },
                        );
                        self.push_upsert(item, &mut ops);
                    }
                }
                effects.push(ViewEffect::CompactionChanged);
            }
            SessionEvent::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => effects.push(ViewEffect::AutoRetryStart {
                attempt: *attempt,
                max_attempts: *max_attempts,
                delay_ms: *delay_ms,
                error_message: error_message.clone(),
            }),
            SessionEvent::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => effects.push(ViewEffect::AutoRetryEnd {
                success: *success,
                attempt: *attempt,
                final_error: final_error.clone(),
            }),
            SessionEvent::BashExecutionUpdate { delta, .. } => {
                effects.push(ViewEffect::BashExecutionUpdate {
                    delta: delta.clone(),
                });
            }
            SessionEvent::CwdChanged { cwd } => {
                self.meta.cwd = cwd.clone();
                self.push_meta(&mut ops);
                effects.push(ViewEffect::CwdChanged { cwd: cwd.clone() });
            }
            SessionEvent::QuestionAsked {
                question_id,
                question,
                options,
            } => {
                self.meta.question = Some(ViewQuestion {
                    question_id: question_id.clone(),
                    question: question.clone(),
                    options: options.clone(),
                });
                self.push_meta(&mut ops);
            }
            SessionEvent::QuestionAnswered {
                answer, cancelled, ..
            } => {
                self.meta.question = None;
                self.push_meta(&mut ops);
                effects.push(ViewEffect::QuestionAnswered {
                    answer: answer.clone(),
                    cancelled: *cancelled,
                });
            }
            _ => {}
        }
        (ops, effects)
    }

    fn replace_items_from_messages(
        &mut self,
        messages: &[AgentMessage],
        tokens_before: u64,
        tokens_after: Option<u64>,
        ops: &mut Vec<ViewOp>,
    ) {
        for item in &self.items {
            ops.push(ViewOp::Remove {
                item_id: item.id.clone(),
            });
        }
        let mut items = Vec::new();
        for (idx, message) in messages.iter().enumerate() {
            if let Some(mut item) = message_to_view_item(message, idx + 1) {
                if let ViewItemKind::CompactionSummary {
                    tokens_before: before,
                    tokens_after: after,
                    ..
                } = &mut item.kind
                {
                    *before = tokens_before;
                    *after = tokens_after;
                }
                items.push(item);
            }
        }
        self.next_seq = messages.len() as u64 + 1;
        self.active_assistant = None;
        self.last_tool_preview.clear();
        self.items = items;
        for item in &self.items {
            ops.push(ViewOp::Upsert { item: item.clone() });
        }
    }

    fn record_tool_result(&mut self, r: &dipi_ai::types::ToolResultMessage, ops: &mut Vec<ViewOp>) {
        let text = r.content_text();
        let id = format!("tool:{}", r.tool_call_id);
        if let Some(existing) = self.items.iter_mut().find(|i| i.id == id) {
            existing.version += 1;
            if let ViewItemKind::Tool { status, output, .. } = &mut existing.kind {
                *status = tool_result_status(r.is_error, &text).to_string();
                *output = text;
            }
            let item = existing.clone();
            ops.push(ViewOp::Upsert { item });
        } else {
            let id = format!("tr:{}", r.tool_call_id);
            let item = self.bump_or_insert(
                id,
                ViewItemKind::ToolResult {
                    tool_call_id: r.tool_call_id.clone(),
                    name: r.tool_name.clone(),
                    content: text,
                    is_error: r.is_error,
                },
            );
            self.push_upsert(item, ops);
        }
    }
}

/// Helper for tests: compute a canonical textual projection of a session model.
pub fn model_fingerprint(model: &SessionViewModel) -> Value {
    json!({
        "items": serde_json::to_value(&model.items).unwrap_or(Value::Null),
        "meta": serde_json::to_value(&model.meta).unwrap_or(Value::Null),
    })
}

/// Helper used by server/tests to apply an artificial tool preview payload.
pub fn tool_preview_json(text: &str, is_error: bool) -> Value {
    tool_result_to_event_json(&[ContentBlock::text(text)], &None, &None, is_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dipi_ai::types::AssistantMessage;

    #[test]
    fn patch_sync_matches_authoritative_reducer() {
        let model = dipi_ai::models::builtin_models()
            .into_iter()
            .next()
            .unwrap();
        let mut server = SessionViewModel::new("s1");
        let mut client = SessionViewModel::new("s1");
        let mut revision = 0u64;
        let mut publish =
            |server: &mut SessionViewModel, client: &mut SessionViewModel, event: SessionEvent| {
                let (ops, effects) = server.record_event(&event);
                revision += 1;
                let patch = SessionPatch {
                    protocol_version: VIEW_PROTOCOL_VERSION,
                    session_id: "s1".into(),
                    base_revision: client.revision,
                    revision,
                    ops,
                    effects,
                };
                let _ = client.apply_patch(&patch).expect("patch applies");
                assert_eq!(model_fingerprint(server), model_fingerprint(client));
            };
        let mut assistant = AssistantMessage::empty(&model);
        assistant.content.push(ContentBlock::text(""));
        publish(&mut server, &mut client, SessionEvent::AgentStart);
        publish(
            &mut server,
            &mut client,
            SessionEvent::MessageStart {
                message: AgentMessage::User(dipi_ai::types::UserMessage::text("hi")),
            },
        );
        publish(
            &mut server,
            &mut client,
            SessionEvent::MessageStart {
                message: AgentMessage::Assistant(assistant.clone()),
            },
        );
        assistant.content = vec![ContentBlock::text("hello")];
        publish(
            &mut server,
            &mut client,
            SessionEvent::MessageUpdate {
                message: assistant.clone(),
                event: dipi_ai::types::AssistantStreamEvent::TextDelta {
                    content_index: 0,
                    delta: "hello".into(),
                    partial: assistant.clone(),
                },
            },
        );
        publish(
            &mut server,
            &mut client,
            SessionEvent::MessageEnd {
                message: AgentMessage::Assistant(assistant),
            },
        );
        publish(
            &mut server,
            &mut client,
            SessionEvent::ToolExecutionStart {
                tool_call_id: "t1".into(),
                tool_name: "bash".into(),
                args: json!({"command": "echo hi"}),
            },
        );
        publish(
            &mut server,
            &mut client,
            SessionEvent::ToolExecutionUpdate {
                tool_call_id: "t1".into(),
                tool_name: "bash".into(),
                args: json!({}),
                partial_result: tool_preview_json("h", false),
            },
        );
        publish(
            &mut server,
            &mut client,
            SessionEvent::ToolExecutionUpdate {
                tool_call_id: "t1".into(),
                tool_name: "bash".into(),
                args: json!({}),
                partial_result: tool_preview_json("hi", false),
            },
        );
        publish(
            &mut server,
            &mut client,
            SessionEvent::ToolExecutionEnd {
                tool_call_id: "t1".into(),
                tool_name: "bash".into(),
                result: tool_preview_json("hi", false),
                is_error: false,
                duration_ms: Some(2),
            },
        );
        assert!(server.last_tool_preview.is_empty());
        assert!(client.last_tool_preview.is_empty());
        // Revision gap is rejected.
        let bad = SessionPatch {
            protocol_version: VIEW_PROTOCOL_VERSION,
            session_id: "s1".into(),
            base_revision: 0,
            revision: 99,
            ops: vec![],
            effects: vec![],
        };
        assert!(matches!(
            client.apply_patch(&bad),
            Err(PatchError::RevisionMismatch { .. })
        ));
    }

    #[test]
    fn compaction_events_update_meta_and_add_full_summary_item() {
        let mut view = SessionViewModel::new("s3");
        let (ops, effects) = view.record_event(&SessionEvent::CompactionStart {
            reason: "manual".into(),
        });
        assert!(view.meta.is_compacting);
        assert_eq!(
            view.meta.compaction.as_ref().map(|c| c.status.as_str()),
            Some("running")
        );
        assert!(ops.iter().any(|op| matches!(op, ViewOp::SetMeta { .. })));
        assert_eq!(effects, vec![ViewEffect::CompactionChanged]);

        let result = dipi_core::compaction::CompactionResult {
            summary: "## Goal\nkeep the full summary text".into(),
            first_kept_entry_id: "e1".into(),
            tokens_before: 12_000,
            estimated_tokens_after: Some(900),
            usage: None,
            details: None,
            context_messages: Vec::new(),
        };
        let (ops, effects) = view.record_event(&SessionEvent::CompactionEnd {
            reason: "manual".into(),
            result: Some(result),
            aborted: false,
            will_retry: false,
            error_message: None,
        });
        assert!(!view.meta.is_compacting);
        let status = view.meta.compaction.as_ref().unwrap();
        assert_eq!(status.status, "done");
        assert_eq!(status.tokens_before, Some(12_000));
        assert_eq!(status.tokens_after, Some(900));
        assert_eq!(effects, vec![ViewEffect::CompactionChanged]);
        let item = view
            .items
            .iter()
            .rev()
            .find(|item| matches!(item.kind, ViewItemKind::CompactionSummary { .. }))
            .expect("compaction summary item");
        match &item.kind {
            ViewItemKind::CompactionSummary {
                summary,
                tokens_before,
                tokens_after,
            } => {
                assert!(summary.contains("keep the full summary text"));
                assert_eq!(*tokens_before, 12_000);
                assert_eq!(*tokens_after, Some(900));
            }
            _ => unreachable!(),
        }
        assert!(ops.iter().any(|op| matches!(op, ViewOp::Upsert { .. })));
    }

    #[test]
    fn compaction_replaces_view_items_with_projected_context() {
        let model = dipi_ai::models::builtin_models()
            .into_iter()
            .next()
            .unwrap();
        let mut view = SessionViewModel::new("s-trim");
        view.record_event(&SessionEvent::MessageStart {
            message: AgentMessage::User(dipi_ai::types::UserMessage::text("old question")),
        });
        let mut old_assistant = dipi_ai::types::AssistantMessage::empty(&model);
        old_assistant.content.push(ContentBlock::text("old answer"));
        view.record_event(&SessionEvent::MessageEnd {
            message: AgentMessage::Assistant(old_assistant),
        });
        view.record_event(&SessionEvent::CompactionStart {
            reason: "manual".into(),
        });
        let context = vec![
            AgentMessage::CompactionSummary(dipi_ai::types::CompactionSummaryMessage {
                summary: "## Goal\ncompact summary".into(),
                tokens_before: 12_000,
                timestamp: 1,
            }),
            AgentMessage::User(dipi_ai::types::UserMessage::text("kept question")),
        ];
        let result = dipi_core::compaction::CompactionResult {
            summary: "## Goal\ncompact summary".into(),
            first_kept_entry_id: "e1".into(),
            tokens_before: 12_000,
            estimated_tokens_after: Some(900),
            usage: None,
            details: None,
            context_messages: context,
        };
        let (ops, _) = view.record_event(&SessionEvent::CompactionEnd {
            reason: "manual".into(),
            result: Some(result),
            aborted: false,
            will_retry: false,
            error_message: None,
        });
        assert_eq!(view.items.len(), 2);
        assert!(
            !view.items.iter().any(
                |i| matches!(&i.kind, ViewItemKind::User { text, .. } if text == "old question")
            )
        );
        assert!(matches!(
            &view.items[0].kind,
            ViewItemKind::CompactionSummary {
                tokens_before: 12000,
                tokens_after: Some(900),
                summary,
            } if summary.contains("compact summary")
        ));
        assert!(matches!(
            &view.items[1].kind,
            ViewItemKind::User { text, .. } if text == "kept question"
        ));
        // Old item removals and replacement upserts are both shipped.
        assert!(ops.iter().any(|op| matches!(op, ViewOp::Remove { .. })));
        let mut client = SessionViewModel::from_snapshot(SessionSnapshot {
            protocol_version: VIEW_PROTOCOL_VERSION,
            session_id: "s-trim".into(),
            revision: 0,
            items: vec![
                ViewItem {
                    id: "m:1".into(),
                    version: 1,
                    kind: ViewItemKind::User {
                        text: "old question".into(),
                        image_count: 0,
                    },
                },
                ViewItem {
                    id: "m:2".into(),
                    version: 1,
                    kind: ViewItemKind::Info { text: "old".into() },
                },
            ],
            meta: ViewMeta::default(),
        })
        .unwrap();
        view.revision = 1;
        let patch = SessionPatch {
            protocol_version: VIEW_PROTOCOL_VERSION,
            session_id: "s-trim".into(),
            base_revision: 0,
            revision: 1,
            ops,
            effects: Vec::new(),
        };
        client.apply_patch(&patch).unwrap();
        assert_eq!(model_fingerprint(&view), model_fingerprint(&client));
    }

    #[test]
    fn snapshot_roundtrip_preserves_items_and_meta() {
        let model = dipi_ai::models::builtin_models()
            .into_iter()
            .next()
            .unwrap();
        let mut view = SessionViewModel::new("s2");
        view.record_event(&SessionEvent::MessageStart {
            message: AgentMessage::User(dipi_ai::types::UserMessage::text("hello")),
        });
        let snapshot = view.snapshot();
        let restored = SessionViewModel::from_snapshot(snapshot).unwrap();
        assert_eq!(restored.items.len(), 1);
        assert_eq!(restored.session_id, "s2");
        let _ = model;
    }
}
