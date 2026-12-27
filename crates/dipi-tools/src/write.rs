use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use dipi_ai::{CancelToken, ContentBlock};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(profile));
        }
        let drive = std::env::var_os("HOMEDRIVE");
        let path = std::env::var_os("HOMEPATH");
        if let (Some(drive), Some(path)) = (drive, path) {
            let mut p = PathBuf::from(drive);
            p.push(path);
            return Some(p);
        }
    }
    None
}

pub fn resolve_to_cwd(path: &str, cwd: &Path) -> PathBuf {
    if path == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    let p = PathBuf::from(path);
    if p.is_absolute() { p } else { cwd.join(p) }
}

pub struct WriteTool;

#[async_trait]
impl crate::Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }
    fn label(&self) -> &str {
        "write"
    }
    fn description(&self) -> &str {
        "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories."
    }
    fn prompt_snippet(&self) -> &str {
        "Create or overwrite files"
    }
    fn guidelines(&self) -> Vec<String> {
        vec!["Use write only for new files or complete rewrites.".into()]
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the file to write (relative or absolute)"},
                "content": {"type": "string", "description": "Content to write to the file"}
            },
            "required": ["path", "content"]
        })
    }
    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancelToken,
        _on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Validation failed: path is required".to_string())?;
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Validation failed: content is required".to_string())?;
        let cwd = if ctx.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| ".".into())
        } else {
            ctx.cwd.clone()
        };
        let abs = resolve_to_cwd(path, &cwd);
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
        }
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        std::fs::write(&abs, content.as_bytes())
            .map_err(|e| format!("Failed to write {}: {e}", abs.display()))?;
        Ok(ToolResult {
            content: vec![ContentBlock::text(format!("Successfully wrote to {path}"))],
            ..Default::default()
        })
    }
}
