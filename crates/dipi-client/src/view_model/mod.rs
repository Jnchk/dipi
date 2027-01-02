//! Pure semantic session view model shared by serve (authoritative store) and
//! TUI/GUI frontends (local projection). Snapshot + revisioned patch sync.

use dipi_ai::types::{AgentMessage, ContentBlock, MessageContent};
use dipi_core::agent::{CompactionStatus, LiveState};
use dipi_core::events::SessionEvent;
use serde_json::Value;

mod events;
mod patch;
mod reducer;
mod snapshot;
mod types;

pub(crate) use events::user_client_op_id;
pub use events::{
    event_result_text, message_to_view_item, meta_from_state, model_fingerprint, tool_preview_json,
};
pub use types::{
    PatchError, SessionPatch, SessionSnapshot, SessionViewModel, VIEW_PROTOCOL_VERSION, ViewEffect,
    ViewItem, ViewItemKind, ViewMeta, ViewOp, ViewQuestion,
};

#[cfg(test)]
mod tests;
