use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use dipi_ai::CancelToken;
use serde_json::{Value, json};

/// Model-facing tool for fetching a rendered MCP prompt from a connected server.
/// Execution is handled by `AgentSession`, which validates arguments and calls
/// the MCP manager.
pub struct McpGetPromptTool;

#[async_trait]
impl crate::Tool for McpGetPromptTool {
    fn name(&self) -> &str {
        "mcp_get_prompt"
    }
    fn label(&self) -> &str {
        "MCP prompt"
    }
    fn description(&self) -> &str {
        "Fetch and render an MCP prompt exposed by a connected MCP server. Use this when the task matches an available MCP prompt; pass the server name, prompt name, and string arguments."
    }
    fn prompt_snippet(&self) -> &str {
        "Fetch a rendered prompt from an MCP server"
    }
    fn guidelines(&self) -> Vec<String> {
        vec![
            "Use mcp_get_prompt only with prompt server/name entries listed in the MCP prompt catalog; pass only declared arguments."
                .into(),
        ]
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "server": {"type": "string", "description": "MCP server name"},
                "name": {"type": "string", "description": "MCP prompt name"},
                "arguments": {
                    "type": "object",
                    "description": "Optional MCP prompt arguments; values are strings",
                    "additionalProperties": {"type": "string"}
                }
            },
            "required": ["server", "name"]
        })
    }
    async fn execute(
        &self,
        _args: Value,
        _ctx: &ToolContext,
        _cancel: CancelToken,
        _on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        Err("mcp_get_prompt is handled by the agent session".into())
    }
}
