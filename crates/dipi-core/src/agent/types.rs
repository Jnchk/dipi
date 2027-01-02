use super::*;

#[derive(Clone, Default)]
pub struct EventBus {
    tx: Option<mpsc::UnboundedSender<SessionEvent>>,
    callback: Option<Arc<dyn Fn(SessionEvent) + Send + Sync>>,
}

impl EventBus {
    pub fn new(tx: mpsc::UnboundedSender<SessionEvent>) -> Self {
        Self {
            tx: Some(tx),
            callback: None,
        }
    }
    pub fn callback(callback: Arc<dyn Fn(SessionEvent) + Send + Sync>) -> Self {
        Self {
            tx: None,
            callback: Some(callback),
        }
    }
    pub fn emit(&self, event: SessionEvent) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(event);
        } else if let Some(callback) = &self.callback {
            callback(event);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PromptOrigin {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(
        rename = "sessionName",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub session_name: Option<String>,
    #[serde(
        rename = "sourceToolCallId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub source_tool_call_id: Option<String>,
    #[serde(default)]
    pub chain: Vec<String>,
    #[serde(default)]
    pub depth: u32,
    #[serde(
        rename = "callbackId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub callback_id: Option<String>,
    #[serde(rename = "callbackHops", default)]
    pub callback_hops: u32,
    #[serde(rename = "requestId", default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(rename = "groupId", default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(rename = "watchId", default, skip_serializing_if = "Option::is_none")]
    pub watch_id: Option<String>,
    #[serde(rename = "inboxId", default, skip_serializing_if = "Option::is_none")]
    pub inbox_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Client-side optimistic prompt correlation id (TUI user prompts only).
    #[serde(
        rename = "clientOpId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub client_op_id: Option<String>,
}

impl PromptOrigin {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            session_name: None,
            source_tool_call_id: None,
            chain: Vec::new(),
            depth: 0,
            callback_id: None,
            callback_hops: 0,
            request_id: None,
            group_id: None,
            watch_id: None,
            inbox_id: None,
            kind: None,
            client_op_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingPromptInfo {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<PromptOrigin>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct QueuedPrompt {
    #[serde(default)]
    pub id: String,
    pub text: String,
    pub images: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<PromptOrigin>,
}

impl QueuedPrompt {
    pub fn new(text: String, images: Vec<ContentBlock>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            text,
            images,
            origin: None,
        }
    }
    pub fn with_origin(mut self, origin: PromptOrigin) -> Self {
        self.origin = Some(origin);
        self
    }
    pub fn info(&self) -> PendingPromptInfo {
        PendingPromptInfo {
            id: self.id.clone(),
            text: self.text.clone(),
            origin: self.origin.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptSendMode {
    Auto,
    Prompt,
    Steer,
    FollowUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptSendOutcome {
    Started,
    WaitingCompaction,
    Steered,
    Queued,
}

impl PromptSendOutcome {
    pub fn disposition(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::WaitingCompaction => "waiting_compaction",
            Self::Steered => "steered",
            Self::Queued => "queued",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LastRunSummary {
    pub last_assistant_text: String,
    pub error_message: Option<String>,
    pub aborted: bool,
    pub finished: bool,
    pub message_count: usize,
    pub origin_request_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamingBehavior {
    Steer,
    FollowUp,
}

#[derive(Debug, Clone, Default)]
pub struct PromptRunResult {
    pub messages: Vec<AgentMessage>,
    pub last_assistant: Option<AssistantMessage>,
    pub aborted: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct LiveToolState {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args: Value,
    pub output: Value,
    pub status: String,
    pub is_error: bool,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct LiveQuestion {
    pub question_id: String,
    pub question: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CompactionStatus {
    pub id: String,
    pub reason: String,
    /// `"running"`, `"done"`, `"cancelled"`, or `"error"`.
    pub status: String,
    pub tokens_before: Option<u64>,
    pub tokens_after: Option<u64>,
    pub error_message: Option<String>,
}

impl CompactionStatus {
    pub fn new_id() -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

pub(crate) fn latest_persisted_compaction(session: &SessionManager) -> Option<CompactionStatus> {
    for entry in session.entries.iter().rev() {
        if entry.kind != "compaction_result" {
            continue;
        }
        let Some(value) = entry.get("compaction") else {
            continue;
        };
        let Ok(mut status) = serde_json::from_value::<CompactionStatus>(value.clone()) else {
            continue;
        };
        if status.status == "running" {
            status.status = "error".into();
            status.error_message = Some("Compaction interrupted".into());
        }
        return Some(status);
    }
    None
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LiveState {
    pub streaming: bool,
    pub assistant: Option<AssistantMessage>,
    pub tools: Vec<LiveToolState>,
    #[serde(default)]
    pub question: Option<LiveQuestion>,
    /// Latest manual/auto compaction progress/result for this session. Persisted
    /// as a `compaction_result` JSONL entry after completion so it can be
    /// recovered after switching sessions or restarting serve.
    #[serde(default)]
    pub compaction: Option<CompactionStatus>,
    /// Pending queued prompts included in live snapshots (stable ids + origin).
    #[serde(rename = "steeringItems", default)]
    pub steering_items: Vec<PendingPromptInfo>,
    #[serde(rename = "followUpItems", default)]
    pub follow_up_items: Vec<PendingPromptInfo>,
}

#[derive(Debug)]
pub(crate) enum QuestionReply {
    Answer(String),
    Cancelled,
}

pub(crate) struct PendingQuestion {
    pub(crate) question_id: String,
    pub(crate) sender: tokio::sync::oneshot::Sender<QuestionReply>,
}

pub struct AgentSessionConfig {
    pub paths: AppPaths,
    pub settings: Settings,
    pub registry: Arc<ModelRegistry>,
    pub resources: ResourceLoader,
    pub session: SessionManager,
    pub model: Model,
    pub thinking_level: ThinkingLevel,
    pub mcp: Arc<McpManager>,
    pub selection: ToolSelection,
    pub events: EventBus,
    pub extensions: Arc<dyn ExtensionHost>,
    pub cli_tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub no_builtin_tools: bool,
    pub no_tools: bool,
    pub no_mcp: bool,
}

pub(crate) struct AttemptOutcome {
    pub(crate) started: bool,
    /// The failed assistant message was already emitted before an aborted retry.
    pub(crate) finished: bool,
}

pub(crate) fn is_context_overflow(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "context length",
        "context window",
        "context_length_exceeded",
        "maximum context",
        "too many tokens",
        "prompt is too long",
        "exceeds the context",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}
