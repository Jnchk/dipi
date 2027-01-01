use crate::compaction::{
    CompactionResult, finalize_compaction, generate_summary, prepare_compaction,
    should_auto_compact,
};
use crate::config::{AppPaths, Settings};
use crate::context::{ResourceLoader, SystemPromptInput, build_system_prompt};
use crate::events::{SessionEvent, tool_result_to_event_json};
use crate::extensions::ExtensionHost;
use crate::messages::{convert_to_llm, user_message_from_prompt};
use crate::model_registry::ModelRegistry;
use crate::session::{SessionManager, export_session_html};
use crate::tools_registry::{ToolRegistry, ToolSelection, resolve_tool_selection};
use dipi_ai::api::{EventSink, StreamRequest, stream_model};
use dipi_ai::types::{
    AgentMessage, AssistantMessage, AssistantStreamEvent, BashExecutionMessage, ContentBlock,
    LlmMessage, Model, StopReason, SystemMessage, ThinkingLevel, ToolDefinition, UserMessage,
    now_ms,
};
use dipi_mcp::{
    McpManager, McpPromptResult, parse_prompt_arguments, prompt_result_parts,
    prompt_result_to_content,
};
use dipi_tools::{ToolContext, ToolResult, UpdateCallback};
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use tokio::sync::{Mutex, Notify, RwLock, mpsc};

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

