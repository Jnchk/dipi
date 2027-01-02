pub mod catalog;
pub mod context;
pub mod export;
pub mod paths;
pub mod store;
pub mod types;

pub use catalog::{
    default_session_title, find_most_recent_session, list_session_files, list_sessions_in_dir,
    parse_session_info, resolve_session_path, resolve_session_path_unique,
    validate_session_file_path,
};
pub use context::{
    estimate_tokens_message_value, normalize_message_value, parse_agent_message_value,
    project_entry_messages,
};
pub use export::export_session_html;
pub use paths::{assert_valid_session_id, default_session_dir, now_iso};
pub use store::{SessionManager, load_raw_entries, migrate_entries_to_current};
pub use types::{
    CURRENT_SESSION_VERSION, SessionContext, SessionEntry, SessionHeader, SessionInfo,
};

#[cfg(test)]
mod tests;
