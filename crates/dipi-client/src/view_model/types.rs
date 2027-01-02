use dipi_ai::types::{ContentBlock, StopReason};
use dipi_core::agent::{CompactionStatus, PendingPromptInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VIEW_PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewItemKind {
    User {
        text: String,
        image_count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_op_id: Option<String>,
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

#[derive(Clone, Debug, Default)]
pub struct SessionViewModel {
    pub session_id: String,
    pub revision: u64,
    pub items: Vec<ViewItem>,
    pub meta: ViewMeta,
    pub(crate) next_seq: u64,
    pub(crate) active_assistant: Option<String>,
    pub(crate) last_tool_preview: std::collections::HashMap<String, String>,
}
