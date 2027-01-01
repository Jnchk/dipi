use crate::engine::{finalize_request_in_state, watch_result};
use crate::hub::{Hub, make_target_spec, parse_aggregate_targets, truncate_text};
use crate::store::{
    GroupRecord, InboxRecord, RequestRecord, WatchRecord, WatchTargetRecord, now_ms,
};
use async_trait::async_trait;
use dipi_core::agent::{PromptOrigin, PromptSendMode, QueuedPrompt};
use dipi_session_api::{
    AbortReceipt, AbortScope, AckReceipt, AggregateMode, AskResult, CancelWatchReceipt,
    ClearedQueueItem, CompactReceipt, ControlError, FailedTarget, InboxFilter, InboxMessage,
    InboxPage, InboxSummary, ListFilter, MessagePage, NotifyMode, OnTargetError, OutgoingMessage,
    QueueAction, QueueReceipt, ReplyReceipt, ReplySubmission, RequestCancelReceipt, RequestReceipt,
    RequestSpec, RequestStatusQuery, Requester, SendMode, SendReceipt, SessionControl, TargetSpec,
    WaitRequest, WaitResult, WatchFilter, WatchRequest, WatchResult, WatchSummary,
    WatchTargetResult,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const DEFAULT_LIST_LIMIT: usize = 50;
const MAX_LIST_LIMIT: usize = 200;
const MAX_MESSAGE_PAGE: usize = 500;
const DEFAULT_MESSAGE_PAGE: usize = 200;

pub(crate) fn inner_notify(hub: &Hub) -> impl std::future::Future<Output = ()> + '_ {
    hub.inner.control_notify.notified()
}

pub(crate) fn deadline_inst(created_ms: i64, timeout_ms: u64) -> std::time::Instant {
    let now = now_ms();
    let remaining = (created_ms + timeout_ms as i64 - now).max(0) as u64;
    std::time::Instant::now() + Duration::from_millis(remaining)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn target_condition(
    until: dipi_session_api::WaitUntil,
    target: &TargetSpec,
    summary: &Value,
    streaming: bool,
    compacting: bool,
    pending_count: usize,
    revision: u64,
    baseline_revision: u64,
    baseline_message_count: u64,
) -> bool {
    match until {
        dipi_session_api::WaitUntil::Idle => !streaming && !compacting,
        dipi_session_api::WaitUntil::Settled => !streaming && !compacting && pending_count == 0,
        dipi_session_api::WaitUntil::CompactionDone => {
            !compacting
                && summary
                    .get("compaction")
                    .and_then(|c| c.get("status"))
                    .and_then(Value::as_str)
                    .is_none_or(|s| matches!(s, "done" | "cancelled" | "error"))
        }
        dipi_session_api::WaitUntil::RevisionChanged => {
            let revision_baseline = target.since_revision.unwrap_or(baseline_revision);
            let message_baseline = target.since_message_count.unwrap_or(baseline_message_count);
            let message_count = summary
                .get("messageCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            revision > revision_baseline || message_count > message_baseline
        }
        dipi_session_api::WaitUntil::QuestionPending => summary
            .get("questionPending")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

mod inbox;
mod records;
mod reply;
mod request;
mod send;
mod wait_ask;
mod watch;

#[async_trait]
impl SessionControl for Hub {
    async fn list(&self, req: &Requester, filter: ListFilter) -> Result<Value, ControlError> {
        self.control_list(req, filter).await
    }
    async fn inspect(&self, req: &Requester, target: &TargetSpec) -> Result<Value, ControlError> {
        self.control_inspect(req, target).await
    }
    async fn messages(
        &self,
        req: &Requester,
        target: &TargetSpec,
        page: MessagePage,
    ) -> Result<Value, ControlError> {
        self.control_messages(req, target, page).await
    }
    async fn send(
        &self,
        req: &Requester,
        target: &TargetSpec,
        msg: OutgoingMessage,
        mode: SendMode,
    ) -> Result<SendReceipt, ControlError> {
        self.control_send(req, target, msg, mode).await
    }
    async fn abort(
        &self,
        req: &Requester,
        target: &TargetSpec,
        scope: AbortScope,
    ) -> Result<AbortReceipt, ControlError> {
        self.control_abort(req, target, scope).await
    }
    async fn queue(
        &self,
        req: &Requester,
        target: &TargetSpec,
        action: QueueAction,
    ) -> Result<QueueReceipt, ControlError> {
        self.control_queue(req, target, action).await
    }
    async fn compact(
        &self,
        req: &Requester,
        target: &TargetSpec,
        instructions: Option<String>,
    ) -> Result<CompactReceipt, ControlError> {
        self.control_compact(req, target, instructions).await
    }
    async fn request(
        &self,
        req: &Requester,
        spec: RequestSpec,
    ) -> Result<RequestReceipt, ControlError> {
        self.control_request(req, spec).await
    }
    async fn request_status(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<Value, ControlError> {
        self.control_request_status(req, query).await
    }
    async fn request_cancel(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<RequestCancelReceipt, ControlError> {
        self.control_request_cancel(req, query).await
    }
    async fn reply(
        &self,
        req: &Requester,
        submission: ReplySubmission,
    ) -> Result<ReplyReceipt, ControlError> {
        self.control_reply(req, submission).await
    }
    async fn inbox_list(
        &self,
        req: &Requester,
        filter: InboxFilter,
    ) -> Result<InboxPage, ControlError> {
        self.control_inbox_list(req, filter).await
    }
    async fn inbox_read(
        &self,
        req: &Requester,
        inbox_id: &str,
    ) -> Result<InboxMessage, ControlError> {
        self.control_inbox_read(req, inbox_id).await
    }
    async fn inbox_ack(&self, req: &Requester, inbox_id: &str) -> Result<AckReceipt, ControlError> {
        self.control_inbox_ack(req, inbox_id).await
    }
    async fn watch(
        &self,
        req: &Requester,
        request: WatchRequest,
    ) -> Result<WatchResult, ControlError> {
        self.control_watch(req, request).await
    }
    async fn watch_cancel(
        &self,
        req: &Requester,
        watch_id: &str,
    ) -> Result<CancelWatchReceipt, ControlError> {
        self.control_watch_cancel(req, watch_id).await
    }
    async fn watch_list(
        &self,
        req: &Requester,
        filter: WatchFilter,
    ) -> Result<Value, ControlError> {
        self.control_watch_list(req, filter).await
    }
    async fn wait(
        &self,
        req: &Requester,
        wait: WaitRequest,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<WaitResult, ControlError> {
        self.control_wait(req, wait, cancel).await
    }
    async fn ask(
        &self,
        req: &Requester,
        target: &TargetSpec,
        msg: OutgoingMessage,
        timeout_ms: Option<u64>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<AskResult, ControlError> {
        self.control_ask(req, target, msg, timeout_ms, cancel).await
    }
}

#[cfg(test)]
mod tests;
