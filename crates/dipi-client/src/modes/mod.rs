use crate::presentation::attachments::LoadedAttachment;
use dipi_ai::types::{AssistantMessage, ContentBlock, StopReason};
use dipi_core::agent::{AgentSession, EventBus, StreamingBehavior};
use dipi_core::events::SessionEvent;
use serde_json::{Map, Value, json};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod json;
mod print;
mod response;
mod rpc;
mod rpc_dispatch;
mod workspace;

pub use json::run_json_mode;
pub use print::{
    PromptPlan, build_prompt_plan, process_file_args, read_piped_stdin, run_print_mode,
    stdin_is_tty, stdout_is_tty, write_json_line,
};
pub use response::{response_error, response_success};
pub use rpc::run_rpc_mode;
pub use rpc_dispatch::dispatch_command;
pub use workspace::{
    list_workspace_dir, read_attachment_payload, read_workspace_file, search_workspace_files,
    session_list_values,
};
