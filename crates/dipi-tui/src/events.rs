use crate::input::Key;
use dipi_client::backend::SessionBackend;
use dipi_client::presentation::attachments::LoadedAttachment;
use dipi_core::events::SessionEvent;
use serde_json::Value;

#[allow(clippy::large_enum_variant)]
pub(crate) enum TuiMsg {
    Key(Key),
    Event {
        session_id: Option<String>,
        event: SessionEvent,
    },
    View(dipi_client::backend::ViewFrame),
    Rpc {
        tag: String,
        result: Result<Value, String>,
    },
    Reconnected(Result<SessionBackend, String>),
    AttachLoaded {
        path: String,
        session_key: String,
        result: Result<LoadedAttachment, String>,
    },
    ConnectionClosed(String),
}

pub(crate) fn session_event_matches(
    current_session_id: &str,
    event_session_id: Option<&str>,
) -> bool {
    match event_session_id {
        None => true,
        Some(event_id) => current_session_id.is_empty() || current_session_id == event_id,
    }
}
