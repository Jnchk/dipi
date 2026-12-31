//! Reusable multi-session hub engine: registry, durable control store,
//! session-to-session communication managers and transport-neutral dispatch.

use serde_json::Value;
use std::sync::{Arc, OnceLock};

pub mod broadcaster;
pub mod control;
pub mod engine;
pub mod hub;
pub mod rpc;
pub mod runtime;
pub mod store;

pub use dipi_session_api::{
    AbortReceipt, AbortScope, AggregateMode, AskResult, CancelWatchReceipt, ControlError,
    InboxFilter, InboxMessage, InboxPage, ListFilter, MessagePage, NotifyMode, OnTargetError,
    OutgoingMessage, QueueAction, QueueReceipt, ReplyReceipt, ReplySubmission,
    RequestCancelReceipt, RequestQuery, RequestReceipt, RequestSpec, RequestStatusQuery, Requester,
    SendMode, SendReceipt, SessionControl, SessionControlPolicy, TargetSpec, WaitRequest,
    WaitResult, WatchFilter, WatchRequest, WatchResult, WatchSummary,
};
pub use hub::{Hub, HubBuilder, HubConfig};

pub type DebugLogger = Arc<dyn Fn(&str, Value) + Send + Sync>;
static DEBUG_LOGGER: OnceLock<DebugLogger> = OnceLock::new();

/// Install an optional debug logger hook (used by dipi-cli's debug log).
pub fn set_debug_logger(logger: DebugLogger) {
    let _ = DEBUG_LOGGER.set(logger);
}

pub(crate) fn debug_log_event(event: &str, fields: Value) {
    if let Some(logger) = DEBUG_LOGGER.get() {
        logger(event, fields);
    }
}