fn latest_persisted_compaction(session: &SessionManager) -> Option<CompactionStatus> {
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
enum QuestionReply {
    Answer(String),
    Cancelled,
}

struct PendingQuestion {
    question_id: String,
    sender: tokio::sync::oneshot::Sender<QuestionReply>,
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
}

pub struct AgentSession {
    pub paths: AppPaths,
    pub cwd: RwLock<PathBuf>,
    pub settings: Settings,
    pub registry: Arc<ModelRegistry>,
    pub resources: Mutex<ResourceLoader>,
    pub session: Mutex<SessionManager>,
    pub model: RwLock<Model>,
    pub thinking_level: RwLock<ThinkingLevel>,
    pub tool_registry: ToolRegistry,
    pub selection: RwLock<ToolSelection>,
    pub mcp: StdRwLock<Arc<McpManager>>,
    pub events: StdMutex<EventBus>,
    pub live: StdMutex<LiveState>,
    pending_question: StdMutex<Option<PendingQuestion>>,
    pub is_streaming: AtomicBool,
    pub is_compacting: AtomicBool,
    pub abort_slot: StdMutex<Option<dipi_ai::CancelToken>>,
    pub bash_abort_tokens: StdMutex<std::collections::HashMap<String, dipi_ai::CancelToken>>,
    pub abort_retry_slot: StdMutex<Option<dipi_ai::CancelToken>>,
    pub idle_notify: Notify,
    pub dispatch_lock: Mutex<()>,
    pub active_origin: StdMutex<Option<PromptOrigin>>,
    pub session_control: StdMutex<Option<Arc<dyn dipi_session_api::SessionControl>>>,
    pub last_run: StdMutex<LastRunSummary>,
    pub event_revision: std::sync::atomic::AtomicU64,
    pub error_seq: std::sync::atomic::AtomicU64,
    pub abort_seq: std::sync::atomic::AtomicU64,
    pub max_pending_prompts: std::sync::atomic::AtomicUsize,
    pub steering: Mutex<VecDeque<QueuedPrompt>>,
    pub follow_up: Mutex<VecDeque<QueuedPrompt>>,
    pub steering_mode: StdMutex<String>,
    pub follow_up_mode: StdMutex<String>,
    pub auto_compaction_enabled: AtomicBool,
    pub auto_retry_enabled: AtomicBool,
    pub extensions: Arc<dyn ExtensionHost>,
    pub cli_tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub no_builtin_tools: bool,
    pub no_tools: bool,
    pub system_message_written: AtomicBool,
}

impl AgentSession {
    pub async fn new(config: AgentSessionConfig) -> Arc<Self> {
        let auto_compaction_enabled = config.settings.compaction_enabled();
        let auto_retry_enabled = config.settings.retry_enabled();
        let steering_mode = config.settings.steering_mode().to_string();
        let follow_up_mode = config.settings.follow_up_mode().to_string();
        let thinking_level = config.model.clamp_thinking(config.thinking_level);
        let initial_cwd = config.paths.cwd.clone();
        let initial_live = LiveState {
            compaction: latest_persisted_compaction(&config.session),
            ..Default::default()
        };
        Arc::new(Self {
            paths: config.paths,
            cwd: RwLock::new(initial_cwd),
            settings: config.settings,
            registry: config.registry,
            resources: Mutex::new(config.resources),
            session: Mutex::new(config.session),
            model: RwLock::new(config.model),
            thinking_level: RwLock::new(thinking_level),
            tool_registry: ToolRegistry::new(),
            selection: RwLock::new(config.selection),
            mcp: StdRwLock::new(config.mcp),
            events: StdMutex::new(config.events),
            live: StdMutex::new(initial_live),
            pending_question: StdMutex::new(None),
            is_streaming: AtomicBool::new(false),
            is_compacting: AtomicBool::new(false),
            abort_slot: StdMutex::new(None),
            bash_abort_tokens: StdMutex::new(std::collections::HashMap::new()),
            abort_retry_slot: StdMutex::new(None),
            idle_notify: Notify::new(),
            dispatch_lock: Mutex::new(()),
            active_origin: StdMutex::new(None),
            session_control: StdMutex::new(None),
            last_run: StdMutex::new(LastRunSummary::default()),
            event_revision: std::sync::atomic::AtomicU64::new(0),
            error_seq: std::sync::atomic::AtomicU64::new(0),
            abort_seq: std::sync::atomic::AtomicU64::new(0),
            max_pending_prompts: std::sync::atomic::AtomicUsize::new(5),
            steering: Mutex::new(VecDeque::new()),
            follow_up: Mutex::new(VecDeque::new()),
            steering_mode: StdMutex::new(steering_mode),
            follow_up_mode: StdMutex::new(follow_up_mode),
            auto_compaction_enabled: AtomicBool::new(auto_compaction_enabled),
            auto_retry_enabled: AtomicBool::new(auto_retry_enabled),
            extensions: config.extensions,
            cli_tools: config.cli_tools,
            exclude_tools: config.exclude_tools,
            no_builtin_tools: config.no_builtin_tools,
            no_tools: config.no_tools,
            system_message_written: AtomicBool::new(false),
        })
    }

    pub fn set_events(&self, events: EventBus) {
        *self.events.lock().unwrap() = events;
    }

    fn finish_run_summary(&self, result: &PromptRunResult, aborted: bool, message_count: usize) {
        let last_text = result
            .last_assistant
            .as_ref()
            .map(|a| a.text())
            .unwrap_or_default();
        let error_message = result.error.clone();
        if aborted {
            self.abort_seq.fetch_add(1, Ordering::SeqCst);
        } else if error_message.is_some() {
            self.error_seq.fetch_add(1, Ordering::SeqCst);
        }
        if let Ok(mut last) = self.last_run.lock() {
            *last = LastRunSummary {
                last_assistant_text: last_text,
                error_message,
                aborted,
                finished: true,
                message_count,
            };
        }
        if let Ok(mut origin) = self.active_origin.lock() {
            *origin = None;
        }
    }

    pub fn set_session_control(&self, control: Option<Arc<dyn dipi_session_api::SessionControl>>) {
        *self.session_control.lock().unwrap() = control;
    }

    pub fn session_control(&self) -> Option<Arc<dyn dipi_session_api::SessionControl>> {
        self.session_control.lock().unwrap().clone()
    }

    pub fn emit(&self, event: SessionEvent) {
        self.event_revision.fetch_add(1, Ordering::SeqCst);
        self.record_live_event(&event);
        if let Ok(bus) = self.events.lock() {
            bus.emit(event);
        }
    }

    fn record_live_event(&self, event: &SessionEvent) {
        let Ok(mut live) = self.live.lock() else {
            return;
        };
        match event {
            SessionEvent::AgentStart => {
                let compaction = live.compaction.take();
                *live = LiveState {
                    streaming: true,
                    compaction,
                    ..Default::default()
                };
            }
            SessionEvent::TurnStart => {
                live.streaming = true;
            }
            SessionEvent::AgentSettled { .. } => {
                let compaction = live.compaction.take();
                *live = LiveState {
                    compaction,
                    ..Default::default()
                };
            }
            SessionEvent::MessageStart { message } => match message {
                AgentMessage::Assistant(a) => {
                    live.streaming = true;
                    live.assistant = Some(a.clone());
                }
                AgentMessage::ToolResult(r) => {
                    live.tools.retain(|t| t.tool_call_id != r.tool_call_id);
                }
                _ => {}
            },
            SessionEvent::MessageUpdate { message, .. } => {
                live.streaming = true;
                live.assistant = Some(message.clone());
            }
            SessionEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(_) => {
                    live.assistant = None;
                }
                AgentMessage::ToolResult(r) => {
                    live.tools.retain(|t| t.tool_call_id != r.tool_call_id);
                }
                _ => {}
            },
            SessionEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => {
                if let Some(tool) = live
                    .tools
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tool.tool_name = tool_name.clone();
                    tool.args = args.clone();
                    tool.output = Value::Null;
                    tool.status = "running".into();
                    tool.is_error = false;
                    tool.duration_ms = None;
                } else {
                    live.tools.push(LiveToolState {
                        tool_call_id: tool_call_id.clone(),
                        tool_name: tool_name.clone(),
                        args: args.clone(),
                        output: Value::Null,
                        status: "running".into(),
                        is_error: false,
                        duration_ms: None,
                    });
                }
            }
            SessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => {
                if let Some(tool) = live
                    .tools
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tool.output = partial_result.clone();
                }
            }
            SessionEvent::QuestionAsked {
                question_id,
                question,
                options,
            } => {
                live.question = Some(LiveQuestion {
                    question_id: question_id.clone(),
                    question: question.clone(),
                    options: options.clone(),
                });
            }
            SessionEvent::QuestionAnswered { question_id, .. } => {
                if live
                    .question
                    .as_ref()
                    .is_some_and(|q| q.question_id == *question_id)
                {
                    live.question = None;
                }
            }
            SessionEvent::CompactionStart { reason } => {
                live.compaction = Some(CompactionStatus {
                    id: CompactionStatus::new_id(),
                    reason: reason.clone(),
                    status: "running".into(),
                    tokens_before: None,
                    tokens_after: None,
                    error_message: None,
                });
            }
            SessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                error_message,
                ..
            } => {
                let id = live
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
                live.compaction = Some(CompactionStatus {
                    id,
                    reason: reason.clone(),
                    status: status.into(),
                    tokens_before: result.as_ref().map(|r| r.tokens_before),
                    tokens_after: result.as_ref().and_then(|r| r.estimated_tokens_after),
                    error_message: error_message.clone(),
                });
            }
            SessionEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                duration_ms,
                ..
            } => {
                if let Some(tool) = live
                    .tools
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tool.output = result.clone();
                    tool.status = if *is_error {
                        "error".into()
                    } else {
                        "done".into()
                    };
                    tool.is_error = *is_error;
                    tool.duration_ms = *duration_ms;
                }
            }
            _ => {}
        }
    }

    pub async fn get_messages_and_live_state(&self) -> (Vec<AgentMessage>, LiveState) {
        let session = self.session.lock().await;
        let messages = session.build_session_context(None).messages;
        let mut live = self.live.lock().unwrap().clone();
        // A final persisted assistant can briefly overlap the live assistant
        // between persistence and the MessageEnd event; de-duplicate it.
        if let Some(live_assistant) = &live.assistant
            && let Some(last) = messages.iter().rev().find_map(|m| match m {
                AgentMessage::Assistant(a) => Some(a),
                _ => None,
            })
            && last.timestamp == live_assistant.timestamp
        {
            live.assistant = None;
        }
        drop(session);
        live.steering_items = self
            .steering
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        live.follow_up_items = self
            .follow_up
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        (messages, live)
    }

    pub async fn model(&self) -> Model {
        self.model.read().await.clone()
    }

    pub async fn thinking_level(&self) -> ThinkingLevel {
        *self.thinking_level.read().await
    }

    pub async fn session_file(&self) -> Option<String> {
        self.session.lock().await.path_string()
    }

    pub async fn session_id(&self) -> String {
        self.session.lock().await.session_id.clone()
    }

    pub async fn cwd(&self) -> PathBuf {
        self.cwd.read().await.clone()
    }

    pub fn is_streaming(&self) -> bool {
        self.is_streaming.load(Ordering::SeqCst)
    }

    pub async fn wait_until_idle(&self) {
        loop {
            if !self.is_streaming() && !self.is_compacting.load(Ordering::SeqCst) {
                return;
            }
            self.idle_notify.notified().await;
        }
    }

    fn notify_idle(&self) {
        self.idle_notify.notify_waiters();
    }

    pub fn set_max_pending_prompts(&self, limit: usize) {
        self.max_pending_prompts
            .store(limit.max(1), Ordering::SeqCst);
    }

    pub fn max_pending_prompts(&self) -> usize {
        self.max_pending_prompts.load(Ordering::SeqCst)
    }

    pub async fn try_push_steering(&self, prompt: QueuedPrompt) -> Result<(), String> {
        let mut steering = self.steering.lock().await;
        let follow_up = self.follow_up.lock().await;
        if steering.len() + follow_up.len() >= self.max_pending_prompts() {
            return Err("queue_full".into());
        }
        steering.push_back(prompt);
        drop(follow_up);
        drop(steering);
        self.emit_queue_update().await;
        Ok(())
    }

    pub async fn try_push_follow_up(&self, prompt: QueuedPrompt) -> Result<(), String> {
        let steering = self.steering.lock().await;
        let mut follow_up = self.follow_up.lock().await;
        if steering.len() + follow_up.len() >= self.max_pending_prompts() {
            return Err("queue_full".into());
        }
        follow_up.push_back(prompt);
        drop(follow_up);
        drop(steering);
        self.emit_queue_update().await;
        Ok(())
    }

    pub async fn push_steering(&self, prompt: QueuedPrompt) {
        self.steering.lock().await.push_back(prompt);
        self.emit_queue_update().await;
    }

    pub async fn push_follow_up(&self, prompt: QueuedPrompt) {
        self.follow_up.lock().await.push_back(prompt);
        self.emit_queue_update().await;
    }

    async fn emit_queue_update(&self) {
        let steering_items = self
            .steering
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        let follow_up_items = self
            .follow_up
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        self.emit(SessionEvent::QueueUpdate {
            steering_items,
            follow_up_items,
        });
    }

    pub async fn clear_queue(&self) -> (Vec<String>, Vec<String>) {
        let steering: Vec<String> = self
            .steering
            .lock()
            .await
            .drain(..)
            .map(|p| p.text)
            .collect();
        let follow_up: Vec<String> = self
            .follow_up
            .lock()
            .await
            .drain(..)
            .map(|p| p.text)
            .collect();
        self.emit_queue_update().await;
        (steering, follow_up)
    }

    pub async fn clear_queue_items(&self, kind: &str) -> Vec<(String, PendingPromptInfo)> {
        let mut out = Vec::new();
        if kind == "all" || kind == "steer" {
            out.extend(
                self.steering
                    .lock()
                    .await
                    .drain(..)
                    .map(|p| ("steer".to_string(), p.info())),
            );
        }
        if kind == "all" || kind == "follow_up" || kind == "queue" || kind == "followUp" {
            out.extend(
                self.follow_up
                    .lock()
                    .await
                    .drain(..)
                    .map(|p| ("follow_up".to_string(), p.info())),
            );
        }
        if !out.is_empty() {
            self.emit_queue_update().await;
        }
        out
    }

    pub async fn cancel_queued_by_id(&self, steering: bool, id: &str) -> Option<PendingPromptInfo> {
        let queue = if steering {
            &self.steering
        } else {
            &self.follow_up
        };
        let removed = {
            let mut lock = queue.lock().await;
            let pos = lock.iter().position(|prompt| prompt.id == id)?;
            lock.remove(pos).map(|prompt| prompt.info())
        };
        if removed.is_some() {
            self.emit_queue_update().await;
        }
        removed
    }

    pub async fn pending_count(&self) -> usize {
        self.steering.lock().await.len() + self.follow_up.lock().await.len()
    }

    /// Remove the first queued prompt matching `text` from the steering or
    /// follow-up queue, emitting a fresh QueueUpdate when something changed.
    pub async fn cancel_queued(&self, steering: bool, text: &str) -> Option<String> {
        let queue = if steering {
            &self.steering
        } else {
            &self.follow_up
        };
        let removed = {
            let mut lock = queue.lock().await;
            let pos = lock.iter().position(|prompt| prompt.text == text)?;
            lock.remove(pos).map(|prompt| prompt.text)
        };
        if removed.is_some() {
            self.emit_queue_update().await;
        }
        removed
    }

    pub fn mcp_handle(&self) -> Arc<McpManager> {
        self.mcp.read().unwrap().clone()
    }

    pub async fn fetch_mcp_prompt(
        &self,
        server: &str,
        name: &str,
        args_text: &str,
        cancel: Option<&dipi_ai::CancelToken>,
    ) -> Result<McpPromptResult, String> {
        let arguments = parse_prompt_arguments(args_text)?;
        self.mcp_handle()
            .get_prompt_with_cancel(server, name, Some(arguments), cancel)
            .await
    }

    pub async fn resolve_input(
        &self,
        raw_text: &str,
    ) -> Result<(String, Vec<ContentBlock>), String> {
        if let Some(rest) = raw_text.trim_start().strip_prefix("/mcp:") {
            let (target, args) = match rest.find(char::is_whitespace) {
                Some(idx) => (&rest[..idx], rest[idx..].trim()),
                None => (rest, ""),
            };
            let (server, name) = target
                .split_once(':')
                .filter(|(s, n)| !s.trim().is_empty() && !n.trim().is_empty())
                .ok_or_else(|| {
                    "Usage: /mcp:<server>:<prompt> [key=value ... | JSON object]".to_string()
                })?;
            let result = self
                .fetch_mcp_prompt(server.trim(), name.trim(), args, None)
                .await?;
            let (mut text, images) = prompt_result_parts(&result);
            if text.trim().is_empty() && images.is_empty() {
                text = "[MCP prompt returned no content]".into();
            }
            let image_blocks = images
                .into_iter()
                .map(|(data, mime)| ContentBlock::image(data, mime))
                .collect();
            return Ok((text, image_blocks));
        }
        Ok((
            self.resources.lock().await.expand_input(raw_text),
            Vec::new(),
        ))
    }

    pub async fn expand_input(&self, text: &str) -> String {
        match self.resolve_input(text).await {
            Ok((resolved, _)) => resolved,
            Err(e) => format!("MCP prompt error: {e}"),
        }
    }

    pub async fn submit(
        self: &Arc<Self>,
        raw_text: String,
        mut images: Vec<ContentBlock>,
        behavior: Option<StreamingBehavior>,
    ) -> Result<String, String> {
        let (text, extra_images) = self.resolve_input(&raw_text).await?;
        images.extend(extra_images);
        let prompt = QueuedPrompt::new(text, images);
        if self.is_streaming.load(Ordering::SeqCst) {
            return match behavior {
                Some(StreamingBehavior::Steer) => {
                    self.push_steering(prompt).await;
                    Ok("queued".into())
                }
                Some(StreamingBehavior::FollowUp) => {
                    self.push_follow_up(prompt).await;
                    Ok("queued".into())
                }
                None => Err(
                    "Agent is streaming. Use streamingBehavior: \"steer\" or \"followUp\".".into(),
                ),
            };
        }
        if self
            .is_streaming
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("Agent is streaming".into());
        }
        let clone = self.clone();
        tokio::spawn(async move {
            // A manual compaction can be running while no agent loop is active;
            // wait for it to finish before starting the queued prompt.
            while clone.is_compacting.load(Ordering::SeqCst) {
                let notified = clone.idle_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !clone.is_compacting.load(Ordering::SeqCst) {
                    break;
                }
                notified.await;
            }
            clone.run_loop_with_prompt(Some(prompt)).await;
        });
        Ok("started".into())
    }

    /// Control-plane send with explicit target-state semantics:
    /// - auto: idle->prompt, streaming->steer, compacting->wait for compaction then start
    /// - prompt: refuse streaming, wait for compaction
    /// - steer/follow_up: refuse when not streaming (never strand a queued prompt)
    pub async fn send_with_mode(
        self: &Arc<Self>,
        prompt: QueuedPrompt,
        mode: PromptSendMode,
    ) -> Result<PromptSendOutcome, String> {
        let _dispatch = self.dispatch_lock.lock().await;
        let streaming = self.is_streaming();
        let compacting = self.is_compacting.load(Ordering::SeqCst);
        if streaming {
            return match mode {
                PromptSendMode::Auto | PromptSendMode::Steer => {
                    self.try_push_steering(prompt).await?;
                    Ok(PromptSendOutcome::Steered)
                }
                PromptSendMode::FollowUp => {
                    self.try_push_follow_up(prompt).await?;
                    Ok(PromptSendOutcome::Queued)
                }
                PromptSendMode::Prompt => Err("already_streaming".into()),
            };
        }
        match mode {
            PromptSendMode::Steer | PromptSendMode::FollowUp => Err("not_streaming".into()),
            PromptSendMode::Prompt | PromptSendMode::Auto => {
                if self
                    .is_streaming
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return Err("already_streaming".into());
                }
                let clone = self.clone();
                tokio::spawn(async move {
                    while clone.is_compacting.load(Ordering::SeqCst) {
                        let notified = clone.idle_notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        if !clone.is_compacting.load(Ordering::SeqCst) {
                            break;
                        }
                        notified.await;
                    }
                    clone.run_loop_with_prompt(Some(prompt)).await;
                });
                Ok(if compacting {
                    PromptSendOutcome::WaitingCompaction
                } else {
                    PromptSendOutcome::Started
                })
            }
        }
    }

    /// Atomically start a prompt only when the target is live and idle.
    /// Used by `session_ask` and durable request dispatch.
    pub async fn try_start_if_idle(self: &Arc<Self>, prompt: QueuedPrompt) -> Result<(), String> {
        let _dispatch = self.dispatch_lock.lock().await;
        if self.is_streaming() {
            return Err("busy_streaming".into());
        }
        if self.is_compacting.load(Ordering::SeqCst) {
            return Err("busy_compacting".into());
        }
        if self
            .is_streaming
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("busy_streaming".into());
        }
        let clone = self.clone();
        tokio::spawn(async move {
            clone.run_loop_with_prompt(Some(prompt)).await;
        });
        Ok(())
    }

    pub fn revision(&self) -> u64 {
        self.event_revision.load(Ordering::SeqCst)
    }

    pub fn error_seq(&self) -> u64 {
        self.error_seq.load(Ordering::SeqCst)
    }

    pub fn abort_seq(&self) -> u64 {
        self.abort_seq.load(Ordering::SeqCst)
    }

    pub fn current_origin(&self) -> Option<PromptOrigin> {
        self.active_origin.lock().ok().and_then(|o| o.clone())
    }

    pub fn last_run_summary(&self) -> LastRunSummary {
        self.last_run.lock().unwrap().clone()
    }

    pub async fn has_inbox_marker(&self, inbox_id: &str) -> bool {
        let marker = format!("[dipi inbox {inbox_id}]");
        let session = self.session.lock().await;
        session
            .build_session_context(None)
            .messages
            .iter()
            .rev()
            .take(200)
            .any(|m| match m {
                AgentMessage::User(u) => u.content.text().contains(&marker),
                _ => false,
            })
    }

    /// Run a prompt to completion and return the generated messages.
    pub async fn prompt(
        self: &Arc<Self>,
        raw_text: String,
        images: Vec<ContentBlock>,
    ) -> PromptRunResult {
        let (text, extra_images) = match self.resolve_input(&raw_text).await {
            Ok(v) => v,
            Err(e) => {
                let model = self.model.read().await.clone();
                return PromptRunResult {
                    messages: Vec::new(),
                    last_assistant: Some(dipi_ai::types::AssistantMessage::error(
                        &model,
                        e.clone(),
                    )),
                    aborted: false,
                    error: Some(e),
                };
            }
        };
        let mut images = images;
        images.extend(extra_images);
        let prompt = QueuedPrompt::new(text, images);
        if self
            .is_streaming
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.push_follow_up(prompt).await;
            self.wait_until_idle().await;
            return PromptRunResult::default();
        }
        self.run_loop_with_prompt(Some(prompt)).await
    }

    /// Signal cancellation to the active run/compaction/bash tool without
    /// waiting for it to settle. Callers that need quiescence await
    /// [`AgentSession::wait_until_idle`] or use [`AgentSession::abort`].
    pub fn signal_abort(&self) {
        if let Some(token) = self.abort_slot.lock().unwrap().clone() {
            token.cancel();
        }
        for token in self.bash_abort_tokens.lock().unwrap().values() {
            token.cancel();
        }
        if let Some(token) = self.abort_retry_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    /// Cancel only the active turn (including its tools/retry); no-op when
    /// no turn is running. Unlike compaction scope this never relies on a
    /// shared all-cancel behavior.
    pub fn signal_turn_abort(&self) {
        if !self.is_streaming() {
            return;
        }
        if let Some(token) = self.abort_slot.lock().unwrap().clone() {
            token.cancel();
        }
        for token in self.bash_abort_tokens.lock().unwrap().values() {
            token.cancel();
        }
        if let Some(token) = self.abort_retry_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    /// Cancel only a running compaction; leaves a normal turn running.
    pub fn signal_compaction_abort(&self) {
        if !self.is_compacting.load(Ordering::SeqCst) {
            return;
        }
        if let Some(token) = self.abort_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    pub async fn abort(&self) {
        self.signal_abort();
        // Wait for the active run (or compaction) to settle.
        while self.is_streaming() || self.is_compacting.load(Ordering::SeqCst) {
            self.idle_notify.notified().await;
        }
    }

    /// Wait for an active streaming run to finish without waiting for a
    /// concurrent compaction flag (used while compaction itself is starting).
    async fn wait_for_streaming_stop(&self) {
        while self.is_streaming() {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_streaming() {
                break;
            }
            notified.await;
        }
    }

    pub fn abort_retry(&self) {
        if let Some(token) = self.abort_retry_slot.lock().unwrap().clone() {
            token.cancel();
        }
    }

    /// Discard queued prompts before stopping the active turn so session
    /// replacement does not first drain and execute queued continuations.
    async fn discard_queue_and_abort(&self) {
        let _ = self.clear_queue().await;
        self.abort().await;
        let _ = self.clear_queue().await;
    }

    async fn build_current_system_message(&self) -> Result<SystemMessage, String> {
        let resources = self.resources.lock().await;
        let model = self.model.read().await.clone();
        let selection = self.selection.read().await.clone();
        let mcp = self.mcp_handle();
        let mcp_descriptions: BTreeMap<String, String> = mcp
            .tools
            .iter()
            .map(|t| (t.exposed_name.clone(), t.description.clone()))
            .collect();
        let snippets = self
            .tool_registry
            .tool_snippets(&selection.all_declared, &mcp_descriptions);
        let guidelines = self.tool_registry.tool_guidelines(&selection.all_declared);
        let cwd = self.cwd.read().await.clone();
        let mcp_section = self.mcp_section();
        let input = SystemPromptInput {
            cwd: &cwd,
            selected_tools: &selection.all_declared,
            tool_snippets: &snippets,
            tool_guidelines: &guidelines,
            resources: &resources.resources,
            model: Some(&model),
            mcp_section,
        };
        Ok(build_system_prompt(&input))
    }

    async fn ensure_system_message(&self) -> Result<(), String> {
        let session = self.session.lock().await;
        let context = session.build_session_context(None);
        if context
            .messages
            .iter()
            .any(|m| matches!(m, AgentMessage::System(_)))
        {
            self.system_message_written.store(true, Ordering::SeqCst);
            return Ok(());
        }
        drop(session);
        let system = self.build_current_system_message().await?;
        let mut session = self.session.lock().await;
        session.append_message(&AgentMessage::System(system))?;
        self.system_message_written.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub async fn set_cwd(&self, path: &std::path::Path) -> Result<PathBuf, String> {
        let current = self.cwd.read().await.clone();
        let expanded = crate::config::expand_tilde(path);
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            current.join(expanded)
        };
        let normalized = crate::config::normalize_path(&candidate, &current);
        if !normalized.is_dir() {
            return Err(format!(
                "Working directory does not exist: {}",
                normalized.display()
            ));
        }
        *self.cwd.write().await = normalized.clone();
        {
            let mut session = self.session.lock().await;
            session.set_cwd(&normalized)?;
        }
        {
            let mut resources = self.resources.lock().await;
            resources.options.cwd = normalized.clone();
            resources.reload();
        }
        let has_system = {
            let session = self.session.lock().await;
            session.entries.iter().any(|entry| {
                entry.kind == "message" && matches!(entry.message(), Some(AgentMessage::System(_)))
            })
        };
        if has_system {
            let system = self.build_current_system_message().await?;
            let value = serde_json::to_value(AgentMessage::System(system))
                .map_err(|e| format!("serialize system prompt: {e}"))?;
            let mut session = self.session.lock().await;
            for entry in &mut session.entries {
                if entry.kind == "message"
                    && matches!(entry.message(), Some(AgentMessage::System(_)))
                {
                    entry.fields.insert("message".into(), value.clone());
                }
            }
            session.persist_snapshot()?;
            self.system_message_written.store(true, Ordering::SeqCst);
        } else {
            self.session.lock().await.persist_snapshot()?;
            self.system_message_written.store(false, Ordering::SeqCst);
        }
        self.emit(SessionEvent::CwdChanged {
            cwd: normalized.to_string_lossy().to_string(),
        });
        Ok(normalized)
    }

    async fn execute_ask_user_tool(
        &self,
        tool_call_id: &str,
        args: Value,
        cancel: dipi_ai::CancelToken,
    ) -> ToolResult {
        let Some(question) = args
            .get("question")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|q| !q.is_empty())
        else {
            return ToolResult::error("Validation failed: question is required");
        };
        let mut options = Vec::new();
        if let Some(arr) = args.get("options").and_then(|v| v.as_array()) {
            for item in arr.iter().take(8) {
                let label = item
                    .as_str()
                    .or_else(|| item.get("label").and_then(|v| v.as_str()))
                    .or_else(|| item.get("text").and_then(|v| v.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(label) = label {
                    options.push(label.to_string());
                }
            }
        }
        let question = question.to_string();
        let question_id = tool_call_id.to_string();
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut pending = self.pending_question.lock().unwrap();
            if pending.is_some() {
                return ToolResult::error(
                    "Another question is already waiting for the user; wait for its answer or abort first",
                );
            }
            *pending = Some(PendingQuestion {
                question_id: question_id.clone(),
                sender: tx,
            });
        }
        self.emit(SessionEvent::QuestionAsked {
            question_id: question_id.clone(),
            question: question.clone(),
            options: options.clone(),
        });
        let answer_fut = std::pin::pin!(rx);
        let cancel_fut = std::pin::pin!(cancel.cancelled());
        let reply = match futures_util::future::select(answer_fut, cancel_fut).await {
            futures_util::future::Either::Left((reply, _)) => match reply {
                Ok(reply) => reply,
                Err(_) => QuestionReply::Cancelled,
            },
            futures_util::future::Either::Right(_) => QuestionReply::Cancelled,
        };
        {
            let mut pending = self.pending_question.lock().unwrap();
            if pending
                .as_ref()
                .is_some_and(|p| p.question_id == question_id)
            {
                *pending = None;
            }
        }
        match reply {
            QuestionReply::Answer(answer) => {
                self.emit(SessionEvent::QuestionAnswered {
                    question_id,
                    answer: Some(answer.clone()),
                    cancelled: false,
                });
                ToolResult::text(format!("User answered: {answer}"))
            }
            QuestionReply::Cancelled => {
                self.emit(SessionEvent::QuestionAnswered {
                    question_id,
                    answer: None,
                    cancelled: true,
                });
                ToolResult::error("Question cancelled by user")
            }
        }
    }

    pub async fn answer_question(
        &self,
        question_id: Option<&str>,
        answer: Option<&str>,
        cancelled: bool,
    ) -> Result<(), String> {
        let trimmed = answer.map(str::trim).filter(|s| !s.is_empty());
        if !cancelled && trimmed.is_none() {
            return Err("answer_question requires a non-empty answer or cancelled=true".into());
        }
        let reply = if cancelled {
            QuestionReply::Cancelled
        } else {
            QuestionReply::Answer(trimmed.unwrap().to_string())
        };
        let mut pending = self.pending_question.lock().unwrap();
        let Some(current) = pending.as_ref() else {
            return Err("No question is currently waiting for an answer".into());
        };
        if let Some(id) = question_id.filter(|id| !id.trim().is_empty())
            && current.question_id != id
        {
            return Err(format!("Question id mismatch: {id}"));
        }
        let pending = pending.take().expect("checked above");
        pending
            .sender
            .send(reply)
            .map_err(|_| "Question is no longer active".to_string())
    }

    async fn execute_cd_tool(&self, args: Value) -> ToolResult {
        let Some(path) = args
            .get("path")
            .or_else(|| args.get("cwd"))
            .and_then(|v| v.as_str())
        else {
            return ToolResult::error("Validation failed: path is required");
        };
        if path.trim().is_empty() {
            return ToolResult::error("Validation failed: path is required");
        }
        match self.set_cwd(std::path::Path::new(path)).await {
            Ok(cwd) => ToolResult::text(format!("Working directory changed to {}", cwd.display())),
            Err(e) => ToolResult::error(e),
        }
    }

    async fn execute_mcp_get_prompt_tool(
        &self,
        args: Value,
        cancel: dipi_ai::CancelToken,
    ) -> ToolResult {
        let server = args
            .get("server")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(server) = server else {
            return ToolResult::error("Validation failed: server is required");
        };
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(name) = name else {
            return ToolResult::error("Validation failed: name is required");
        };
        let args_text = match args.get("arguments") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(Value::Object(map)) => match serde_json::to_string(map) {
                Ok(s) => s,
                Err(e) => return ToolResult::error(format!("Invalid arguments: {e}")),
            },
            Some(_) => {
                return ToolResult::error(
                    "Validation failed: arguments must be a string or object",
                );
            }
        };
        match self
            .fetch_mcp_prompt(server, name, &args_text, Some(&cancel))
            .await
        {
            Ok(result) => {
                let (content, _path) = prompt_result_to_content(&result);
                ToolResult {
                    content,
                    details: Some(json!({})),
                    structured_content: None,
                    is_error: false,
                }
            }
            Err(e) => ToolResult::error(e),
        }
    }

    fn mcp_section(&self) -> Option<String> {
        let mcp = self.mcp_handle();
        if mcp.statuses.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        for status in mcp.statuses.values() {
            lines.extend(status.prompt_lines());
        }
        let prompt_lines = mcp.prompt_catalog_lines();
        if !prompt_lines.is_empty() {
            lines.push("Available MCP prompts (call mcp_get_prompt with server and name):".into());
            lines.extend(prompt_lines.into_iter().map(|line| format!("  {line}")));
        }
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\n"))
        }
    }

    async fn build_tool_definitions(&self) -> Vec<ToolDefinition> {
        let selection = self.selection.read().await.clone();
        let mcp = self.mcp_handle();
        let mut tools = Vec::new();
        for name in &selection.builtin_active {
            if let Some(def) = self.tool_registry.tool_definition(name) {
                tools.push(def);
            }
        }
        for name in &selection.mcp_active {
            if let Some(def) = mcp.tool_definitions().into_iter().find(|d| &d.name == name) {
                tools.push(def);
            }
        }
        tools
    }

    async fn drain_continuation_queue(&self) -> Vec<QueuedPrompt> {
        let steering = self.drain_queue(true).await;
        if !steering.is_empty() {
            return steering;
        }
        self.drain_queue(false).await
    }

    async fn drain_queue(&self, steering: bool) -> Vec<QueuedPrompt> {
        let mode = if steering {
            self.steering_mode.lock().unwrap().clone()
        } else {
            self.follow_up_mode.lock().unwrap().clone()
        };
        let queue = if steering {
            &self.steering
        } else {
            &self.follow_up
        };
        let mut lock = queue.lock().await;
        let mut out = Vec::new();
        if mode == "all" {
            while let Some(p) = lock.pop_front() {
                out.push(p);
            }
        } else if let Some(p) = lock.pop_front() {
            out.push(p);
        }
        drop(lock);
        if !out.is_empty() {
            self.emit_queue_update().await;
        }
        out
    }

    async fn run_loop_with_prompt(&self, initial_prompt: Option<QueuedPrompt>) -> PromptRunResult {
        let mut cancel = dipi_ai::CancelToken::new();
        *self.abort_slot.lock().unwrap() = Some(cancel.clone());
        let mut result = PromptRunResult::default();
        let mut new_messages: Vec<AgentMessage> = Vec::new();
        if let Ok(mut last) = self.last_run.lock() {
            *last = LastRunSummary::default();
        }
        let run_aborted = Arc::new(AtomicBool::new(false));
        let mut any_aborted = false;
        self.emit(SessionEvent::AgentStart);
        self.emit(SessionEvent::TurnStart);

        if let Err(err) = self.ensure_system_message().await {
            return self.settle_startup_failure(result, new_messages, err).await;
        }

        if let Some(prompt) = initial_prompt
            && let Err(err) = self.append_and_emit_user(&prompt, &mut new_messages).await
        {
            return self.settle_startup_failure(result, new_messages, err).await;
        }

        let mut turn_count: u32 = 0;
        let max_turns = self.settings.max_turns();
        let mut keep_running = true;
        'run: loop {
            while keep_running {
                if cancel.is_cancelled() {
                    any_aborted = true;
                    run_aborted.store(true, Ordering::SeqCst);
                    let continuation = self.drain_continuation_queue().await;
                    if continuation.is_empty() {
                        break;
                    }
                    cancel = dipi_ai::CancelToken::new();
                    *self.abort_slot.lock().unwrap() = Some(cancel.clone());
                    run_aborted.store(false, Ordering::SeqCst);
                    result.error = None;
                    self.emit(SessionEvent::TurnStart);
                    if !self
                        .append_queued_prompts(continuation, &mut new_messages, &mut result)
                        .await
                    {
                        break;
                    }
                    continue;
                }
                turn_count = turn_count.saturating_add(1);
                if let Some(max_turns) = max_turns
                    && turn_count > max_turns
                {
                    let model = self.model.read().await.clone();
                    let assistant = AssistantMessage::error(
                        &model,
                        format!("Maximum turns ({max_turns}) reached"),
                    );
                    let max_error = format!("Maximum turns ({max_turns}) reached");
                    let persist_error = self
                        .persist_and_emit_assistant_final(&assistant, false, &mut new_messages)
                        .await
                        .err();
                    result.last_assistant = Some(assistant.clone());
                    if let Some(err) = persist_error {
                        result.error = Some(err.clone());
                        self.emit_persistence_error(&err).await;
                    } else {
                        result.error = Some(max_error);
                    }
                    self.emit(SessionEvent::TurnEnd {
                        message: AgentMessage::Assistant(assistant),
                        tool_results: vec![],
                    });
                    break;
                }

                // Automatic compaction before the next assistant request.
                if self.auto_compaction_enabled.load(Ordering::SeqCst) {
                    let model = self.model.read().await.clone();
                    let reserve = self.settings.compaction_reserve(&model.provider, &model.id);
                    let threshold = self
                        .settings
                        .compaction_threshold_percent(&model.provider, &model.id);
                    let tokens = self.session.lock().await.estimate_context_tokens_fast();
                    if should_auto_compact(tokens, model.context_window, reserve, threshold) {
                        let _ = self.run_compaction_internal("threshold", None, false).await;
                    }
                }

                // If this is not the first iteration, messages queued before the request are delivered here.
                if turn_count > 1 {
                    let steering = self.drain_queue(true).await;
                    if !self
                        .append_queued_prompts(steering, &mut new_messages, &mut result)
                        .await
                    {
                        break;
                    }
                }

                let (assistant_message, attempt_outcome) = self
                    .run_assistant_with_retries(&cancel, &run_aborted, &new_messages)
                    .await;
                let assistant_message = match assistant_message {
                    Some(m) => m,
                    None => break,
                };
                result.last_assistant = Some(assistant_message.clone());
                let persist_error = self
                    .persist_and_emit_assistant_final(
                        &assistant_message,
                        attempt_outcome.started,
                        &mut new_messages,
                    )
                    .await
                    .err();
                if let Some(err) = persist_error {
                    result.error = Some(err.clone());
                    self.emit_persistence_error(&err).await;
                    self.emit(SessionEvent::TurnEnd {
                        message: AgentMessage::Assistant(assistant_message),
                        tool_results: vec![],
                    });
                    break;
                }

                if matches!(
                    assistant_message.stop_reason,
                    StopReason::Error | StopReason::Aborted
                ) {
                    let aborted = assistant_message.stop_reason == StopReason::Aborted
                        || cancel.is_cancelled();
                    if aborted {
                        any_aborted = true;
                        run_aborted.store(true, Ordering::SeqCst);
                    }
                    result.error = assistant_message.error_message.clone();
                    self.emit(SessionEvent::TurnEnd {
                        message: AgentMessage::Assistant(assistant_message),
                        tool_results: vec![],
                    });
                    if let Some(attempt) = attempt_outcome.retried_attempt {
                        self.emit(SessionEvent::AutoRetryEnd {
                            success: false,
                            attempt,
                            final_error: result.error.clone(),
                        });
                    }
                    if aborted {
                        let continuation = self.drain_continuation_queue().await;
                        if !continuation.is_empty() {
                            // Compatibility abort semantics: queued steering/follow-up
                            // prompts continue after aborting the current turn.
                            cancel = dipi_ai::CancelToken::new();
                            *self.abort_slot.lock().unwrap() = Some(cancel.clone());
                            run_aborted.store(false, Ordering::SeqCst);
                            result.error = None;
                            self.emit(SessionEvent::TurnStart);
                            if !self
                                .append_queued_prompts(continuation, &mut new_messages, &mut result)
                                .await
                            {
                                break;
                            }
                            continue;
                        }
                    }
                    break;
                }

                // Process tool calls.
                let tool_calls: Vec<(String, String, Value)> = assistant_message
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => Some((id.clone(), name.clone(), arguments.clone())),
                        _ => None,
                    })
                    .collect();

                let mut tool_result_messages: Vec<AgentMessage> = Vec::new();
                let mut persistence_failed = false;
                if !tool_calls.is_empty() {
                    if assistant_message.stop_reason == StopReason::Length {
                        for (id, name, args) in &tool_calls {
                            self.emit(SessionEvent::ToolExecutionStart {
                                tool_call_id: id.clone(),
                                tool_name: name.clone(),
                                args: args.clone(),
                            });
                            let message = "Tool call \"{name}\" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments.".replace("{name}", name);
                            let tool_result = ToolResult::error(message);
                            self.emit_tool_end(id, name, &tool_result, 0);
                            let tr = AgentMessage::ToolResult(dipi_ai::types::ToolResultMessage {
                                tool_call_id: id.clone(),
                                tool_name: name.clone(),
                                content: tool_result.content.clone(),
                                details: Some(json!({})),
                                usage: None,
                                nested_calls: None,
                                is_error: true,
                                duration_ms: Some(0),
                                timestamp: now_ms(),
                            });
                            if let Err(err) = self.persist_and_emit_tool_result(&tr).await {
                                result.error = Some(err.clone());
                                self.emit_persistence_error(&err).await;
                                persistence_failed = true;
                            }
                            tool_result_messages.push(tr);
                        }
                    } else {
                        let outcomes = self
                            .execute_tool_batch(&tool_calls, &cancel, &mut new_messages)
                            .await;
                        for outcome in outcomes {
                            let message = AgentMessage::ToolResult(outcome);
                            if let Err(err) = self.persist_and_emit_tool_result(&message).await {
                                result.error = Some(err.clone());
                                self.emit_persistence_error(&err).await;
                                persistence_failed = true;
                            }
                            if let AgentMessage::ToolResult(r) = &message
                                && !r.is_error
                                && r.duration_ms.is_none()
                            {
                                // terminate flag is handled by execute_tool_batch
                            }
                            tool_result_messages.push(message);
                        }
                    }
                    new_messages.extend(tool_result_messages.clone());
                }

                self.emit(SessionEvent::TurnEnd {
                    message: AgentMessage::Assistant(assistant_message.clone()),
                    tool_results: tool_result_messages.clone(),
                });

                if persistence_failed {
                    break;
                }

                if !tool_calls.is_empty() {
                    // Continue; steering messages are drained at the top of the next iteration.
                    continue;
                }

                // Check steering first, then follow-up queue.
                let steering_pending = !self.steering.lock().await.is_empty();
                if steering_pending {
                    // Loop top drains steering.
                    continue;
                }
                let follow_up_pending = !self.follow_up.lock().await.is_empty();
                if follow_up_pending {
                    let prompts = self.drain_queue(false).await;
                    if !self
                        .append_queued_prompts(prompts, &mut new_messages, &mut result)
                        .await
                    {
                        break;
                    }
                    // Next loop iteration must not drain steering unnecessarily; continue to LLM.
                    // Mark by ensuring turn_count increment path works.
                    continue;
                }
                keep_running = false;
            }

            // Re-check pending queues while holding the dispatch lock. This closes
            // the window between the loop's queue checks and clearing is_streaming:
            // a concurrent send/steer cannot enqueue into an already-finished run.
            let mut dispatch = Some(self.dispatch_lock.lock().await);
            let has_pending = result.error.is_none()
                && (!self.steering.lock().await.is_empty()
                    || !self.follow_up.lock().await.is_empty());
            if has_pending {
                drop(dispatch.take());
                let mut continuation = self.drain_queue(true).await;
                if continuation.is_empty() {
                    continuation = self.drain_queue(false).await;
                }
                let appended = if continuation.is_empty() {
                    true
                } else {
                    self.emit(SessionEvent::TurnStart);
                    self.append_queued_prompts(continuation, &mut new_messages, &mut result)
                        .await
                };
                if appended {
                    keep_running = true;
                    continue 'run;
                }
            }

            let aborted = any_aborted || run_aborted.load(Ordering::SeqCst);
            self.finish_run_summary(&result, aborted, new_messages.len());
            self.emit(SessionEvent::AgentEnd {
                messages: new_messages.clone(),
                will_retry: false,
            });
            result.messages = new_messages;
            result.aborted = aborted;
            *self.abort_slot.lock().unwrap() = None;
            // Clear streaming state before notifying clients: a client that reacts to
            // `AgentSettled` by immediately sending the next prompt must not observe a
            // stale `is_streaming=true` race ("Agent is streaming").
            self.is_streaming.store(false, Ordering::SeqCst);
            self.emit(SessionEvent::AgentSettled { aborted });
            self.notify_idle();
            drop(dispatch.take());
            return result;
        }
    }

    async fn append_and_emit_user(
        &self,
        prompt: &QueuedPrompt,
        new_messages: &mut Vec<AgentMessage>,
    ) -> Result<(), String> {
        let mut user = user_message_from_prompt(&prompt.text, &prompt.images);
        user.source = prompt
            .origin
            .as_ref()
            .and_then(|origin| serde_json::to_value(origin).ok());
        let message = AgentMessage::User(user);
        if let Ok(mut current) = self.active_origin.lock() {
            *current = prompt.origin.clone();
        }
        {
            let mut session = self.session.lock().await;
            session.append_message(&message)?;
        }
        self.emit(SessionEvent::MessageStart {
            message: message.clone(),
        });
        self.emit(SessionEvent::MessageEnd {
            message: message.clone(),
        });
        new_messages.push(message);
        Ok(())
    }

    async fn settle_startup_failure(
        &self,
        mut result: PromptRunResult,
        new_messages: Vec<AgentMessage>,
        err: String,
    ) -> PromptRunResult {
        let model = self.model.read().await.clone();
        let assistant = AssistantMessage::error(&model, err.clone());
        result.error = Some(err);
        result.last_assistant = Some(assistant.clone());
        self.emit(SessionEvent::MessageStart {
            message: AgentMessage::Assistant(assistant.clone()),
        });
        self.emit(SessionEvent::MessageEnd {
            message: AgentMessage::Assistant(assistant.clone()),
        });
        self.emit(SessionEvent::TurnEnd {
            message: AgentMessage::Assistant(assistant),
            tool_results: vec![],
        });
        self.finish_run_summary(&result, false, new_messages.len());
        self.emit(SessionEvent::AgentEnd {
            messages: new_messages,
            will_retry: false,
        });
        *self.abort_slot.lock().unwrap() = None;
        self.is_streaming.store(false, Ordering::SeqCst);
        self.emit(SessionEvent::AgentSettled { aborted: false });
        self.notify_idle();
        result
    }

    async fn emit_persistence_error(&self, err: &str) {
        let model = self.model.read().await.clone();
        let assistant =
            AssistantMessage::error(&model, format!("Session persistence failed: {err}"));
        self.emit(SessionEvent::MessageStart {
            message: AgentMessage::Assistant(assistant.clone()),
        });
        self.emit(SessionEvent::MessageEnd {
            message: AgentMessage::Assistant(assistant),
        });
    }

    async fn append_queued_prompts(
        &self,
        prompts: Vec<QueuedPrompt>,
        new_messages: &mut Vec<AgentMessage>,
        result: &mut PromptRunResult,
    ) -> bool {
        for prompt in prompts {
            if let Err(err) = self.append_and_emit_user(&prompt, new_messages).await {
                result.error = Some(err.clone());
                self.emit_persistence_error(&err).await;
                return false;
            }
        }
        true
    }

    async fn persist_and_emit_assistant_final(
        &self,
        assistant: &AssistantMessage,
        started: bool,
        new_messages: &mut Vec<AgentMessage>,
    ) -> Result<(), String> {
        let message = AgentMessage::Assistant(assistant.clone());
        let persisted = {
            let mut session = self.session.lock().await;
            session.append_message(&message)
        };
        if !started {
            self.emit(SessionEvent::MessageStart {
                message: message.clone(),
            });
        }
        self.emit(SessionEvent::MessageEnd {
            message: message.clone(),
        });
        new_messages.push(message);
        persisted.map(|_| ())
    }

    async fn persist_and_emit_tool_result(&self, message: &AgentMessage) -> Result<(), String> {
        let persisted = {
            let mut session = self.session.lock().await;
            session.append_message(message)
        };
        self.emit(SessionEvent::MessageStart {
            message: message.clone(),
        });
        self.emit(SessionEvent::MessageEnd {
            message: message.clone(),
        });
        persisted.map(|_| ())
    }

    fn emit_tool_end(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        result: &ToolResult,
        duration_ms: u64,
    ) {
        let result_json = tool_result_to_event_json(
            &result.content,
            &result.details,
            &result.structured_content,
            result.is_error,
        );
        self.emit(SessionEvent::ToolExecutionEnd {
            tool_call_id: tool_call_id.to_string(),
            tool_name: tool_name.to_string(),
            result: result_json,
            is_error: result.is_error,
            duration_ms: Some(duration_ms),
        });
    }

    async fn execute_tool_batch(
        &self,
        tool_calls: &[(String, String, Value)],
        cancel: &dipi_ai::CancelToken,
        _new_messages: &mut Vec<AgentMessage>,
    ) -> Vec<dipi_ai::types::ToolResultMessage> {
        let session = self.session.lock().await;
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let origin = self.current_origin();
        let ctx = ToolContext {
            cwd: session.cwd.clone(),
            session_id: Some(session.session_id.clone()),
            session_file: session.session_file.clone(),
            provider: Some(model.provider.clone()),
            model: Some(model.id.clone()),
            thinking_level: Some(thinking.as_str().to_string()),
            shell_path: self.settings.shell_path.clone(),
            shell_command_prefix: self.settings.shell_command_prefix.clone(),
            model_supports_images: model.supports_images(),
            session_control: self.session_control(),
            origin_chain: origin.as_ref().map(|o| o.chain.clone()).unwrap_or_default(),
            origin_depth: origin.as_ref().map(|o| o.depth).unwrap_or(0),
            callback_hops: origin.as_ref().map(|o| o.callback_hops).unwrap_or(0),
            active_request_id: origin.as_ref().and_then(|o| o.request_id.clone()),
            tool_call_id: None,
        };
        drop(session);
        let event_bus = self.events.lock().unwrap().clone();
        for (id, name, args) in tool_calls {
            self.emit(SessionEvent::ToolExecutionStart {
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                args: args.clone(),
            });
        }
        let futures = tool_calls
            .iter()
            .enumerate()
            .map(|(index, (id, name, args))| {
                let id = id.clone();
                let name = name.clone();
                let args = args.clone();
                let tool_registry = &self.tool_registry;
                let mcp = self.mcp_handle();
                let cancel = cancel.clone();
                let mut ctx = ctx.clone();
                ctx.tool_call_id = Some(id.clone());
                let event_bus = event_bus.clone();
                let this = self;
                let started = std::time::Instant::now();
                async move {
                    let update_bus = event_bus.clone();
                    let update_id = id.clone();
                    let update_name = name.clone();
                    let update_args = args.clone();
                    let update: UpdateCallback = Arc::new(move |partial: ToolResult| {
                        let partial_json = tool_result_to_event_json(
                            &partial.content,
                            &partial.details,
                            &partial.structured_content,
                            partial.is_error,
                        );
                        update_bus.emit(SessionEvent::ToolExecutionUpdate {
                            tool_call_id: update_id.clone(),
                            tool_name: update_name.clone(),
                            args: update_args.clone(),
                            partial_result: partial_json,
                        });
                    });
                    let outcome = if name == "ask_user" {
                        if cancel.is_cancelled() {
                            ToolResult::error("Operation aborted")
                        } else {
                            let call_id = id.clone();
                            this.execute_ask_user_tool(&call_id, args, cancel.clone())
                                .await
                        }
                    } else if name == "cd" {
                        if cancel.is_cancelled() {
                            ToolResult::error("Operation aborted")
                        } else {
                            this.execute_cd_tool(args).await
                        }
                    } else if name == "mcp_get_prompt" {
                        if cancel.is_cancelled() {
                            ToolResult::error("Operation aborted")
                        } else {
                            this.execute_mcp_get_prompt_tool(args, cancel.clone()).await
                        }
                    } else if mcp.tool(&name).is_some() {
                        if cancel.is_cancelled() {
                            ToolResult::error("Operation aborted")
                        } else {
                            let (content, is_error) = mcp
                                .call_tool_as_result_with_cancel(&name, args, Some(&cancel))
                                .await;
                            ToolResult {
                                content,
                                details: Some(json!({})),
                                structured_content: None,
                                is_error,
                            }
                        }
                    } else if cancel.is_cancelled() {
                        ToolResult::error("Operation aborted")
                    } else {
                        tool_registry
                            .execute(&name, args, &ctx, cancel.clone(), Some(update))
                            .await
                    };
                    // Millisecond truncation: genuinely sub-millisecond calls
                    // record 0ms (the TUI renders 0 as `<1ms`).
                    let duration = started.elapsed().as_millis() as u64;
                    (index, id, name, outcome, duration)
                }
            });
        let results = join_all(futures).await;
        let mut messages = Vec::new();
        for (index, id, name, result, duration) in results {
            if tool_calls.get(index).is_none() {
                continue;
            }
            let mut r = result.clone();
            if r.details.is_none() && r.is_error {
                r.details = Some(json!({}));
            }
            self.emit_tool_end(&id, &name, &r, duration);
            messages.push(dipi_ai::types::ToolResultMessage {
                tool_call_id: id,
                tool_name: name,
                content: r.content,
                details: r.details.or(Some(json!({}))),
                usage: None,
                nested_calls: None,
                is_error: r.is_error,
                duration_ms: Some(duration),
                timestamp: now_ms(),
            });
        }
        messages
    }

    async fn run_assistant_with_retries(
        &self,
        cancel: &dipi_ai::CancelToken,
        run_aborted: &Arc<AtomicBool>,
        new_messages: &[AgentMessage],
    ) -> (Option<AssistantMessage>, AttemptOutcome) {
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let max_retries = self.settings.retry_max_retries();
        let base_delay = self.settings.retry_base_delay_ms();
        let max_delay = self.settings.retry_max_agent_delay_ms();
        let mut attempt: u32 = 0;
        let mut overflow_attempted = false;
        let mut retried_attempt: Option<u32> = None;
        loop {
            if cancel.is_cancelled() {
                return (
                    None,
                    AttemptOutcome {
                        retried_attempt,
                        started: false,
                    },
                );
            }
            let messages = {
                let mut session = self.session.lock().await;
                let _ = &mut session;
                session.build_session_context(None).messages
            };
            let llm_messages = convert_to_llm(&messages);
            let tools = self.build_tool_definitions().await;
            let resolved = match self.registry.resolve_for_stream(&model) {
                Ok(r) => r,
                Err(e) => {
                    let assistant = AssistantMessage::error(&model, e.message);
                    return (
                        Some(assistant),
                        AttemptOutcome {
                            retried_attempt,
                            started: false,
                        },
                    );
                }
            };
            let request = StreamRequest {
                model: model.clone(),
                messages: llm_messages,
                tools,
                thinking_level: thinking,
                thinking_budgets: self.settings.thinking_budgets(),
                api_key: resolved.api_key,
                headers: resolved.headers,
                timeout_ms: self.settings.provider_timeout_ms(),
                max_tokens: None,
                sampling_params: None,
                session_id: Some(self.session_id().await),
                signal: cancel.clone(),
            };
            let (assistant, started) = self.stream_attempt(request, cancel).await;
            // Overflow recovery
            if assistant.stop_reason == StopReason::Error
                && !overflow_attempted
                && self.auto_compaction_enabled.load(Ordering::SeqCst)
                && is_context_overflow(assistant.error_message.as_deref().unwrap_or(""))
            {
                overflow_attempted = true;
                if !started {
                    self.emit(SessionEvent::MessageStart {
                        message: AgentMessage::Assistant(assistant.clone()),
                    });
                }
                self.emit(SessionEvent::MessageEnd {
                    message: AgentMessage::Assistant(assistant.clone()),
                });
                let compaction = self.run_compaction_internal("overflow", None, false).await;
                if compaction.is_ok() {
                    continue;
                }
            }
            if assistant.stop_reason == StopReason::Error {
                let message = assistant.error_message.clone().unwrap_or_default();
                let lower = message.to_lowercase();
                let retryable = assistant.retryable
                    || dipi_ai::errors::looks_retryable(&message)
                    || lower.contains("overloaded")
                    || lower.contains("timeout")
                    || (!lower.contains("aborted") && lower.contains("stream"));
                if self.auto_retry_enabled.load(Ordering::SeqCst)
                    && retryable
                    && !cancel.is_cancelled()
                    && attempt < max_retries
                {
                    attempt += 1;
                    retried_attempt = Some(attempt);
                    let backoff = base_delay
                        .saturating_mul(1u64 << (attempt - 1).min(10))
                        .min(max_delay.max(base_delay));
                    let delay = backoff.max(
                        assistant
                            .retry_after_ms
                            .unwrap_or(0)
                            .min(max_delay.max(base_delay)),
                    );
                    // End the failed message event before retrying.
                    if !started {
                        self.emit(SessionEvent::MessageStart {
                            message: AgentMessage::Assistant(assistant.clone()),
                        });
                    }
                    self.emit(SessionEvent::MessageEnd {
                        message: AgentMessage::Assistant(assistant.clone()),
                    });
                    self.emit(SessionEvent::AgentEnd {
                        messages: new_messages.to_vec(),
                        will_retry: true,
                    });
                    self.emit(SessionEvent::AutoRetryStart {
                        attempt,
                        max_attempts: max_retries,
                        delay_ms: delay,
                        error_message: message.clone(),
                    });
                    let retry_cancel = dipi_ai::CancelToken::new();
                    *self.abort_retry_slot.lock().unwrap() = Some(retry_cancel.clone());
                    let sleep = tokio::time::sleep(std::time::Duration::from_millis(delay));
                    futures_util::pin_mut!(sleep);
                    let cancel_wait = cancel.cancelled();
                    let retry_wait = retry_cancel.cancelled();
                    futures_util::pin_mut!(cancel_wait);
                    futures_util::pin_mut!(retry_wait);
                    let combined = async {
                        futures_util::future::select(cancel_wait, retry_wait).await;
                    };
                    futures_util::pin_mut!(combined);
                    futures_util::future::select(sleep, combined).await;
                    if cancel.is_cancelled() || retry_cancel.is_cancelled() {
                        self.emit(SessionEvent::AutoRetryEnd {
                            success: false,
                            attempt,
                            final_error: Some(if cancel.is_cancelled() {
                                "Request was aborted".into()
                            } else {
                                "Retry aborted".into()
                            }),
                        });
                        *self.abort_retry_slot.lock().unwrap() = None;
                        if cancel.is_cancelled() {
                            run_aborted.store(true, Ordering::SeqCst);
                            let aborted = AssistantMessage::aborted(&model);
                            return (
                                Some(aborted),
                                AttemptOutcome {
                                    retried_attempt,
                                    started: false,
                                },
                            );
                        }
                        // abort retry: return the error
                        return (
                            Some(assistant),
                            AttemptOutcome {
                                retried_attempt,
                                started,
                            },
                        );
                    }
                    self.emit(SessionEvent::AgentStart);
                    self.emit(SessionEvent::TurnStart);
                    continue;
                } else if retried_attempt.is_some() {
                    self.emit(SessionEvent::AutoRetryEnd {
                        success: false,
                        attempt,
                        final_error: Some(message.clone()),
                    });
                }
            } else if retried_attempt.is_some() {
                self.emit(SessionEvent::AutoRetryEnd {
                    success: true,
                    attempt,
                    final_error: None,
                });
            }
            return (
                Some(assistant),
                AttemptOutcome {
                    retried_attempt,
                    started,
                },
            );
        }
    }

    async fn stream_attempt(
        &self,
        request: StreamRequest,
        _cancel: &dipi_ai::CancelToken,
    ) -> (AssistantMessage, bool) {
        let (tx, mut rx) = mpsc::unbounded_channel::<AssistantStreamEvent>();
        let sink = EventSink::new(Some(tx));
        let handle = tokio::spawn(async move { stream_model(request, sink).await });
        let mut started = false;
        while let Some(event) = rx.recv().await {
            match &event {
                AssistantStreamEvent::Start { partial } => {
                    started = true;
                    self.emit(SessionEvent::MessageStart {
                        message: AgentMessage::Assistant(partial.clone()),
                    });
                }
                AssistantStreamEvent::Done { .. } | AssistantStreamEvent::Error { .. } => {}
                _ => {
                    if let Some(partial) = event.partial() {
                        self.emit(SessionEvent::MessageUpdate {
                            message: partial.clone(),
                            event: event.clone(),
                        });
                    }
                }
            }
        }
        match handle.await {
            Ok(message) => (message, started),
            Err(e) => {
                let model = self.model.read().await.clone();
                let mut message =
                    AssistantMessage::error(&model, format!("Provider task failed: {e}"));
                message.retryable = true;
                (message, started)
            }
        }
    }

    /// Start a background compaction without waiting for the summarization
    /// request. Returns immediately with an error only when compaction is
    /// already running; progress/completion flow through events and `LiveState`.
    pub fn start_compaction(
        self: &Arc<Self>,
        custom_instructions: Option<String>,
        force_if_empty: bool,
    ) -> Result<(), String> {
        if self.is_compacting.swap(true, Ordering::SeqCst) {
            return Err("Compaction already in progress".into());
        }
        let this = self.clone();
        tokio::spawn(async move {
            if this.is_streaming() {
                this.signal_abort();
                this.wait_for_streaming_stop().await;
            }
            let _ = this
                .run_compaction_internal_marked(
                    "manual",
                    custom_instructions.as_deref(),
                    force_if_empty,
                )
                .await;
        });
        Ok(())
    }

    pub async fn run_compaction_internal(
        &self,
        reason: &str,
        custom_instructions: Option<&str>,
        force_if_empty: bool,
    ) -> Result<CompactionResult, String> {
        if self.is_compacting.swap(true, Ordering::SeqCst) {
            return Err("Compaction already in progress".into());
        }
        self.run_compaction_internal_marked(reason, custom_instructions, force_if_empty)
            .await
    }

    async fn run_compaction_internal_marked(
        &self,
        reason: &str,
        custom_instructions: Option<&str>,
        force_if_empty: bool,
    ) -> Result<CompactionResult, String> {
        self.emit(SessionEvent::CompactionStart {
            reason: reason.to_string(),
        });
        let compaction_session_id = self.session_id().await;
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let resolved = match self.registry.resolve_for_stream(&model) {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("Compaction failed: {}", e.message);
                self.emit(SessionEvent::CompactionEnd {
                    reason: reason.to_string(),
                    result: None,
                    aborted: false,
                    will_retry: false,
                    error_message: Some(msg.clone()),
                });
                self.persist_latest_compaction_status(&compaction_session_id)
                    .await;
                self.is_compacting.store(false, Ordering::SeqCst);
                self.notify_idle();
                return Err(msg);
            }
        };
        let preparation = {
            let session = self.session.lock().await;
            prepare_compaction(&session, &self.settings, &model, force_if_empty)
        };
        let result = match preparation {
            None => Err("Compaction failed: Nothing to compact (session too small)".to_string()),
            Some(prep) => {
                let cancel = dipi_ai::CancelToken::new();
                let previous_abort = self.abort_slot.lock().unwrap().clone();
                *self.abort_slot.lock().unwrap() = Some(cancel.clone());
                // Run the summarization HTTP request without holding the session
                // mutex, so stats/state/messages RPCs stay responsive and the TUI
                // keeps rendering while compaction is in progress. Transient provider
                // failures are retried with the same backoff settings as the main loop.
                let max_retries = self.settings.retry_max_retries();
                let base_delay = self.settings.retry_base_delay_ms();
                let max_delay = self.settings.retry_max_agent_delay_ms();
                let mut retry_attempt = 0u32;
                let outcome = loop {
                    let attempt_outcome = generate_summary(
                        &prep,
                        &model,
                        &resolved,
                        thinking,
                        custom_instructions,
                        cancel.clone(),
                        Some(&compaction_session_id),
                    )
                    .await;
                    let retryable_error = match &attempt_outcome {
                        Err(err) => Some(err.clone()),
                        Ok(_) => None,
                    };
                    if let Some(err) = retryable_error
                        && !cancel.is_cancelled()
                        && retry_attempt < max_retries
                        && dipi_ai::errors::looks_retryable(&err)
                    {
                        retry_attempt += 1;
                        let delay = base_delay
                            .saturating_mul(1u64 << (retry_attempt - 1).min(10))
                            .min(max_delay.max(base_delay));
                        self.emit(SessionEvent::SummarizationRetryScheduled {
                            attempt: retry_attempt,
                            max_attempts: max_retries,
                            delay_ms: delay,
                            error_message: err.clone(),
                        });
                        let sleep = tokio::time::sleep(std::time::Duration::from_millis(delay));
                        let cancel_wait = cancel.cancelled();
                        futures_util::pin_mut!(sleep);
                        futures_util::pin_mut!(cancel_wait);
                        if matches!(
                            futures_util::future::select(sleep, cancel_wait).await,
                            futures_util::future::Either::Right((_, _))
                        ) {
                            break Err("Compaction cancelled".into());
                        }
                        self.emit(SessionEvent::SummarizationRetryAttemptStart {
                            source: "compaction".into(),
                            reason: Some(err),
                        });
                        continue;
                    }
                    break attempt_outcome;
                };
                if retry_attempt > 0 {
                    self.emit(SessionEvent::SummarizationRetryFinished);
                }
                *self.abort_slot.lock().unwrap() = previous_abort;
                match outcome {
                    Ok(outcome) => {
                        let mut session = self.session.lock().await;
                        if session.session_id != compaction_session_id {
                            Err(
                                "Compaction failed: active session changed during compaction"
                                    .into(),
                            )
                        } else {
                            finalize_compaction(&mut session, &prep, outcome)
                        }
                    }
                    Err(e) => Err(e),
                }
            }
        };
        match &result {
            Ok(res) => self.emit(SessionEvent::CompactionEnd {
                reason: reason.to_string(),
                result: Some(res.clone()),
                aborted: false,
                will_retry: false,
                error_message: None,
            }),
            Err(err) => self.emit(SessionEvent::CompactionEnd {
                reason: reason.to_string(),
                result: None,
                aborted: err.contains("cancelled"),
                will_retry: false,
                error_message: Some(err.clone()),
            }),
        }
        match &result {
            Ok(_) => {}
            Err(err) if err.contains("cancelled") => {
                self.abort_seq.fetch_add(1, Ordering::SeqCst);
            }
            Err(_) => {
                self.error_seq.fetch_add(1, Ordering::SeqCst);
            }
        }
        self.persist_latest_compaction_status(&compaction_session_id)
            .await;
        self.is_compacting.store(false, Ordering::SeqCst);
        self.notify_idle();
        result
    }

    async fn persist_latest_compaction_status(&self, session_id: &str) {
        let status = self
            .live
            .lock()
            .ok()
            .and_then(|live| live.compaction.clone());
        let Some(status) = status else {
            return;
        };
        let Ok(value) = serde_json::to_value(&status) else {
            return;
        };
        let mut session = self.session.lock().await;
        if session.session_id != session_id {
            return;
        }
        let mut fields = serde_json::Map::new();
        fields.insert("compaction".into(), value);
        let _ = session.append_raw("compaction_result", fields);
    }

    pub async fn compact(
        &self,
        custom_instructions: Option<&str>,
    ) -> Result<CompactionResult, String> {
        if self.is_streaming() {
            self.abort().await;
        }
        self.run_compaction_internal("manual", custom_instructions, true)
            .await
    }

    // ========================================================================
    // Model / thinking / state commands
    // ========================================================================

    pub fn available_models(&self) -> Vec<Model> {
        let available = self.registry.available_models();
        if available.is_empty() {
            self.registry.all_models()
        } else {
            available
        }
    }

    pub async fn set_model(&self, provider: &str, model_id: &str) -> Result<Model, String> {
        let Some(model) = self.registry.find(provider, model_id) else {
            return Err(format!("Model not found: {provider}/{model_id}"));
        };
        let clamped = model.clamp_thinking(*self.thinking_level.read().await);
        *self.model.write().await = model.clone();
        *self.thinking_level.write().await = clamped;
        {
            let mut session = self.session.lock().await;
            let _ = session.append_model_change(provider, model_id);
        }
        Ok(model)
    }

    pub async fn cycle_model(&self) -> Option<Value> {
        let models = self.available_models();
        if models.len() <= 1 {
            return None;
        }
        let current = self.model.read().await.clone();
        let idx = models
            .iter()
            .position(|m| m.provider == current.provider && m.id == current.id)
            .unwrap_or(0);
        let next = models[(idx + 1) % models.len()].clone();
        let thinking = next.clamp_thinking(*self.thinking_level.read().await);
        *self.model.write().await = next.clone();
        *self.thinking_level.write().await = thinking;
        {
            let mut session = self.session.lock().await;
            let _ = session.append_model_change(&next.provider, &next.id);
        }
        Some(json!({
            "model": serde_json::to_value(&next).unwrap_or(Value::Null),
            "thinkingLevel": thinking.as_str(),
            "isScoped": false
        }))
    }

    pub fn available_thinking_levels(&self, model: &Model) -> Vec<ThinkingLevel> {
        ThinkingLevel::supported_for(model.reasoning, model.thinking_level_map.as_ref())
    }

    pub async fn set_thinking_level(&self, level: ThinkingLevel) -> ThinkingLevel {
        let model = self.model.read().await.clone();
        let clamped = model.clamp_thinking(level);
        *self.thinking_level.write().await = clamped;
        {
            let mut session = self.session.lock().await;
            let _ = session.append_thinking_level_change(clamped.as_str());
        }
        self.emit(SessionEvent::ThinkingLevelChanged {
            level: clamped.as_str().to_string(),
        });
        clamped
    }

    pub async fn cycle_thinking_level(&self) -> Option<ThinkingLevel> {
        let model = self.model.read().await.clone();
        let levels = self.available_thinking_levels(&model);
        if levels.len() <= 1 {
            return None;
        }
        let current = *self.thinking_level.read().await;
        let idx = levels.iter().position(|l| *l == current).unwrap_or(0);
        let next = levels[(idx + 1) % levels.len()];
        Some(self.set_thinking_level(next).await)
    }

    pub fn set_steering_mode(&self, mode: &str) -> Result<(), String> {
        if mode != "all" && mode != "one-at-a-time" {
            return Err("mode must be \"all\" or \"one-at-a-time\"".into());
        }
        *self.steering_mode.lock().unwrap() = mode.to_string();
        Ok(())
    }

    pub fn set_follow_up_mode(&self, mode: &str) -> Result<(), String> {
        if mode != "all" && mode != "one-at-a-time" {
            return Err("mode must be \"all\" or \"one-at-a-time\"".into());
        }
        *self.follow_up_mode.lock().unwrap() = mode.to_string();
        Ok(())
    }

    pub async fn get_state(&self) -> Value {
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let cwd = self.cwd.read().await.clone();
        let session = self.session.lock().await;
        let mut map = serde_json::Map::new();
        map.insert(
            "model".into(),
            serde_json::to_value(&model).unwrap_or(Value::Null),
        );
        map.insert("cwd".into(), json!(cwd.to_string_lossy()));
        map.insert("thinkingLevel".into(), json!(thinking.as_str()));
        map.insert("isStreaming".into(), json!(self.is_streaming()));
        map.insert(
            "isCompacting".into(),
            json!(self.is_compacting.load(Ordering::SeqCst)),
        );
        map.insert(
            "steeringMode".into(),
            json!(self.steering_mode.lock().unwrap().clone()),
        );
        map.insert(
            "followUpMode".into(),
            json!(self.follow_up_mode.lock().unwrap().clone()),
        );
        if let Some(file) = &session.session_file {
            map.insert("sessionFile".into(), json!(file.to_string_lossy()));
        }
        map.insert("sessionId".into(), json!(session.session_id));
        map.insert("sessionCreated".into(), json!(session.header.timestamp));
        if let Some(name) = session.get_session_name() {
            map.insert("sessionName".into(), json!(name));
        }
        map.insert("workspaceName".into(), json!(session.get_workspace_name()));
        map.insert(
            "autoCompactionEnabled".into(),
            json!(self.auto_compaction_enabled.load(Ordering::SeqCst)),
        );
        map.insert("messageCount".into(), json!(session.message_count()));
        drop(session);
        // Capabilities actually injected into this session's system prompt /
        // tool list (not the full enabled config): skills appear in the prompt
        // only when model invocation is enabled and a file-reading tool is
        // selected; MCP servers appear when they are connected and have active
        // tools in the current selection.
        let selection = self.selection.read().await.clone();
        let skills_injected = selection
            .all_declared
            .iter()
            .any(|name| name == "read" || name == "bash");
        let active_skills: Vec<Value> = if skills_injected {
            let resources = self.resources.lock().await;
            resources
                .resources
                .skills
                .iter()
                .filter(|skill| !skill.disable_model_invocation)
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "description": skill.description,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let mcp = self.mcp_handle();
        let mut mcp_counts: BTreeMap<String, usize> = BTreeMap::new();
        for tool in &mcp.tools {
            if selection.mcp_active.contains(&tool.exposed_name)
                && mcp
                    .statuses
                    .get(&tool.server)
                    .is_some_and(|status| status.connected)
            {
                *mcp_counts.entry(tool.server.clone()).or_default() += 1;
            }
        }
        let active_mcp: Vec<Value> = mcp_counts
            .into_iter()
            .map(|(name, tool_count)| json!({"name": name, "toolCount": tool_count}))
            .collect();
        map.insert("activeSkills".into(), json!(active_skills));
        map.insert("activeMcp".into(), json!(active_mcp));
        map.insert("mcpPrompts".into(), json!(mcp.prompts_json()));
        let live_compaction = self.live.lock().ok().and_then(|l| l.compaction.clone());
        map.insert(
            "compaction".into(),
            serde_json::to_value(live_compaction).unwrap_or(Value::Null),
        );
        map.insert(
            "pendingMessageCount".into(),
            json!(self.pending_count().await),
        );
        Value::Object(map)
    }

    pub async fn get_messages(&self) -> Vec<AgentMessage> {
        let session = self.session.lock().await;
        session.build_session_context(None).messages
    }

    pub async fn get_session_stats(&self) -> Value {
        let model = self.model.read().await.clone();
        let session = self.session.lock().await;
        let tokens = session.estimate_context_tokens_fast();
        let window = if model.context_window > 0 {
            Some(model.context_window)
        } else {
            None
        };
        session.compute_stats(Some(tokens), window)
    }

    pub async fn export_html(
        &self,
        output_path: Option<&std::path::Path>,
    ) -> Result<PathBuf, String> {
        let session = self.session.lock().await;
        export_session_html(&session, output_path)
    }

    pub async fn get_commands(&self) -> Vec<Value> {
        let mut commands: Vec<Value> = crate::commands::BUILTIN_COMMANDS
            .iter()
            .map(|cmd| {
                json!({
                    "name": cmd.name,
                    "description": cmd.description,
                    "source": "builtin",
                    "aliases": cmd.aliases,
                    "completable": cmd.completable,
                })
            })
            .collect();
        commands.extend(self.resources.lock().await.commands_json());
        let mcp = self.mcp_handle();
        for prompt in &mcp.prompts {
            let args: Vec<String> = prompt
                .arguments
                .iter()
                .map(|arg| {
                    if arg.required {
                        format!("{} (required)", arg.name)
                    } else {
                        arg.name.clone()
                    }
                })
                .collect();
            let mut description = prompt
                .description
                .clone()
                .or_else(|| prompt.title.clone())
                .unwrap_or_default();
            if !args.is_empty() {
                if !description.is_empty() {
                    description.push(' ');
                }
                description.push_str(&format!("[args: {}]", args.join(", ")));
            }
            commands.push(json!({
                "name": format!("mcp:{}:{}", prompt.server, prompt.name),
                "description": description,
                "source": "mcp",
                "sourceInfo": {"server": prompt.server, "prompt": prompt.name}
            }));
        }
        commands
    }

    pub async fn get_entries(&self, since: Option<&str>) -> Result<Value, String> {
        let session = self.session.lock().await;
        let entries = session.get_entries();
        let start = if let Some(since) = since {
            let idx = entries
                .iter()
                .position(|e| e.id == since)
                .ok_or_else(|| format!("Entry not found: {since}"))?;
            idx + 1
        } else {
            0
        };
        let list: Vec<Value> = entries[start..].iter().map(|e| e.to_value()).collect();
        Ok(json!({
            "entries": list,
            "leafId": session.get_leaf_id()
        }))
    }

    pub async fn get_tree(&self) -> Value {
        let session = self.session.lock().await;
        json!({
            "tree": session.get_tree_value(),
            "leafId": session.get_leaf_id()
        })
    }

    pub async fn get_last_assistant_text(&self) -> Option<String> {
        self.session.lock().await.get_last_assistant_text()
    }

    pub async fn set_session_name(&self, name: &str) -> Result<(), String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Session name cannot be empty".into());
        }
        {
            let mut session = self.session.lock().await;
            let entry = session.append_session_info(Some(trimmed))?;
            self.emit(SessionEvent::EntryAppended {
                entry: entry.to_value(),
            });
        }
        self.emit(SessionEvent::SessionInfoChanged {
            name: Some(trimmed.to_string()),
        });
        Ok(())
    }

    pub async fn get_session_name(&self) -> Option<String> {
        self.session.lock().await.get_session_name()
    }

    pub async fn get_workspace_name(&self) -> Option<String> {
        self.session.lock().await.get_workspace_name()
    }

    /// Set or clear the session's persisted workspace label. `None` (or a blank
    /// string) clears the attribute from the JSONL header.
    pub async fn set_workspace_name(&self, name: Option<&str>) -> Result<Option<String>, String> {
        let normalized = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        {
            let mut session = self.session.lock().await;
            session.set_workspace_name(normalized.as_deref())?;
            session.persist_snapshot()?;
        }
        Ok(normalized)
    }

    pub async fn new_session(&self) -> Result<(), String> {
        // Match session replacement semantics: stop the active response and
        // discard queued prompts before replacing the session, otherwise old
        // streaming events/messages can leak into the brand-new session.
        self.discard_queue_and_abort().await;
        let mut session = self.session.lock().await;
        session.new_session(None, None)?;
        self.system_message_written.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub async fn switch_session(&self, path: &std::path::Path) -> Result<(), String> {
        self.discard_queue_and_abort().await;
        let opened = SessionManager::open(
            path,
            &self.paths.agent_dir,
            self.session
                .try_lock()
                .ok()
                .and_then(|s| s.custom_session_dir.clone())
                .as_deref(),
            true,
        )?;
        let context = opened.build_session_context(None);
        let new_cwd = opened.cwd.clone();
        let mut session = self.session.lock().await;
        *session = opened;
        drop(session);
        *self.cwd.write().await = new_cwd.clone();
        {
            let mut resources = self.resources.lock().await;
            resources.options.cwd = new_cwd;
        }
        self.reload_resources().await;
        if let Some((provider, model_id)) = context.model
            && let Some(model) = self.registry.find(&provider, &model_id)
        {
            *self.model.write().await = model.clone();
            let level = ThinkingLevel::parse(&context.thinking_level).unwrap_or(ThinkingLevel::Off);
            *self.thinking_level.write().await = model.clamp_thinking(level);
        }
        self.system_message_written.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub async fn fork(&self, entry_id: &str) -> Result<(String, PathBuf), String> {
        self.discard_queue_and_abort().await;
        let mut session = self.session.lock().await;
        let entries = session.get_entries();
        let text = entries
            .iter()
            .find(|e| e.id == entry_id)
            .and_then(|e| e.message())
            .map(|m| match m {
                AgentMessage::User(u) => u.content.text(),
                AgentMessage::Assistant(a) => a.text(),
                _ => String::new(),
            })
            .unwrap_or_default();
        let path = session.create_branched_session(entry_id, None)?;
        self.system_message_written.store(false, Ordering::SeqCst);
        Ok((text, path))
    }

    pub async fn clone_session(&self) -> Result<PathBuf, String> {
        self.discard_queue_and_abort().await;
        let mut session = self.session.lock().await;
        let leaf = session
            .get_leaf_id()
            .map(|s| s.to_string())
            .ok_or_else(|| "Cannot clone session: no current entry selected".to_string())?;
        let path = session.create_branched_session(&leaf, None)?;
        self.system_message_written.store(false, Ordering::SeqCst);
        Ok(path)
    }

    pub async fn get_fork_messages(&self) -> Vec<(String, String)> {
        self.session.lock().await.get_fork_messages()
    }

    pub async fn run_bash(
        &self,
        command: &str,
        exclude_from_context: bool,
        id: Option<String>,
    ) -> Value {
        let cancel = dipi_ai::CancelToken::new();
        let bash_key = format!(
            "{}:{}",
            id.clone().unwrap_or_default(),
            uuid::Uuid::new_v4()
        );
        self.bash_abort_tokens
            .lock()
            .unwrap()
            .insert(bash_key.clone(), cancel.clone());
        let session = self.session.lock().await;
        let model = self.model.read().await.clone();
        let thinking = *self.thinking_level.read().await;
        let ctx = ToolContext {
            cwd: session.cwd.clone(),
            session_id: Some(session.session_id.clone()),
            session_file: session.session_file.clone(),
            provider: Some(model.provider.clone()),
            model: Some(model.id.clone()),
            thinking_level: Some(thinking.as_str().to_string()),
            shell_path: self.settings.shell_path.clone(),
            shell_command_prefix: self.settings.shell_command_prefix.clone(),
            model_supports_images: model.supports_images(),
            session_control: self.session_control(),
            origin_chain: Vec::new(),
            origin_depth: 0,
            callback_hops: 0,
            active_request_id: self.current_origin().and_then(|o| o.request_id),
            tool_call_id: id.clone(),
        };
        drop(session);
        let last_text = Arc::new(StdMutex::new(String::new()));
        let last_for_update = last_text.clone();
        let id_for_update = id.clone();
        let event_bus = self.events.lock().unwrap().clone();
        let update_cb: UpdateCallback = Arc::new(move |partial: ToolResult| {
            let new_text = partial
                .content
                .iter()
                .filter_map(|b| b.as_text())
                .collect::<Vec<_>>()
                .join("\n");
            let mut prev = last_for_update.lock().unwrap();
            let delta = if new_text.starts_with(prev.as_str()) {
                new_text[prev.len()..].to_string()
            } else {
                new_text.clone()
            };
            *prev = new_text;
            if !delta.is_empty() {
                event_bus.emit(SessionEvent::BashExecutionUpdate {
                    id: id_for_update.clone(),
                    delta,
                });
            }
        });
        let started = std::time::Instant::now();
        let result = self
            .tool_registry
            .execute(
                "bash",
                json!({"command": command}),
                &ctx,
                cancel.clone(),
                Some(update_cb),
            )
            .await;
        let _ = started;
        let _ = &last_text;
        self.bash_abort_tokens.lock().unwrap().remove(&bash_key);
        let raw_text = result
            .content
            .iter()
            .filter_map(|b| b.as_text())
            .collect::<Vec<_>>()
            .join("\n");
        let cancelled = raw_text.contains("Command aborted");
        let exit_code = if cancelled {
            None
        } else if let Some(pos) = raw_text.find("Command exited with code ") {
            raw_text[pos + "Command exited with code ".len()..]
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<i32>().ok())
        } else {
            Some(0)
        };
        let details = result.details.clone().unwrap_or(Value::Null);
        let truncated = details
            .get("truncation")
            .and_then(|t| t.get("truncated"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let full_output_path = details
            .get("fullOutputPath")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let full_output_error = details
            .get("fullOutputError")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let output = if let Some(idx) = raw_text.find("\n\nCommand exited with code ") {
            raw_text[..idx].to_string()
        } else if let Some(idx) = raw_text.find("\n\nCommand aborted") {
            raw_text[..idx].to_string()
        } else {
            raw_text.clone()
        };
        // Persist BashExecutionMessage into session.
        let mut session = self.session.lock().await;
        let bash_msg = AgentMessage::BashExecution(BashExecutionMessage {
            command: command.to_string(),
            output: output.clone(),
            exit_code,
            cancelled,
            truncated,
            full_output_path: full_output_path.clone(),
            full_output_error: full_output_error.clone(),
            exclude_from_context: if exclude_from_context {
                Some(true)
            } else {
                None
            },
            timestamp: now_ms(),
        });
        let persist_error = session.append_message(&bash_msg).err();
        drop(session);
        if let Some(err) = &persist_error {
            self.emit_persistence_error(err).await;
        }
        let mut response = serde_json::Map::new();
        response.insert("output".into(), json!(output));
        response.insert(
            "exitCode".into(),
            match exit_code {
                Some(c) => json!(c),
                None => Value::Null,
            },
        );
        response.insert("cancelled".into(), json!(cancelled));
        response.insert("truncated".into(), json!(truncated));
        if let Some(p) = full_output_path {
            response.insert("fullOutputPath".into(), json!(p));
        }
        if let Some(e) = full_output_error {
            response.insert("fullOutputError".into(), json!(e));
        }
        if let Some(e) = persist_error {
            response.insert("persistError".into(), json!(e));
        }
        Value::Object(response)
    }

    pub fn abort_bash(&self) {
        for token in self.bash_abort_tokens.lock().unwrap().values() {
            token.cancel();
        }
    }

    pub async fn reload_resources(&self) {
        {
            let mut resources = self.resources.lock().await;
            resources.reload();
        }
        let include_project = self.resources.lock().await.options.include_project;
        let cwd = self.cwd.read().await.clone();
        let agent_dir = self.paths.agent_dir.clone();
        let loaded = dipi_mcp::load_mcp_config(&agent_dir, &cwd, include_project);
        let (servers, _) = dipi_mcp::resolve_servers(&loaded, &cwd, &BTreeMap::new());
        let manager = McpManager::connect_all(&servers).await;
        let old = {
            let mut slot = self.mcp.write().unwrap();
            std::mem::replace(&mut *slot, Arc::new(manager))
        };
        old.shutdown().await;
        let mcp_names: Vec<String> = self
            .mcp_handle()
            .tools
            .iter()
            .map(|t| t.exposed_name.clone())
            .collect();
        let selection = self.recompute_selection(&mcp_names);
        *self.selection.write().await = selection;
    }

    pub fn recompute_selection(&self, mcp_tools: &[String]) -> ToolSelection {
        resolve_tool_selection(crate::tools_registry::ToolSelectionInput {
            settings: &self.settings,
            cli_tools: self.cli_tools.as_deref(),
            exclude_tools: self.exclude_tools.as_deref(),
            no_builtin_tools: self.no_builtin_tools,
            no_tools: self.no_tools,
            mcp_tools,
        })
    }
}

struct AttemptOutcome {
    retried_attempt: Option<u32>,
    started: bool,
}

fn is_context_overflow(message: &str) -> bool {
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

/// Build system message for a fresh session (useful for tests and CLI startup header).
#[allow(clippy::too_many_arguments)]
// Silence unused import warnings for types retained for boundary documentation.
#[allow(dead_code)]
fn _unused(_: LlmMessage, _: SystemMessage, _: UserMessage) {}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;
    use dipi_ai::types::SystemMessage;

    #[tokio::test]
    async fn prompt_persistence_failure_aborts_before_model_call() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let mut session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
        session
            .append_message(&AgentMessage::System(SystemMessage::with_text(
                "SYSTEM RULES",
            )))
            .unwrap();
        let session_file = session.session_file.clone().unwrap();
        std::fs::remove_file(&session_file).unwrap();
        std::fs::create_dir(&session_file).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
        })
        .await;
        let result = agent.prompt("hello".into(), Vec::new()).await;
        let err = result.error.expect("persistence error should surface");
        assert!(
            err.contains("directory") || err.contains("Is a directory"),
            "{err}"
        );
        assert!(
            result
                .last_assistant
                .as_ref()
                .is_some_and(|assistant| assistant.stop_reason == StopReason::Error)
        );
    }
}

