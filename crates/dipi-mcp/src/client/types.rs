use super::*;

pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
pub const MAX_MCP_OUTPUT_BYTES: usize = 20 * 1024;
pub(crate) const MAX_STDIO_LINE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpTool {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Value,
    #[serde(rename = "outputSchema", default)]
    pub output_schema: Option<Value>,
    #[serde(default)]
    pub annotations: Option<Value>,
    #[serde(default)]
    pub execution: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpPromptArgument {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpPrompt {
    #[serde(default)]
    pub server: String,
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub arguments: Vec<McpPromptArgument>,
}

#[derive(Debug, Clone)]
pub struct McpPromptMessage {
    pub role: String,
    pub content: Value,
}

#[derive(Debug, Clone)]
pub struct McpPromptResult {
    pub description: Option<String>,
    pub messages: Vec<McpPromptMessage>,
}

#[derive(Debug, Clone, Default)]
pub struct CallToolResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
    pub raw: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub title: Option<String>,
    pub protocol_version: String,
    pub capabilities: Value,
    pub instructions: Option<String>,
}

#[derive(Debug, Clone)]
pub enum RpcFailure {
    Server {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    Transport(String),
    Timeout,
    Closed(String),
    Cancelled,
}

impl std::fmt::Display for RpcFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            RpcFailure::Server { code, message, .. } => format!("MCP error {code}: {message}"),
            RpcFailure::Transport(m) => m.clone(),
            RpcFailure::Timeout => "MCP request timed out".to_string(),
            RpcFailure::Closed(m) => m.clone(),
            RpcFailure::Cancelled => "Operation aborted".to_string(),
        };
        write!(f, "{}", dipi_ai::redact::redact_sensitive(&text))
    }
}
impl std::error::Error for RpcFailure {}

pub(crate) type PendingMap =
    Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcFailure>>>>>;
