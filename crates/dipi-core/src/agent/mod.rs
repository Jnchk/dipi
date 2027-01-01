use crate::compaction::{
    CompactionResult, finalize_compaction, generate_summary, prepare_compaction,
    should_auto_compact,
};
use crate::config::{AppPaths, Settings};
use crate::context::{ResourceLoader, SystemPromptInput, build_system_prompt};
use crate::events::{SessionEvent, tool_result_to_event_json};
use crate::extensions::ExtensionHost;
use crate::messages::{convert_to_llm, user_message_from_prompt};
use crate::model_registry::ModelRegistry;
use crate::tools_registry::{ToolRegistry, ToolSelection, resolve_tool_selection};
use dipi_ai::api::{EventSink, StreamRequest, stream_model};
use dipi_ai::types::{
    AgentMessage, AssistantMessage, AssistantStreamEvent, BashExecutionMessage, ContentBlock,
    Model, StopReason, SystemMessage, ThinkingLevel, ToolDefinition, now_ms,
};
use dipi_mcp::{
    McpManager, McpPromptResult, parse_prompt_arguments, prompt_result_parts,
    prompt_result_to_content,
};
use dipi_session::{SessionManager, export_session_html};
use dipi_tools::{ToolContext, ToolResult, UpdateCallback};
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use tokio::sync::{Mutex, Notify, RwLock, mpsc};

mod compaction;
mod queue;
mod run;
mod state;
mod tools;
mod types;
mod view;

pub use state::AgentSession;
pub use types::*;

#[cfg(test)]
mod tests;
