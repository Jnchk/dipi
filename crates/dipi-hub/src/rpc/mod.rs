use crate::broadcaster::ViewSink;
use crate::hub::{Hub, SessionEntry, parse_aggregate_targets};
use dipi_client::cli::CliArgs;
use dipi_client::modes;
use dipi_session_api::{
    AbortScope, AggregateMode, ControlError, InboxFilter, ListFilter, MessagePage, NotifyMode,
    OnTargetError, OutgoingMessage, QueueAction, RequestSpec, RequestStatusQuery, Requester,
    SendMode, SessionControl, TargetSpec, WaitRequest, WatchFilter, WatchRequest,
};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;

pub use params::RpcLaunchContext;

mod control;
mod params;

use params::{as_str, response_error};
mod session;
mod workspace;

pub async fn dispatch_rpc(
    hub: &Arc<Hub>,
    requester: &Requester,
    launch: &RpcLaunchContext,
    value: Value,
) -> Value {
    dispatch_rpc_with_cancel(hub, requester, launch, value, None).await
}

pub async fn dispatch_rpc_with_cancel(
    hub: &Arc<Hub>,
    requester: &Requester,
    launch: &RpcLaunchContext,
    value: Value,
    cancel: Option<dipi_ai::CancelToken>,
) -> Value {
    let id = value.get("id").cloned();
    let command = match as_str(&value, "type") {
        Some(command) => command.to_string(),
        None => {
            return response_error(
                id,
                "parse",
                Some("invalid_argument"),
                "Missing command type",
            );
        }
    };
    match command.as_str() {
        "session_list"
        | "session_resolve"
        | "session_create"
        | "session_open"
        | "session_delete"
        | "session_rename"
        | "session_set_workspace_name"
        | "session_set_cwd"
        | "session_inspect"
        | "session_messages"
        | "session_send"
        | "session_abort"
        | "session_queue"
        | "session_compact"
        | "session_answer_question"
        | "session_models"
        | "session_set_model"
        | "session_cycle_model"
        | "session_thinking_levels"
        | "session_set_thinking"
        | "session_cycle_thinking"
        | "session_set_auto_compaction"
        | "session_set_auto_retry"
        | "session_set_steering_mode"
        | "session_set_follow_up_mode"
        | "session_commands"
        | "session_skills"
        | "session_mcp"
        | "session_mcp_prompt"
        | "session_reload_resources"
        | "session_bash"
        | "session_stats"
        | "session_entries"
        | "session_tree"
        | "session_fork_messages"
        | "session_last_assistant_text"
        | "session_export_html" => {
            session::handle(hub, requester, launch, id, command, value, cancel.as_ref()).await
        }
        "session_list_files"
        | "session_search_files"
        | "session_read_file"
        | "session_read_attachment" => {
            workspace::handle(hub, requester, launch, id, command, value).await
        }
        "session_watch"
        | "session_watch_cancel"
        | "session_watch_list"
        | "session_wait"
        | "session_request"
        | "session_reply"
        | "session_request_status"
        | "session_request_cancel"
        | "session_inbox_list"
        | "session_inbox_read"
        | "session_inbox_ack"
        | "session_ask" => {
            control::handle(hub, requester, launch, id, command, value, cancel.as_ref()).await
        }
        other => response_error(
            id,
            &command,
            Some("invalid_argument"),
            format!("Unknown command: {other}"),
        ),
    }
}

pub async fn resolve_view_entry(
    hub: &Arc<Hub>,
    session_id: &str,
) -> Result<(Arc<SessionEntry>, Value), ControlError> {
    hub.resolve_live(session_id)
        .await
        .ok_or_else(|| ControlError::not_live(session_id))
}

/// Expose view subscription for custom hubs using a generic sink.
pub fn subscribe_entry(hub: &Arc<Hub>, entry: &Arc<SessionEntry>, sink: Arc<dyn ViewSink>) -> u64 {
    hub.subscribe_broadcaster(entry, sink)
}

#[cfg(test)]
mod tests;