#[cfg(test)]
mod switch_session_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn switch_session_updates_cwd_and_reloads_project_resources() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd_a = root.path().join("project-a");
        let cwd_b = root.path().join("project-b");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd_a).unwrap();
        std::fs::create_dir_all(&cwd_b).unwrap();
        std::fs::write(cwd_a.join("AGENTS.md"), "PROJECT A RULES").unwrap();
        std::fs::write(cwd_b.join("AGENTS.md"), "PROJECT B RULES").unwrap();
        let session_a = SessionManager::create(&cwd_a, &agent_dir, None, true, None, None).unwrap();
        let session_b = SessionManager::create(&cwd_b, &agent_dir, None, true, None, None).unwrap();
        let path_b = session_b.session_file.clone().unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let resources = ResourceLoader::new(crate::context::ResourceLoaderOptions {
            cwd: cwd_a.clone(),
            agent_dir: agent_dir.clone(),
            include_context_files: true,
            include_project: true,
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd_a.clone(),
                session_dir: None,
                no_session: false,
            },
            settings,
            registry,
            resources,
            session: session_a,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
        })
        .await;
        assert_eq!(agent.cwd().await, cwd_a);
        agent.switch_session(&path_b).await.unwrap();
        assert_eq!(agent.cwd().await, cwd_b);
        let resources = agent.resources.lock().await;
        assert_eq!(resources.options.cwd, cwd_b);
        assert!(
            resources
                .resources
                .context_files
                .iter()
                .any(|file| file.content.contains("PROJECT B RULES"))
        );
        assert!(
            !resources
                .resources
                .context_files
                .iter()
                .any(|file| file.content.contains("PROJECT A RULES"))
        );
    }
}

