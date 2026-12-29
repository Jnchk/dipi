pub mod client;
pub mod config;
pub mod manager;
pub mod naming;

pub use client::{
    CallToolResult, LATEST_PROTOCOL_VERSION, MAX_MCP_OUTPUT_BYTES, McpClient, McpPrompt,
    McpPromptArgument, McpPromptMessage, McpPromptResult, McpTool, RpcFailure, ServerInfo,
    call_result_to_content, prompt_result_parts, prompt_result_to_content,
};
pub use config::{
    LoadedMcpConfig, McpServerConfig, ResolvedServer, ResolvedTransport, load_mcp_config,
    resolve_config_value, resolve_servers, validate_server,
};
pub use manager::{
    McpManager, McpServerStatus, McpToolBinding, effective_tool_exposure, normalize_input_schema,
    parse_prompt_arguments,
};
pub use naming::{create_mcp_tool_name, mcp_namespace, mcp_server_summary};
