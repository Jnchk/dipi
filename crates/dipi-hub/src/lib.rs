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
    AbortReceipt, AbortScope, AggregateMode, AskResult, CancelWatchReceipt, ClearedQueueItem,
    ControlError, InboxFilter, InboxMessage, InboxPage, ListFilter, MessagePage, NotifyMode,
    OnTargetError, OutgoingMessage, QueueAction, QueueReceipt, ReplyReceipt, ReplySubmission,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn control_loop_exits_after_hub_drop() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(HubConfig {
            default_agent_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .await
        .unwrap();
        let inner = hub.inner.clone();
        drop(hub);
        for _ in 0..100 {
            if Arc::strong_count(&inner) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            Arc::strong_count(&inner),
            1,
            "hub control loop still holds a strong reference after Hub drop"
        );
    }
}