#[cfg(all(test, unix))]
mod concurrent_bash_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn abort_bash_cancels_all_running_commands() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, Some("test-key".into())));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
        })
        .await;
        let first = agent.clone();
        let second = agent.clone();
        let t1 = tokio::spawn(async move {
            first
                .run_bash("sleep 5", false, Some("bash-1".into()))
                .await
        });
        let t2 = tokio::spawn(async move {
            second
                .run_bash("sleep 5", false, Some("bash-2".into()))
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        agent.abort_bash();
        let r1 = tokio::time::timeout(std::time::Duration::from_secs(3), t1)
            .await
            .expect("first bash should abort")
            .unwrap();
        let r2 = tokio::time::timeout(std::time::Duration::from_secs(3), t2)
            .await
            .expect("second bash should abort")
            .unwrap();
        assert_eq!(r1["cancelled"], true, "{r1}");
        assert_eq!(r2["cancelled"], true, "{r2}");
    }
}

#[cfg(test)]
mod compaction_start_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    #[tokio::test]
    async fn start_compaction_while_streaming_does_not_deadlock_on_compacting_flag() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let events: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let events_cb = events.clone();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, None));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        let agent = AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir: agent_dir.clone(),
                cwd: cwd.clone(),
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::callback(Arc::new(move |event| {
                if let SessionEvent::CompactionStart { .. } = event {
                    events_cb.lock().unwrap().push("start".into());
                }
                if let SessionEvent::CompactionEnd { .. } = event {
                    events_cb.lock().unwrap().push("end".into());
                }
            })),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
        })
        .await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        let release = agent.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            release.is_streaming.store(false, Ordering::SeqCst);
            release.notify_idle();
        });
        agent.start_compaction(None, true).unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let seen = events.lock().unwrap().clone();
            if seen.iter().any(|e| e == "start") && seen.iter().any(|e| e == "end") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "compaction did not run while a turn was active: {seen:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!agent.is_compacting.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod session_queue_clear_tests {
    use super::*;
    use crate::config::RetrySettings;
    use crate::context::ResourceLoaderOptions;
    use crate::extensions::NoopExtensionHost;

    async fn make_agent(root: &std::path::Path) -> Arc<AgentSession> {
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let settings = Settings {
            retry: Some(RetrySettings {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        let registry = Arc::new(ModelRegistry::load(&agent_dir, None));
        let model: Model = serde_json::from_value(json!({
            "id": "mock-model",
            "name": "Mock",
            "api": "openai-completions",
            "provider": "mock",
            "baseUrl": "http://127.0.0.1:1/v1"
        }))
        .unwrap();
        let session = SessionManager::create(&cwd, &agent_dir, None, false, None, None).unwrap();
        let resources = ResourceLoader::new(ResourceLoaderOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            ..Default::default()
        });
        AgentSession::new(AgentSessionConfig {
            paths: AppPaths {
                agent_dir,
                cwd,
                session_dir: None,
                no_session: true,
            },
            settings,
            registry,
            resources,
            session,
            model,
            thinking_level: ThinkingLevel::Off,
            mcp: Arc::new(McpManager::default()),
            selection: ToolSelection::default(),
            events: EventBus::default(),
            extensions: Arc::new(NoopExtensionHost),
            cli_tools: None,
            exclude_tools: None,
            no_builtin_tools: true,
            no_tools: true,
        })
        .await
    }

    #[tokio::test]
    async fn new_session_discards_queue_before_abort_continuation() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent(root.path()).await;
        agent.is_streaming.store(true, Ordering::SeqCst);
        let token = dipi_ai::CancelToken::new();
        *agent.abort_slot.lock().unwrap() = Some(token.clone());
        agent
            .push_steering(QueuedPrompt::new("queued prompt".into(), Vec::new()))
            .await;
        assert_eq!(agent.pending_count().await, 1);
        let observer = agent.clone();
        let seen_empty = Arc::new(AtomicBool::new(false));
        let seen = seen_empty.clone();
        let waiter = tokio::spawn(async move {
            token.cancelled().await;
            // Session replacement must have cleared the queue before aborting.
            seen.store(observer.pending_count().await == 0, Ordering::SeqCst);
            observer.is_streaming.store(false, Ordering::SeqCst);
            observer.notify_idle();
        });
        agent.new_session().await.unwrap();
        waiter.await.unwrap();
        assert!(
            seen_empty.load(Ordering::SeqCst),
            "queued prompt was still present when abort fired"
        );
        assert_eq!(agent.pending_count().await, 0);
    }

    #[tokio::test]
    async fn switch_session_discards_queue_before_abort_continuation() {
        let root = tempfile::tempdir().unwrap();
        let agent = make_agent(root.path()).await;
        let target_dir = root.path().join("other");
        std::fs::create_dir_all(&target_dir).unwrap();
        let target = SessionManager::create(
            &target_dir,
            &root.path().join("agent"),
            None,
            true,
            None,
            None,
        )
        .unwrap();
        let target_file = target.session_file.clone().unwrap();
        drop(target);
        agent.is_streaming.store(true, Ordering::SeqCst);
        let token = dipi_ai::CancelToken::new();
        *agent.abort_slot.lock().unwrap() = Some(token.clone());
        agent
            .push_follow_up(QueuedPrompt::new("queued follow-up".into(), Vec::new()))
            .await;
        let observer = agent.clone();
        let seen_empty = Arc::new(AtomicBool::new(false));
        let seen = seen_empty.clone();
        let waiter = tokio::spawn(async move {
            token.cancelled().await;
            seen.store(observer.pending_count().await == 0, Ordering::SeqCst);
            observer.is_streaming.store(false, Ordering::SeqCst);
            observer.notify_idle();
        });
        agent.switch_session(&target_file).await.unwrap();
        waiter.await.unwrap();
        assert!(
            seen_empty.load(Ordering::SeqCst),
            "queued follow-up was still present when abort fired"
        );
        assert_eq!(agent.pending_count().await, 0);
    }
}
