//! Extension boundary (TypeScript extension API and extension host are explicitly out of scope).
//! These traits reserve a clean insertion point for a future subprocess/JSON-RPC plugin host
//! without coupling extension logic into the agent loop.

use async_trait::async_trait;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct ToolCallHookContext {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ToolCallHookResult {
    pub block: bool,
    pub reason: Option<String>,
    pub terminate: bool,
}

#[derive(Debug, Clone)]
pub struct ToolResultHookContext {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args: Value,
    pub result: Value,
    pub is_error: bool,
}

#[async_trait]
pub trait ExtensionHost: Send + Sync {
    /// Called before a tool executes; return `block=true` to reject.
    async fn before_tool_call(&self, _ctx: &ToolCallHookContext) -> Option<ToolCallHookResult> {
        None
    }
    async fn after_tool_call(&self, _ctx: &ToolResultHookContext) -> Option<Value> {
        None
    }
    /// Extension-provided tools/commands declarations (future manifest integration).
    fn registered_tools(&self) -> Vec<Value> {
        Vec::new()
    }
}

/// No-op host used until extensions are implemented.
pub struct NoopExtensionHost;

impl ExtensionHost for NoopExtensionHost {}
