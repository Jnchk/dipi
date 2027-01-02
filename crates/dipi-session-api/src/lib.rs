//! Transport-neutral session control protocol types shared by tools and hub.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SESSION_WAIT_DEFAULT_TIMEOUT_MS: u64 = 300_000;
pub const SESSION_ASK_DEFAULT_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlError {
    pub code: String,
    pub message: String,
}

impl ControlError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new("invalid_argument", message)
    }
    pub fn not_found(session_id: &str) -> Self {
        Self::new(
            "session_not_found",
            format!("Session not found: {session_id}"),
        )
    }
    pub fn not_live(session_id: &str) -> Self {
        Self::new(
            "session_not_live",
            format!("Session is not live: {session_id}; call session_open first"),
        )
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new("forbidden", message)
    }
    pub fn self_target() -> Self {
        Self::new("self_target", "A session cannot target itself")
    }
    pub fn storage(message: impl Into<String>) -> Self {
        Self::new("storage_error", message)
    }
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ControlError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Requester {
    User,
    Agent {
        session_id: String,
        /// Tool call id when this operation originated from an agent tool call.
        source_tool_call_id: Option<String>,
    },
}

impl Requester {
    pub fn user() -> Self {
        Self::User
    }
    pub fn agent(session_id: impl Into<String>) -> Self {
        Self::Agent {
            session_id: session_id.into(),
            source_tool_call_id: None,
        }
    }
    pub fn agent_with_source_tool_call(
        session_id: impl Into<String>,
        source_tool_call_id: Option<String>,
    ) -> Self {
        Self::Agent {
            session_id: session_id.into(),
            source_tool_call_id,
        }
    }
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::User => None,
            Self::Agent { session_id, .. } => Some(session_id),
        }
    }
    pub fn source_tool_call_id(&self) -> Option<&str> {
        match self {
            Self::User => None,
            Self::Agent {
                source_tool_call_id,
                ..
            } => source_tool_call_id.as_deref(),
        }
    }
    pub fn is_agent(&self) -> bool {
        matches!(self, Self::Agent { .. })
    }
    pub fn is_user(&self) -> bool {
        matches!(self, Self::User)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionControlPolicy {
    /// Explicit false rejects Agent session_* calls. Omitted allows calls once
    /// a session_* tool is explicitly enabled in the tool selection.
    pub enabled: Option<bool>,
    pub allowed_actions: Vec<String>,
    pub allowed_targets: Vec<String>,
    pub max_pending: Option<usize>,
    pub max_message_bytes: Option<usize>,
    pub max_wait_ms: Option<u64>,
    pub max_request_ms: Option<u64>,
    pub max_inline_result_bytes: Option<usize>,
    pub max_stored_result_bytes: Option<usize>,
    pub max_pending_requests_per_session: Option<usize>,
    pub max_request_group_targets: Option<usize>,
    pub max_watch_ms: Option<u64>,
    pub watch_poll_interval_ms: Option<u64>,
    pub max_watches_per_session: Option<usize>,
    pub max_watches_global: Option<usize>,
    pub max_watch_targets_per_watch: Option<usize>,
    pub max_inbox_messages_per_session: Option<usize>,
    pub inbox_retention_ms: Option<u64>,
    pub max_callback_hops: Option<u32>,
    pub max_depth: Option<u32>,
    pub wake_on_resume: Option<bool>,
}

impl SessionControlPolicy {
    pub fn max_pending(&self) -> usize {
        self.max_pending.unwrap_or(5).max(1)
    }
    pub fn max_message_bytes(&self) -> usize {
        self.max_message_bytes.unwrap_or(65_536).max(1)
    }
    pub fn max_wait_ms(&self) -> u64 {
        self.max_wait_ms.unwrap_or(300_000).max(1)
    }
    pub fn max_request_ms(&self) -> u64 {
        self.max_request_ms.unwrap_or(3_600_000).max(1)
    }
    pub fn max_inline_result_bytes(&self) -> usize {
        self.max_inline_result_bytes.unwrap_or(16_384).max(128)
    }
    pub fn max_stored_result_bytes(&self) -> usize {
        self.max_stored_result_bytes.unwrap_or(1_048_576).max(128)
    }
    pub fn max_pending_requests_per_session(&self) -> usize {
        self.max_pending_requests_per_session.unwrap_or(32).max(1)
    }
    pub fn max_request_group_targets(&self) -> usize {
        self.max_request_group_targets.unwrap_or(16).max(1)
    }
    pub fn max_watch_ms(&self) -> u64 {
        self.max_watch_ms.unwrap_or(3_600_000).max(1)
    }
    pub fn watch_poll_interval_ms(&self) -> u64 {
        self.watch_poll_interval_ms.unwrap_or(2_000).max(10)
    }
    pub fn max_watches_per_session(&self) -> usize {
        self.max_watches_per_session.unwrap_or(8).max(1)
    }
    pub fn max_watches_global(&self) -> usize {
        self.max_watches_global.unwrap_or(64).max(1)
    }
    pub fn max_watch_targets_per_watch(&self) -> usize {
        self.max_watch_targets_per_watch.unwrap_or(16).max(1)
    }
    pub fn max_inbox_messages_per_session(&self) -> usize {
        self.max_inbox_messages_per_session.unwrap_or(1000).max(1)
    }
    pub fn inbox_retention_ms(&self) -> u64 {
        self.inbox_retention_ms.unwrap_or(604_800_000)
    }
    pub fn max_callback_hops(&self) -> u32 {
        self.max_callback_hops.unwrap_or(4)
    }
    pub fn max_depth(&self) -> u32 {
        self.max_depth.unwrap_or(4).max(1)
    }
    pub fn wake_on_resume(&self) -> bool {
        self.wake_on_resume.unwrap_or(true)
    }
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ListFilter {
    pub live_only: bool,
    pub filter: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MessagePage {
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    pub tail: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendReceipt {
    pub session_id: String,
    pub disposition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<String>,
    pub pending: usize,
    pub revision: u64,
}

#[derive(Debug, Clone, Default)]
pub struct OutgoingMessage {
    pub message: String,
    pub images: Vec<ImageAttachment>,
    pub client_op_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAttachment {
    pub data: String,
    pub mime_type: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    Auto,
    Prompt,
    Steer,
    FollowUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortScope {
    All,
    Turn,
    Compaction,
    Bash,
    Retry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbortReceipt {
    pub session_id: String,
    pub accepted: bool,
}

#[derive(Debug, Clone)]
pub enum QueueAction {
    Clear { kind: String },
    Cancel { kind: String, id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearedQueueItem {
    pub id: String,
    /// Queue kind: `steer` or `follow_up`.
    pub kind: String,
    /// Bounded text preview of the cleared queued prompt.
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueReceipt {
    pub session_id: String,
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub cleared: Vec<ClearedQueueItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactReceipt {
    pub session_id: String,
    pub started: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum NotifyMode {
    #[default]
    Auto,
    FollowUp,
    Steer,
    None,
}

impl NotifyMode {
    pub fn parse(raw: Option<&str>) -> Result<Self, ControlError> {
        match raw.unwrap_or("auto") {
            "auto" => Ok(Self::Auto),
            "follow_up" | "followUp" | "queue" => Ok(Self::FollowUp),
            "steer" => Ok(Self::Steer),
            "none" => Ok(Self::None),
            other => Err(ControlError::invalid_argument(format!(
                "Invalid notify mode: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(Default)]
pub enum AggregateMode {
    #[default]
    All,
    Any,
    Quorum,
}

impl AggregateMode {
    pub fn parse(raw: Option<&str>) -> Result<Self, ControlError> {
        match raw.unwrap_or("all") {
            "all" => Ok(Self::All),
            "any" => Ok(Self::Any),
            "quorum" => Ok(Self::Quorum),
            other => Err(ControlError::invalid_argument(format!(
                "Invalid aggregate mode: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnTargetError {
    FailFast,
    Continue,
}

impl OnTargetError {
    pub fn parse(raw: Option<&str>, target_count: usize) -> Result<Self, ControlError> {
        match raw {
            Some("fail_fast") => Ok(Self::FailFast),
            Some("continue") => Ok(Self::Continue),
            None => Ok(if target_count <= 1 {
                Self::FailFast
            } else {
                Self::Continue
            }),
            Some(other) => Err(ControlError::invalid_argument(format!(
                "Invalid onTargetError: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitUntil {
    Idle,
    Settled,
    CompactionDone,
    RevisionChanged,
    QuestionPending,
}

impl WaitUntil {
    pub fn parse(raw: Option<&str>) -> Result<Self, ControlError> {
        match raw.unwrap_or("idle") {
            "idle" => Ok(Self::Idle),
            "settled" => Ok(Self::Settled),
            "compaction_done" => Ok(Self::CompactionDone),
            "revision_changed" => Ok(Self::RevisionChanged),
            "question_pending" => Ok(Self::QuestionPending),
            other => Err(ControlError::invalid_argument(format!(
                "Invalid wait condition: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TargetSpec {
    pub session_id: String,
    pub since_revision: Option<u64>,
    pub since_message_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestTarget {
    pub session_id: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct RequestSpec {
    pub requests: Vec<RequestTarget>,
    pub mode: AggregateMode,
    pub quorum: Option<usize>,
    pub timeout_ms: Option<u64>,
    pub notify: NotifyMode,
    pub on_target_error: Option<OnTargetError>,
    pub idempotency_key: Option<String>,
    pub owner_session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestReceipt {
    pub group_id: String,
    pub mode: AggregateMode,
    pub status: String,
    pub requests: Vec<RequestItemReceipt>,
    pub created_at: i64,
    pub deadline: i64,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestItemReceipt {
    pub session_id: String,
    pub request_id: String,
    pub status: String,
}

#[derive(Debug, Clone, Default)]
pub struct RequestQuery {
    pub request_id: Option<String>,
    pub group_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ReplySubmission {
    pub request_id: String,
    pub result: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyReceipt {
    pub request_id: String,
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub duplicate: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InboxFilter {
    pub owner_session_id: Option<String>,
    pub unread_only: bool,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxPage {
    pub messages: Vec<InboxSummary>,
    pub total: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxSummary {
    pub inbox_id: String,
    pub kind: String,
    pub owner_session_id: Option<String>,
    pub from_session_id: Option<String>,
    pub request_id: Option<String>,
    pub group_id: Option<String>,
    pub watch_id: Option<String>,
    pub status: String,
    pub preview: String,
    pub truncated: bool,
    pub unread: bool,
    pub acked: bool,
    pub delivered: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxMessage {
    pub inbox_id: String,
    pub kind: String,
    pub owner_session_id: Option<String>,
    pub from_session_id: Option<String>,
    pub request_id: Option<String>,
    pub group_id: Option<String>,
    pub watch_id: Option<String>,
    pub status: String,
    pub result_text: String,
    pub result: Option<Value>,
    pub truncated: bool,
    pub full_ref: Option<String>,
    pub unread: bool,
    pub acked: bool,
    pub delivered: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AckReceipt {
    pub inbox_id: String,
    pub acked: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RequestStatusQuery {
    pub request_id: Option<String>,
    pub group_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestCancelReceipt {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub cancelled: bool,
    pub affected: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WatchRequest {
    pub targets: Vec<TargetSpec>,
    pub mode: AggregateMode,
    pub quorum: Option<usize>,
    pub until: WaitUntil,
    pub timeout_ms: Option<u64>,
    pub notify: NotifyMode,
    pub on_target_error: Option<OnTargetError>,
    pub owner_session_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct WatchFilter {
    pub owner_session_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchTargetResult {
    pub session_id: String,
    pub status: String,
    pub state: Value,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_assistant_text_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aborted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedTarget {
    pub session_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aborted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchResult {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch_id: Option<String>,
    pub mode: AggregateMode,
    pub targets: Vec<WatchTargetResult>,
    pub satisfied_count: usize,
    pub failed_targets: Vec<FailedTarget>,
    pub revision: u64,
}

pub type WaitResult = WatchResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchSummary {
    pub watch_id: String,
    pub owner_session_id: Option<String>,
    pub targets: Vec<String>,
    pub mode: AggregateMode,
    pub until: WaitUntil,
    pub status: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub result_summary: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelWatchReceipt {
    pub watch_id: String,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub struct WaitRequest {
    pub targets: Vec<TargetSpec>,
    pub mode: AggregateMode,
    pub quorum: Option<usize>,
    pub until: WaitUntil,
    pub timeout_ms: Option<u64>,
    pub on_target_error: Option<OnTargetError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskResult {
    pub session_id: String,
    pub status: String,
    pub timed_out: bool,
    pub aborted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub last_assistant_text: String,
    pub truncated: bool,
    pub message_count: usize,
    pub revision: u64,
}

/// Transport-neutral service interface used by agent tools and hub RPCs.
/// Target resolution and policy enforcement are always performed by the
/// implementation; callers cannot bypass them through tool arguments.
#[async_trait]
pub trait SessionControl: Send + Sync + std::fmt::Debug {
    async fn list(&self, req: &Requester, filter: ListFilter) -> Result<Value, ControlError>;
    async fn inspect(&self, req: &Requester, target: &TargetSpec) -> Result<Value, ControlError>;
    async fn messages(
        &self,
        req: &Requester,
        target: &TargetSpec,
        page: MessagePage,
    ) -> Result<Value, ControlError>;
    async fn send(
        &self,
        req: &Requester,
        target: &TargetSpec,
        msg: OutgoingMessage,
        mode: SendMode,
    ) -> Result<SendReceipt, ControlError>;
    async fn abort(
        &self,
        req: &Requester,
        target: &TargetSpec,
        scope: AbortScope,
    ) -> Result<AbortReceipt, ControlError>;
    async fn queue(
        &self,
        req: &Requester,
        target: &TargetSpec,
        action: QueueAction,
    ) -> Result<QueueReceipt, ControlError>;
    async fn compact(
        &self,
        req: &Requester,
        target: &TargetSpec,
        instructions: Option<String>,
    ) -> Result<CompactReceipt, ControlError>;
    async fn request(
        &self,
        req: &Requester,
        request: RequestSpec,
    ) -> Result<RequestReceipt, ControlError>;
    async fn request_status(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<Value, ControlError>;
    async fn request_cancel(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<RequestCancelReceipt, ControlError>;
    async fn reply(
        &self,
        req: &Requester,
        reply: ReplySubmission,
    ) -> Result<ReplyReceipt, ControlError>;
    async fn inbox_list(
        &self,
        req: &Requester,
        filter: InboxFilter,
    ) -> Result<InboxPage, ControlError>;
    async fn inbox_read(
        &self,
        req: &Requester,
        inbox_id: &str,
    ) -> Result<InboxMessage, ControlError>;
    async fn inbox_ack(&self, req: &Requester, inbox_id: &str) -> Result<AckReceipt, ControlError>;
    async fn watch(
        &self,
        req: &Requester,
        watch: WatchRequest,
    ) -> Result<WatchResult, ControlError>;
    async fn watch_cancel(
        &self,
        req: &Requester,
        watch_id: &str,
    ) -> Result<CancelWatchReceipt, ControlError>;
    async fn watch_list(&self, req: &Requester, filter: WatchFilter)
    -> Result<Value, ControlError>;
    async fn wait(
        &self,
        req: &Requester,
        wait: WaitRequest,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<WaitResult, ControlError>;
    async fn ask(
        &self,
        req: &Requester,
        target: &TargetSpec,
        msg: OutgoingMessage,
        timeout_ms: Option<u64>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<AskResult, ControlError>;
}

/// Create a cancellation signal pair for long-running wait/ask operations.
pub fn cancellation_channel() -> (
    tokio::sync::watch::Sender<bool>,
    tokio::sync::watch::Receiver<bool>,
) {
    tokio::sync::watch::channel(false)
}

/// Return true when a cancellation receiver has been signalled.
pub fn cancel_requested(cancel: &Option<tokio::sync::watch::Receiver<bool>>) -> bool {
    cancel.as_ref().is_some_and(|rx| *rx.borrow())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn policy_deserializes_camel_case_and_uses_defaults() {
        let policy: SessionControlPolicy = serde_json::from_value(json!({
            "enabled": true,
            "allowedActions": ["list", "watch"],
            "allowedTargets": ["*"],
            "maxWaitMs": 500,
            "maxWatchesGlobal": 3,
            "watchPollIntervalMs": 25,
            "maxCallbackHops": 2
        }))
        .unwrap();
        assert!(policy.enabled());
        assert_eq!(policy.allowed_actions, vec!["list", "watch"]);
        assert_eq!(policy.max_wait_ms(), 500);
        assert_eq!(policy.max_watches_global(), 3);
        assert_eq!(policy.watch_poll_interval_ms(), 25);
        assert_eq!(policy.max_callback_hops(), 2);
        assert_eq!(policy.max_pending(), 5);
        let default_policy = SessionControlPolicy::default();
        assert!(default_policy.enabled());
        let disabled: SessionControlPolicy =
            serde_json::from_value(json!({"enabled": false})).unwrap();
        assert!(!disabled.enabled());
    }

    #[test]
    fn parsers_validate_modes_and_defaults() {
        assert_eq!(NotifyMode::parse(None).unwrap(), NotifyMode::Auto);
        assert_eq!(
            NotifyMode::parse(Some("queue")).unwrap(),
            NotifyMode::FollowUp
        );
        assert!(NotifyMode::parse(Some("bogus")).is_err());
        assert_eq!(AggregateMode::parse(None).unwrap(), AggregateMode::All);
        assert_eq!(
            AggregateMode::parse(Some("quorum")).unwrap(),
            AggregateMode::Quorum
        );
        assert_eq!(
            OnTargetError::parse(None, 1).unwrap(),
            OnTargetError::FailFast
        );
        assert_eq!(
            OnTargetError::parse(None, 2).unwrap(),
            OnTargetError::Continue
        );
        assert_eq!(
            WaitUntil::parse(Some("compaction_done")).unwrap(),
            WaitUntil::CompactionDone
        );
        assert!(WaitUntil::parse(Some("nope")).is_err());
        let (tx, rx) = cancellation_channel();
        assert!(!cancel_requested(&Some(rx.clone())));
        tx.send(true).unwrap();
        assert!(cancel_requested(&Some(rx)));
    }

    #[test]
    fn response_dtos_serialize_camel_case() {
        let receipt = SendReceipt {
            session_id: "s".into(),
            disposition: "started".into(),
            queue_id: Some("q".into()),
            pending: 0,
            revision: 1,
        };
        let value = serde_json::to_value(&receipt).unwrap();
        assert_eq!(value["sessionId"], "s");
        assert_eq!(value["queueId"], "q");
        let result = WatchResult {
            status: "satisfied".into(),
            watch_id: Some("w".into()),
            mode: AggregateMode::All,
            targets: vec![WatchTargetResult {
                session_id: "s".into(),
                status: "satisfied".into(),
                state: json!({}),
                revision: 1,
                last_assistant_text_preview: Some("hi".into()),
                error: None,
                aborted: false,
            }],
            satisfied_count: 1,
            failed_targets: vec![],
            revision: 1,
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["watchId"], "w");
        assert_eq!(value["targets"][0]["sessionId"], "s");
        assert_eq!(value["targets"][0]["lastAssistantTextPreview"], "hi");
    }
}
