use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use dipi_ai::{CancelToken, ContentBlock};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn resolve_to_cwd(path: &str, cwd: &Path) -> PathBuf {
    let expanded = dipi_ai::util::expand_tilde(Path::new(path));
    if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    }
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
        let abs = dipi_ai::util::resolve_symlink_write_target(&resolve_to_cwd(path, &cwd))
            .map_err(|e| format!("Failed to resolve {}: {e}", path))?;
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
        }
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        dipi_ai::util::write_file_atomic(&abs, content.as_bytes())
            .map_err(|e| format!("Failed to write {}: {e}", abs.display()))?;
        Ok(ToolResult {
            content: vec![ContentBlock::text(format!("Successfully wrote to {path}"))],
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod symlink_tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    #[cfg(unix)]
    #[tokio::test]
    async fn write_updates_symlink_target_without_replacing_link() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!(
            "dipi-write-symlink-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("shared.txt");
        std::fs::write(&target, "old").unwrap();
        let link = dir.join("link.txt");
        symlink("shared.txt", &link).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        WriteTool
            .execute(
                json!({"path": "link.txt", "content": "new"}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
