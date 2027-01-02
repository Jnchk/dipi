use crate::app::{PromptDraftBackup, TuiApp};
use crate::events::TuiMsg;
use crate::model::{PromptDelivery, QuestionAction, prompt_delivery_for, prompt_request_payload};
use crate::render::pad_display;
use crate::runtime::spawn_backend_rpc;
use crate::sessions::{
    SessionChoice, session_choice_key, session_display_title, session_matches_filter,
};
use crate::theme::{ATTACHMENT_PREVIEW_STYLE, COPIED_NOTICE, MAX_PENDING_PROMPTS, RESET};
use crate::transcript::{ContextUsage, Entry};
use dipi_client::presentation::attachments::LoadedAttachment;
use dipi_client::presentation::attachments::PendingImage;
use dipi_client::presentation::attachments::PendingTextFile;
use dipi_client::presentation::attachments::load_attachment;
use dipi_client::presentation::attachments::parse_attach_path;
use dipi_client::presentation::session_text::display_cwd;
use dipi_client::presentation::session_text::format_file_size;
use dipi_client::presentation::session_text::sanitize_control_chars;
use dipi_client::presentation::session_text::truncate_chars;
use dipi_client::presentation::session_text::wrap_text;
use dipi_core::agent::CompactionStatus;
use serde_json::Value;
use serde_json::json;
use std::path::Path;
use std::path::PathBuf;

mod attachments;
mod background;
mod prompt;
mod results;
mod slash;
