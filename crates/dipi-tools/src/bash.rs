use crate::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, format_size, truncate_tail};
use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use dipi_ai::CancelToken;
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

fn json_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {"type": "string", "description": "Shell command to execute"},
            "timeout": {"type": "number", "description": "Timeout in seconds (optional, no default timeout)"}
        },
        "required": ["command"]
    })
}

#[cfg(windows)]
fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn shell_invocation(shell: &str, command: &str) -> (String, Vec<String>) {
    let lower = std::path::Path::new(shell)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(shell)
        .to_ascii_lowercase();
    if lower.contains("powershell") || lower == "pwsh" || lower == "pwsh.exe" {
        (
            shell.to_string(),
            vec!["-NoProfile".into(), "-Command".into(), command.to_string()],
        )
    } else if lower == "cmd" || lower == "cmd.exe" {
        (shell.to_string(), vec!["/C".into(), command.to_string()])
    } else {
        (shell.to_string(), vec!["-c".into(), command.to_string()])
    }
}

fn resolve_default_shell() -> String {
    #[cfg(not(windows))]
    {
        if std::path::Path::new("/bin/bash").exists() {
            "/bin/bash".into()
        } else {
            "sh".into()
        }
    }
    #[cfg(windows)]
    {
        if let Some(bash) = find_in_path("bash.exe") {
            return bash.to_string_lossy().into_owned();
        }
        if let Some(pwsh) = find_in_path("pwsh.exe") {
            return pwsh.to_string_lossy().into_owned();
        }
        if let Some(ps) = find_in_path("powershell.exe") {
            return ps.to_string_lossy().into_owned();
        }
        if let Some(root) = std::env::var_os("SystemRoot") {
            let candidate = std::path::Path::new(&root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe");
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
        if let Some(comspec) = std::env::var_os("COMSPEC").filter(|v| !v.is_empty()) {
            return comspec.to_string_lossy().into_owned();
        }
        "cmd.exe".into()
    }
}

#[cfg(windows)]
fn resolve_powershell() -> String {
    if let Some(pwsh) = find_in_path("pwsh.exe") {
        return pwsh.to_string_lossy().into_owned();
    }
    if let Some(ps) = find_in_path("powershell.exe") {
        return ps.to_string_lossy().into_owned();
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        let candidate = std::path::Path::new(&root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "powershell.exe".into()
}

fn resolve_configured_shell(raw: &str) -> Option<String> {
    if std::path::Path::new(raw).exists() {
        return Some(raw.to_string());
    }
    #[cfg(windows)]
    {
        if let Some(found) = find_in_path(raw) {
            return Some(found.to_string_lossy().into_owned());
        }
    }
    None
}

pub struct BashTool;

#[async_trait]
impl crate::Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }
    fn label(&self) -> &str {
        "bash"
    }
    fn description(&self) -> &str {
        "Execute a bash command in the current working directory. Returns stdout and stderr. Output is truncated to last 2000 lines or 50KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds."
    }
    fn prompt_snippet(&self) -> &str {
        "Execute bash commands (ls, grep, find, etc.)"
    }
    fn guidelines(&self) -> Vec<String> {
        vec![
            "You can inspect PI_* environment variables for current model and session details."
                .into(),
        ]
    }
    fn parameters(&self) -> Value {
        json_schema()
    }
    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancelToken,
        on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Validation failed: command is required".to_string())?;
        let timeout_secs = args.get("timeout").and_then(|v| v.as_f64());
        if let Some(t) = timeout_secs
            && (!t.is_finite() || t <= 0.0)
        {
            return Err("Invalid timeout: must be a finite number of seconds".into());
        }
        if let Some(t) = timeout_secs
            && t * 1000.0 > 2_147_483_647.0
        {
            return Err("Invalid timeout: maximum is 2147483.647 seconds".into());
        }
        if cancel.is_cancelled() {
            return Err("aborted".into());
        }
        let cwd = if ctx.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| ".".into())
        } else {
            ctx.cwd.clone()
        };
        if !cwd.exists() {
            return Err(format!(
                "Working directory does not exist: {}\nCannot execute bash commands.",
                cwd.display()
            ));
        }
        let shell = ctx
            .shell_path
            .as_deref()
            .and_then(resolve_configured_shell)
            .unwrap_or_else(resolve_default_shell);
        let prefix = ctx.shell_command_prefix.as_deref().unwrap_or("");
        let resolved_command = if prefix.is_empty() {
            command.to_string()
        } else {
            format!("{prefix}\n{command}")
        };

        let (shell_exec, shell_args) = shell_invocation(&shell, &resolved_command);
        let mut cmd = Command::new(&shell_exec);
        cmd.args(&shell_args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        // Environment with session metadata.
        let mut env_map: std::collections::HashMap<String, String> = std::env::vars().collect();
        for key in [
            "PI_SESSION_ID",
            "PI_SESSION_FILE",
            "PI_PROVIDER",
            "PI_MODEL",
            "PI_REASONING_LEVEL",
        ] {
            env_map.remove(key);
        }
        if let Some(id) = &ctx.session_id {
            env_map.insert("PI_SESSION_ID".into(), id.clone());
        }
        if let Some(file) = &ctx.session_file {
            env_map.insert(
                "PI_SESSION_FILE".into(),
                file.to_string_lossy().into_owned(),
            );
        }
        if let Some(provider) = &ctx.provider {
            env_map.insert("PI_PROVIDER".into(), provider.clone());
        }
        if let Some(model) = &ctx.model {
            env_map.insert("PI_MODEL".into(), model.clone());
        }
        if let Some(level) = &ctx.thinking_level {
            env_map.insert("PI_REASONING_LEVEL".into(), level.clone());
        }
        cmd.env_clear();
        cmd.envs(env_map);

        let started = std::time::Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start shell: {e}"))?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let output = Arc::new(Mutex::new(Vec::<u8>::new()));
        let latest_result = Arc::new(Mutex::new(ToolResult::default()));

        let make_reader = |reader: Option<tokio::process::ChildStdout>,
                           output: Arc<Mutex<Vec<u8>>>,
                           on_update: Option<UpdateCallback>,
                           latest_result: Arc<Mutex<ToolResult>>| {
            async move {
                if let Some(mut r) = reader {
                    let mut buf = [0u8; 8192];
                    loop {
                        match r.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                {
                                    let mut out = output.lock().unwrap();
                                    if out.len() < 16 * 1024 * 1024 {
                                        out.extend_from_slice(&buf[..n]);
                                    }
                                }
                                if let Some(cb) = &on_update {
                                    let text = String::from_utf8_lossy(&output.lock().unwrap())
                                        .into_owned();
                                    let trunc = truncate_tail(&text, None, None);
                                    let result = ToolResult {
                                        content: vec![dipi_ai::ContentBlock::text(trunc.content)],
                                        ..Default::default()
                                    };
                                    *latest_result.lock().unwrap() = result.clone();
                                    cb(result);
                                }
                            }
                        }
                    }
                }
            }
        };
        let make_err_reader =
            |reader: Option<tokio::process::ChildStderr>,
             output: Arc<Mutex<Vec<u8>>>,
             on_update: Option<UpdateCallback>,
             latest_result: Arc<Mutex<ToolResult>>| {
                async move {
                    if let Some(mut r) = reader {
                        let mut buf = [0u8; 8192];
                        loop {
                            match r.read(&mut buf).await {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    {
                                        let mut out = output.lock().unwrap();
                                        if out.len() < 16 * 1024 * 1024 {
                                            out.extend_from_slice(&buf[..n]);
                                        }
                                    }
                                    if let Some(cb) = &on_update {
                                        let text = String::from_utf8_lossy(&output.lock().unwrap())
                                            .into_owned();
                                        let trunc = truncate_tail(&text, None, None);
                                        let result = ToolResult {
                                            content: vec![dipi_ai::ContentBlock::text(
                                                trunc.content,
                                            )],
                                            ..Default::default()
                                        };
                                        *latest_result.lock().unwrap() = result.clone();
                                        cb(result);
                                    }
                                }
                            }
                        }
                    }
                }
            };
        let out_handle = tokio::spawn(make_reader(
            stdout,
            output.clone(),
            on_update.clone(),
            latest_result.clone(),
        ));
        let err_handle = tokio::spawn(make_err_reader(
            stderr,
            output.clone(),
            on_update.clone(),
            latest_result.clone(),
        ));

        let deadline = timeout_secs
            .map(|s| tokio::time::Instant::now() + std::time::Duration::from_secs_f64(s));
        let mut timed_out = false;
        let mut aborted = false;
        enum WaitEvent {
            Done(std::io::Result<std::process::ExitStatus>),
            Timeout,
            Aborted,
        }
        let wait_event = {
            let cancel_fut = cancel.cancelled();
            futures_util::pin_mut!(cancel_fut);
            let wait_fut = async {
                match deadline {
                    Some(dl) => match tokio::time::timeout_at(dl, child.wait()).await {
                        Ok(res) => WaitEvent::Done(res),
                        Err(_) => WaitEvent::Timeout,
                    },
                    None => WaitEvent::Done(child.wait().await),
                }
            };
            futures_util::pin_mut!(wait_fut);
            match futures_util::future::select(wait_fut, cancel_fut).await {
                futures_util::future::Either::Left((event, _)) => event,
                futures_util::future::Either::Right((_, _)) => WaitEvent::Aborted,
            }
        };
        let status = match wait_event {
            WaitEvent::Done(Ok(status)) => status,
            WaitEvent::Done(Err(e)) => return Err(format!("Failed waiting for shell: {e}")),
            WaitEvent::Timeout => {
                timed_out = true;
                kill_group(pid);
                child
                    .wait()
                    .await
                    .map_err(|e| format!("Failed waiting for shell: {e}"))?
            }
            WaitEvent::Aborted => {
                aborted = true;
                kill_group(pid);
                child
                    .wait()
                    .await
                    .map_err(|e| format!("Failed waiting for shell: {e}"))?
            }
        };
        let _ = out_handle.await;
        let _ = err_handle.await;

        let raw = String::from_utf8_lossy(&output.lock().unwrap()).into_owned();
        let truncation = truncate_tail(&raw, Some(DEFAULT_MAX_LINES), Some(DEFAULT_MAX_BYTES));
        let mut full_output_path = None;
        let mut full_output_error = None;
        let mut output_text = truncation.content.clone();
        if truncation.truncated {
            let path = std::env::temp_dir().join(format!(
                "dipi-bash-{}-{}.log",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
            ));
            match std::fs::write(&path, raw.as_bytes()) {
                Ok(_) => full_output_path = Some(path.to_string_lossy().into_owned()),
                Err(e) => full_output_error = Some(e.to_string()),
            }
            let full_msg = match (&full_output_path, &full_output_error) {
                (Some(p), _) => format!("Full output: {p}"),
                (None, Some(e)) => format!("Could not save the full output: {e}"),
                _ => String::new(),
            };
            let start_line = truncation
                .total_lines
                .saturating_sub(truncation.output_lines)
                + 1;
            let end_line = truncation.total_lines;
            if truncation.last_line_partial {
                output_text.push_str(&format!(
                    "\n\n[Showing last {} of line {} (line is {}). {}]",
                    format_size(truncation.output_bytes),
                    start_line,
                    format_size(raw.lines().last().map(|l| l.len()).unwrap_or(0)),
                    full_msg
                ));
            } else if truncation.truncated_by.as_deref() == Some("lines") {
                output_text.push_str(&format!(
                    "\n\n[Showing lines {start_line}-{end_line} of {}. {full_msg}]",
                    truncation.total_lines
                ));
            } else {
                output_text.push_str(&format!(
                    "\n\n[Showing lines {start_line}-{end_line} of {} ({} limit). {full_msg}]",
                    truncation.total_lines,
                    format_size(DEFAULT_MAX_BYTES)
                ));
            }
        }
        let wall = started.elapsed().as_secs_f64();
        if aborted {
            output_text = append_status(&output_text, "Command aborted");
            return Err(output_text);
        }
        if timed_out {
            output_text = append_status(
                &output_text,
                &format!(
                    "Command timed out after {} seconds",
                    timeout_secs.unwrap_or(0.0)
                ),
            );
            return Err(output_text);
        }
        let exit_code = status.code().unwrap_or(1);
        let details = if truncation.truncated {
            let mut map = serde_json::Map::new();
            map.insert(
                "truncation".into(),
                serde_json::to_value(&truncation).unwrap_or(Value::Null),
            );
            if let Some(p) = &full_output_path {
                map.insert("fullOutputPath".into(), json!(p));
            }
            if let Some(e) = &full_output_error {
                map.insert("fullOutputError".into(), json!(e));
            }
            Some(Value::Object(map))
        } else {
            None
        };
        let structured = json!({
            "output": truncation.content,
            "truncated": truncation.truncated,
            "exit_code": exit_code,
            "wall_time_seconds": (wall * 10.0).round() / 10.0,
        });
        if exit_code != 0 {
            let text = append_status(
                &output_text,
                &format!("Command exited with code {exit_code}"),
            );
            Ok(ToolResult {
                content: vec![dipi_ai::ContentBlock::text(text)],
                details,
                structured_content: Some(structured),
                is_error: true,
                terminate: false,
            })
        } else {
            Ok(ToolResult {
                content: vec![dipi_ai::ContentBlock::text(if output_text.is_empty() {
                    "(no output)".into()
                } else {
                    output_text
                })],
                details,
                structured_content: Some(structured),
                is_error: false,
                terminate: false,
            })
        }
    }
}

fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = pid;
    }
}

fn append_status(text: &str, status: &str) -> String {
    if text.is_empty() {
        status.to_string()
    } else {
        format!("{text}\n\n{status}")
    }
}

pub struct PowerShellTool;

#[async_trait]
impl crate::Tool for PowerShellTool {
    fn name(&self) -> &str {
        "powershell"
    }
    fn label(&self) -> &str {
        "powershell"
    }
    fn description(&self) -> &str {
        "Execute a PowerShell command in the current working directory. Returns stdout and stderr."
    }
    fn prompt_snippet(&self) -> &str {
        "Execute PowerShell commands"
    }
    fn parameters(&self) -> Value {
        json_schema()
    }
    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancelToken,
        on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        #[cfg(windows)]
        {
            let mut shell_ctx = ctx.clone();
            shell_ctx.shell_path = Some(resolve_powershell());
            shell_ctx.shell_command_prefix = None;
            BashTool.execute(args, &shell_ctx, cancel, on_update).await
        }
        #[cfg(not(windows))]
        {
            let _ = (args, ctx, cancel, on_update);
            Err("The powershell tool is only available on Windows.".into())
        }
    }
}

#[cfg(test)]
mod shell_tests {
    use super::*;

    #[test]
    fn shell_invocation_flags_follow_shell_flavor() {
        assert_eq!(
            shell_invocation("/bin/bash", "echo hi").1,
            vec!["-c".to_string(), "echo hi".to_string()]
        );
        assert_eq!(
            shell_invocation("powershell.exe", "Write-Output hi").1,
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Write-Output hi".to_string()
            ]
        );
        assert_eq!(
            shell_invocation("cmd.exe", "echo hi").1,
            vec!["/C".to_string(), "echo hi".to_string()]
        );
    }
}
