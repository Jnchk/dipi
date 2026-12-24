use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use dipi_ai::CancelToken;
use serde_json::{Value, json};

/// Model-facing tool definition for asking the user a clarifying question.
/// Execution is special-cased by `AgentSession`, which emits `QuestionAsked`,
/// waits for the TUI/Web UI answer via RPC, and returns the answer as tool output.
pub struct AskUserTool;

#[async_trait]
impl crate::Tool for AskUserTool {
    fn name(&self) -> &str {
        "ask_user"
    }
    fn label(&self) -> &str {
        "ask user"
    }
    fn description(&self) -> &str {
        "Ask the user a clarifying question or request confirmation before proceeding. Provide concise options when useful; the UI always appends an option for the user to type a custom answer."
    }
    fn prompt_snippet(&self) -> &str {
        "Ask the user a question when confirmation or missing information is needed"
    }
    fn guidelines(&self) -> Vec<String> {
        vec![
            "Use ask_user when you need the user to choose between alternatives or confirm an important direction; do not guess when the answer changes the work."
                .into(),
            "Provide 2-4 concise options when possible; the user can always type a custom answer."
                .into(),
        ]
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "question": {
                    "type": "string",
                    "description": "The question to show the user"
                },
                "options": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional selectable answer choices (a custom free-text choice is always available)"
                }
            },
            "required": ["question"]
        })
    }
    async fn execute(
        &self,
        _args: Value,
        _ctx: &ToolContext,
        _cancel: CancelToken,
        _on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        Err("ask_user is handled by the agent session interaction loop".into())
    }
}
