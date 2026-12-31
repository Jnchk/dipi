use dipi_ai::ContentBlock;
use dipi_session_api::SessionControl;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct ToolContext {
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub session_file: Option<PathBuf>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
    pub shell_path: Option<String>,
    pub shell_command_prefix: Option<String>,
    pub model_supports_images: bool,
    pub session_control: Option<Arc<dyn SessionControl>>,
    pub origin_chain: Vec<String>,
    pub origin_depth: u32,
    pub callback_hops: u32,
    pub active_request_id: Option<String>,
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolResult {
    pub content: Vec<ContentBlock>,
    pub details: Option<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
}

impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::text(text)],
            ..Default::default()
        }
    }
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::text(text)],
            is_error: true,
            ..Default::default()
        }
    }
}

pub type UpdateCallback = Arc<dyn Fn(ToolResult) + Send + Sync>;
