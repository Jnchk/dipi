pub mod ask;
pub mod bash;
pub mod cd;
pub mod edit;
pub mod glob;
pub mod mcp_prompt;
pub mod read;
pub mod search;
pub mod session;
pub mod truncate;
pub mod types;
pub mod write;

use async_trait::async_trait;
pub use types::{ToolContext, ToolResult, UpdateCallback};

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn label(&self) -> &str;
    fn description(&self) -> &str;
    fn prompt_snippet(&self) -> &str;
    fn guidelines(&self) -> Vec<String> {
        Vec::new()
    }
    fn parameters(&self) -> serde_json::Value;
    /// Compatibility shim applied to raw arguments before schema validation.
    fn prepare_arguments(&self, args: serde_json::Value) -> serde_json::Value {
        args
    }
    async fn execute(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
        cancel: dipi_ai::CancelToken,
        on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String>;
}

pub fn all_builtin_tools() -> Vec<Box<dyn Tool>> {
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(read::ReadTool),
        Box::new(bash::BashTool),
        Box::new(bash::PowerShellTool),
        Box::new(edit::EditTool),
        Box::new(write::WriteTool),
        Box::new(search::GrepTool),
        Box::new(search::FindTool),
        Box::new(search::LsTool),
        Box::new(cd::CdTool),
        Box::new(ask::AskUserTool),
        Box::new(mcp_prompt::McpGetPromptTool),
    ];
    for name in session::SESSION_TOOL_NAMES {
        tools.push(Box::new(session::SessionTool::new(name)));
    }
    tools
}

pub fn validate_required_object(args: &serde_json::Value) -> Result<(), String> {
    if !args.is_object() {
        return Err("Validation failed: expected arguments to be an object".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::truncate::*;
    use crate::types::ToolContext;
    use serde_json::json;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dipi-tools-test-{name}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn truncation_matches_limits() {
        let text = (1..=3000)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let head = truncate_head(&text, None, None);
        assert!(head.truncated);
        assert_eq!(head.output_lines, 2000);
        assert_eq!(head.truncated_by.as_deref(), Some("lines"));
        let tail = truncate_tail(&text, None, None);
        assert!(tail.truncated);
        assert!(tail.content.starts_with("line 1001"));
        let partial = truncate_tail("abcdefghij", Some(10), Some(5));
        assert_eq!(partial.content, "fghij");
        assert!(partial.last_line_partial);
        assert_eq!(partial.output_bytes, 5);
        let (line, truncated) = truncate_line(&"a".repeat(600), None);
        assert!(truncated);
        assert!(line.ends_with("... [truncated]"));
    }

    #[test]
    fn tail_truncation_preserves_order_for_large_inputs() {
        let text = (1..=5000)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = truncate_tail(&text, None, None);
        assert!(tail.truncated);
        assert_eq!(tail.output_lines, 2000);
        assert!(
            tail.content.starts_with("line 3001\nline 3002"),
            "{}",
            &tail.content[..40]
        );
        assert!(tail.content.ends_with("line 5000"));
    }

    #[test]
    fn read_write_edit_roundtrip() {
        run_async(async {
            let dir = temp_dir("rw");
            let ctx = ToolContext {
                cwd: dir.clone(),
                ..Default::default()
            };
            let write_tool = write::WriteTool;
            let r = write_tool
                .execute(
                    json!({"path": "a.txt", "content": "hello\nworld\n"}),
                    &ctx,
                    dipi_ai::CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            assert!(
                r.content[0]
                    .as_text()
                    .unwrap()
                    .contains("Successfully wrote")
            );
            let read_tool = read::ReadTool;
            let r = read_tool
                .execute(
                    json!({"path": "a.txt"}),
                    &ctx,
                    dipi_ai::CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(r.content[0].as_text().unwrap(), "hello\nworld\n");
            let edit_tool = edit::EditTool;
            let r = edit_tool
                .execute(
                    json!({"path": "a.txt", "edits": [{"oldText": "world", "newText": "dipi"}]}),
                    &ctx,
                    dipi_ai::CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            assert!(
                r.content[0]
                    .as_text()
                    .unwrap()
                    .contains("Successfully replaced")
            );
            assert_eq!(
                std::fs::read_to_string(dir.join("a.txt")).unwrap(),
                "hello\ndipi\n"
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[test]
    fn bash_captures_output_and_errors() {
        run_async(async {
            let dir = temp_dir("bash");
            let ctx = ToolContext {
                cwd: dir.clone(),
                ..Default::default()
            };
            #[cfg(windows)]
            let ctx = ToolContext {
                shell_path: Some("powershell.exe".into()),
                ..ctx
            };
            let tool = bash::BashTool;
            #[cfg(not(windows))]
            let cmd = "echo out; echo err >&2";
            #[cfg(windows)]
            let cmd = "Write-Output out; [Console]::Error.WriteLine('err')";
            let r = tool
                .execute(
                    json!({"command": cmd}),
                    &ctx,
                    dipi_ai::CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            let text = r.content[0].as_text().unwrap();
            assert!(text.contains("out"));
            assert!(text.contains("err"));
            assert!(!r.is_error);
            let r = tool
                .execute(
                    json!({"command": "exit 3"}),
                    &ctx,
                    dipi_ai::CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            assert!(r.is_error);
            assert!(
                r.content[0]
                    .as_text()
                    .unwrap()
                    .contains("Command exited with code 3")
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[test]
    fn grep_find_ls_basics() {
        run_async(async {
            let dir = temp_dir("search");
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("src/lib.rs"), "fn alpha() {}\nfn beta() {}\n").unwrap();
            std::fs::write(dir.join("README.md"), "alpha docs\n").unwrap();
            let ctx = ToolContext {
                cwd: dir.clone(),
                ..Default::default()
            };
            let r = search::GrepTool
                .execute(
                    json!({"pattern": "alpha"}),
                    &ctx,
                    dipi_ai::CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            let text = r.content[0].as_text().unwrap();
            assert!(text.contains("src/lib.rs:1: fn alpha"));
            assert!(text.contains("README.md:1: alpha docs"));
            let r = search::FindTool
                .execute(
                    json!({"pattern": "*.rs"}),
                    &ctx,
                    dipi_ai::CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(r.content[0].as_text().unwrap(), "src/lib.rs");
            let r = search::LsTool
                .execute(json!({}), &ctx, dipi_ai::CancelToken::new(), None)
                .await
                .unwrap();
            assert_eq!(r.content[0].as_text().unwrap(), "README.md\nsrc/");
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    fn run_async<F: std::future::Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(fut)
    }
}
