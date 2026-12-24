use crate::ToolContext;
use crate::types::{ToolResult, UpdateCallback};
use async_trait::async_trait;
use dipi_ai::CancelToken;
use serde_json::{Value, json};

pub struct CdTool;

#[async_trait]
impl crate::Tool for CdTool {
    fn name(&self) -> &str {
        "cd"
    }
    fn label(&self) -> &str {
        "cd"
    }
    fn description(&self) -> &str {
        "Change the current session working directory. Use this when the user asks to switch workspace, cd into a directory, or change the working directory. Accepts absolute paths, paths relative to the current working directory, or ~/ paths."
    }
    fn prompt_snippet(&self) -> &str {
        "Change the session working directory (workspace folder)"
    }
    fn guidelines(&self) -> Vec<String> {
        vec![
            "Use cd when the user asks to change the working directory/workspace; subsequent tools run in the new directory.".into(),
        ]
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Directory path to switch to (absolute, relative to current cwd, or ~/)"
                }
            },
            "required": ["path"]
        })
    }
    async fn execute(
        &self,
        _args: Value,
        _ctx: &ToolContext,
        _cancel: CancelToken,
        _on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        Err("cd is handled by the agent session".into())
    }
}
