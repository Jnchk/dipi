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

const PREVIEW_TAIL_SLACK_BYTES: usize = 16 * 1024;
const TAIL_KEEP_BYTES: usize = DEFAULT_MAX_BYTES * 2 + PREVIEW_TAIL_SLACK_BYTES;
const MAX_LIVE_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;
const LIVE_OUTPUT_LIMIT_MARKER: &[u8] = b"\n[dipi: output truncated at 64 MiB limit]\n";

const RECENT_LINE_CAP: usize = 4096;

#[derive(Default)]
struct CaptureState {
    tail: Vec<u8>,
    total_bytes: u64,
    newline_count: u64,
    current_line_bytes: usize,
    ends_with_newline: bool,
    recent_line_lengths: std::collections::VecDeque<usize>,
}

impl CaptureState {
    fn push_chunk(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(chunk.len() as u64);
        for &b in chunk {
            if b == b'\n' {
                self.newline_count = self.newline_count.saturating_add(1);
                self.recent_line_lengths.push_back(self.current_line_bytes);
                if self.recent_line_lengths.len() > RECENT_LINE_CAP {
                    self.recent_line_lengths.pop_front();
                }
                self.current_line_bytes = 0;
            } else {
                self.current_line_bytes = self.current_line_bytes.saturating_add(1);
            }
        }
        self.ends_with_newline = chunk.last() == Some(&b'\n');
        self.tail.extend_from_slice(chunk);
        if self.tail.len() > TAIL_KEEP_BYTES {
            let excess = self.tail.len() - TAIL_KEEP_BYTES;
            self.tail.drain(..excess);
        }
    }

    fn total_lines(&self) -> usize {
        if self.total_bytes == 0 {
            0
        } else if self.ends_with_newline {
            self.newline_count as usize
        } else {
            self.newline_count as usize + 1
        }
    }
}

fn line_length_from_end(
    recent_lengths: &[usize],
    current_line_bytes: usize,
    ends_with_newline: bool,
    lines_after: usize,
) -> Option<usize> {
    if ends_with_newline {
        let len = recent_lengths.len();
        if lines_after < len {
            Some(recent_lengths[len - 1 - lines_after])
        } else {
            None
        }
    } else if lines_after == 0 {
        Some(current_line_bytes)
    } else {
        let len = recent_lengths.len();
        let idx = lines_after - 1;
        if idx < len {
            Some(recent_lengths[len - 1 - idx])
        } else {
            None
        }
    }
}

struct CaptureSink {
    capture: CaptureState,
    writer: Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
    written: u64,
    limit_reached: bool,
    dirty: bool,
}

impl CaptureSink {
    fn push_chunk(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        self.capture.push_chunk(chunk);
        self.dirty = true;
        let Some(writer) = self.writer.as_ref() else {
            return;
        };
        if self.limit_reached {
            return;
        }
        let remaining = MAX_LIVE_OUTPUT_BYTES.saturating_sub(self.written);
        let take = (chunk.len() as u64).min(remaining) as usize;
        if take > 0 {
            if writer.send(chunk[..take].to_vec()).is_err() {
                self.limit_reached = true;
                return;
            }
            self.written = self.written.saturating_add(take as u64);
        }
        if (chunk.len() as u64) > remaining {
            self.limit_reached = true;
            let _ = writer.send(LIVE_OUTPUT_LIMIT_MARKER.to_vec());
        }
    }
}

async fn write_live_output(
    file: std::fs::File,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
) -> Option<String> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::from_std(file);
    let mut error = None;
    while let Some(chunk) = rx.recv().await {
        if error.is_some() {
            continue;
        }
        if let Err(e) = file.write_all(&chunk).await {
            error = Some(format!("Failed writing bash output file: {e}"));
        }
    }
    if error.is_none()
        && let Err(e) = file.flush().await
    {
        error = Some(format!("Failed writing bash output file: {e}"));
    }
    error
}

fn preview_text(capture: &CaptureState) -> String {
    let start = capture
        .tail
        .len()
        .saturating_sub(DEFAULT_MAX_BYTES.saturating_add(PREVIEW_TAIL_SLACK_BYTES));
    String::from_utf8_lossy(&capture.tail[start..]).into_owned()
}

fn emit_capture_update(sink: &Arc<Mutex<CaptureSink>>, on_update: Option<&UpdateCallback>) {
    let Some(cb) = on_update else {
        return;
    };
    let text = {
        let mut state = sink.lock().unwrap();
        if !state.dirty {
            return;
        }
        state.dirty = false;
        preview_text(&state.capture)
    };
    let trunc = truncate_tail(&text, None, None);
    cb(ToolResult {
        content: vec![dipi_ai::ContentBlock::text(trunc.content)],
        ..Default::default()
    });
}

fn spawn_pipe_reader<R>(
    pipe: Option<R>,
    sink: Arc<Mutex<CaptureSink>>,
) -> Option<tokio::task::JoinHandle<()>>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let mut pipe = pipe?;
    Some(tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut state) = sink.lock() {
                        state.push_chunk(&buf[..n]);
                    }
                }
            }
        }
    }))
}

async fn finish_reader_tasks(mut tasks: Vec<tokio::task::JoinHandle<()>>) {
    let wait = async {
        for task in &mut tasks {
            let _ = task.await;
        }
    };
    if tokio::time::timeout(std::time::Duration::from_millis(100), wait)
        .await
        .is_err()
    {
        for task in &mut tasks {
            task.abort();
        }
    }
}

fn build_command_env<I>(vars: I, ctx: &ToolContext) -> Vec<(std::ffi::OsString, std::ffi::OsString)>
where
    I: IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
{
    use std::ffi::OsString;
    const MANAGED_KEYS: [&str; 5] = [
        "DIPI_SESSION_ID",
        "DIPI_SESSION_FILE",
        "DIPI_PROVIDER",
        "DIPI_MODEL",
        "DIPI_REASONING_LEVEL",
    ];
    let mut env_map: std::collections::HashMap<OsString, OsString> = vars.into_iter().collect();
    for key in MANAGED_KEYS {
        env_map.remove(std::ffi::OsStr::new(key));
    }
    if let Some(id) = &ctx.session_id {
        env_map.insert(OsString::from("DIPI_SESSION_ID"), OsString::from(id));
    }
    if let Some(file) = &ctx.session_file {
        env_map.insert(
            OsString::from("DIPI_SESSION_FILE"),
            OsString::from(file.as_os_str()),
        );
    }
    if let Some(provider) = &ctx.provider {
        env_map.insert(OsString::from("DIPI_PROVIDER"), OsString::from(provider));
    }
    if let Some(model) = &ctx.model {
        env_map.insert(OsString::from("DIPI_MODEL"), OsString::from(model));
    }
    if let Some(level) = &ctx.thinking_level {
        env_map.insert(
            OsString::from("DIPI_REASONING_LEVEL"),
            OsString::from(level),
        );
    }
    env_map.into_iter().collect()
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
            "You can inspect DIPI_* environment variables for current model and session details."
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
        let temp_dir = std::env::temp_dir();
        // Keep live files under a distinct prefix so finalized-output pruning
        // can never unlink an in-flight command's output file.
        let live_path = temp_dir.join(format!(
            "dipi-live-bash-{}-{}.log",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let live_file = {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .open(&live_path)
                .map_err(|e| format!("Failed to create bash output file: {e}"))?
        };
        let (writer_tx, writer_rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = Arc::new(Mutex::new(CaptureSink {
            capture: CaptureState::default(),
            writer: Some(writer_tx),
            written: 0,
            limit_reached: false,
            dirty: false,
        }));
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
        // Environment with session metadata. Use vars_os so non-UTF-8
        // process environments never panic or get lossily rewritten.
        let env_map = build_command_env(std::env::vars_os(), ctx);
        cmd.env_clear();
        cmd.envs(env_map);

        let started = std::time::Instant::now();
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                if let Ok(mut state) = sink.lock() {
                    state.writer.take();
                }
                drop(sink);
                drop(live_file);
                let _ = std::fs::remove_file(&live_path);
                return Err(format!("Failed to start shell: {e}"));
            }
        };
        let writer_task = tokio::spawn(write_live_output(live_file, writer_rx));
        let pid = child.id();
        let stdout_task = spawn_pipe_reader(child.stdout.take(), sink.clone());
        let stderr_task = spawn_pipe_reader(child.stderr.take(), sink.clone());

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
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(40));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let cancel_fut = cancel.cancelled();
            futures_util::pin_mut!(cancel_fut);
            let timeout_fut = async {
                match deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending::<()>().await,
                }
            };
            futures_util::pin_mut!(timeout_fut);
            let mut wait_fut = Box::pin(child.wait());
            loop {
                let tick_fut = ticker.tick();
                futures_util::pin_mut!(tick_fut);
                let wait_or_cancel =
                    futures_util::future::select(wait_fut.as_mut(), cancel_fut.as_mut());
                futures_util::pin_mut!(wait_or_cancel);
                let with_timeout =
                    futures_util::future::select(wait_or_cancel, timeout_fut.as_mut());
                futures_util::pin_mut!(with_timeout);
                let with_tick = futures_util::future::select(with_timeout, tick_fut);
                futures_util::pin_mut!(with_tick);
                match with_tick.await {
                    futures_util::future::Either::Right(_) => {
                        emit_capture_update(&sink, on_update.as_ref());
                    }
                    futures_util::future::Either::Left((
                        futures_util::future::Either::Left((
                            futures_util::future::Either::Left((res, _)),
                            _,
                        )),
                        _,
                    )) => break WaitEvent::Done(res),
                    futures_util::future::Either::Left((
                        futures_util::future::Either::Left((
                            futures_util::future::Either::Right(_),
                            _,
                        )),
                        _,
                    )) => break WaitEvent::Aborted,
                    futures_util::future::Either::Left((
                        futures_util::future::Either::Right(_),
                        _,
                    )) => break WaitEvent::Timeout,
                }
            }
        };
        let wait_result = match wait_event {
            WaitEvent::Done(Ok(status)) => Ok(status),
            WaitEvent::Done(Err(e)) => Err(format!("Failed waiting for shell: {e}")),
            WaitEvent::Timeout => {
                timed_out = true;
                kill_group(pid);
                child
                    .wait()
                    .await
                    .map_err(|e| format!("Failed waiting for shell: {e}"))
            }
            WaitEvent::Aborted => {
                aborted = true;
                kill_group(pid);
                child
                    .wait()
                    .await
                    .map_err(|e| format!("Failed waiting for shell: {e}"))
            }
        };
        let tasks: Vec<tokio::task::JoinHandle<()>> =
            [stdout_task, stderr_task].into_iter().flatten().collect();
        let status = match wait_result {
            Ok(status) => {
                // Drain output still buffered in the pipes, then stop waiting
                // on handles held by lingering background grandchildren.
                finish_reader_tasks(tasks).await;
                status
            }
            Err(e) => {
                for task in tasks {
                    task.abort();
                }
                if let Ok(mut state) = sink.lock() {
                    state.writer.take();
                }
                let _ = writer_task.await;
                let _ = std::fs::remove_file(&live_path);
                return Err(e);
            }
        };
        if let Ok(mut state) = sink.lock() {
            state.writer.take();
        }
        let file_error = match writer_task.await {
            Ok(error) => error,
            Err(e) => Some(format!("Failed writing bash output file: {e}")),
        };
        emit_capture_update(&sink, on_update.as_ref());
        let (
            tail_bytes,
            total_lines,
            total_bytes,
            recent_lengths,
            current_line_bytes,
            ends_with_newline,
            limit_reached,
            file_error,
        ) = {
            let state = sink.lock().unwrap();
            let mut limit_reached = state.limit_reached;
            if file_error.is_some() {
                limit_reached = true;
            }
            (
                state.capture.tail.clone(),
                state.capture.total_lines(),
                state.capture.total_bytes as usize,
                state
                    .capture
                    .recent_line_lengths
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                state.capture.current_line_bytes,
                state.capture.ends_with_newline,
                limit_reached,
                file_error,
            )
        };
        let raw = String::from_utf8_lossy(&tail_bytes).into_owned();
        let mut truncation = truncate_tail(&raw, Some(DEFAULT_MAX_LINES), Some(DEFAULT_MAX_BYTES));
        truncation.total_lines = total_lines;
        truncation.total_bytes = total_bytes;
        let mut full_output_path = None;
        let mut full_output_error = file_error;
        let mut output_text = truncation.content.clone();
        if truncation.truncated {
            let path = temp_dir.join(format!(
                "dipi-bash-{}-{}.log",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
            ));
            match std::fs::rename(&live_path, &path) {
                Ok(()) => full_output_path = Some(path.to_string_lossy().into_owned()),
                Err(e) => {
                    full_output_error = Some(e.to_string());
                    let _ = std::fs::remove_file(&live_path);
                }
            }
            dipi_ai::util::prune_temp_outputs(&temp_dir, "dipi-bash-", 64);
            let full_msg = match (&full_output_path, &full_output_error) {
                (Some(p), _) if limit_reached => format!(
                    "Full output: {p} (truncated at {} limit; further output discarded)",
                    format_size(MAX_LIVE_OUTPUT_BYTES as usize)
                ),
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
                let lines_after = truncation.total_lines.saturating_sub(start_line);
                let partial_line_bytes = line_length_from_end(
                    &recent_lengths,
                    current_line_bytes,
                    ends_with_newline,
                    lines_after,
                )
                .unwrap_or(0);
                output_text.push_str(&format!(
                    "\n\n[Showing last {} of line {} (line is {}). {}]",
                    format_size(truncation.output_bytes),
                    start_line,
                    format_size(partial_line_bytes),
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
        if !truncation.truncated {
            let _ = std::fs::remove_file(&live_path);
            dipi_ai::util::prune_temp_outputs(&temp_dir, "dipi-bash-", 64);
        }
        let wall = started.elapsed().as_secs_f64();
        let exit_code = if aborted || timed_out {
            None
        } else {
            Some(status.code().unwrap_or(1))
        };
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
            if limit_reached {
                map.insert("fullOutputLimitReached".into(), json!(true));
            }
            Some(Value::Object(map))
        } else {
            None
        };
        let structured = json!({
            "output": truncation.content,
            "rendered_output": output_text,
            "truncated": truncation.truncated,
            "exit_code": exit_code,
            "cancelled": aborted,
            "timed_out": timed_out,
            "wall_time_seconds": (wall * 10.0).round() / 10.0,
        });
        if aborted {
            output_text = append_status(&output_text, "Command aborted");
            return Ok(ToolResult {
                content: vec![dipi_ai::ContentBlock::text(output_text)],
                details,
                structured_content: Some(structured),
                is_error: true,
            });
        }
        if timed_out {
            output_text = append_status(
                &output_text,
                &format!(
                    "Command timed out after {} seconds",
                    timeout_secs.unwrap_or(0.0)
                ),
            );
            return Ok(ToolResult {
                content: vec![dipi_ai::ContentBlock::text(output_text)],
                details,
                structured_content: Some(structured),
                is_error: true,
            });
        }
        let exit_code = exit_code.unwrap_or(1);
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

    #[cfg(unix)]
    #[test]
    fn command_env_preserves_non_utf8_values_and_sets_session_metadata() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(vec![b'v', b'a', b'l', 0xff, 0xfe]);
        let ctx = ToolContext {
            session_id: Some("s1".into()),
            provider: Some("p".into()),
            model: Some("m".into()),
            thinking_level: Some("high".into()),
            ..Default::default()
        };
        let vars = vec![
            (OsString::from("NON_UTF8_VALUE"), raw.clone()),
            (OsString::from("DIPI_MODEL"), OsString::from("old")),
        ];
        let env: std::collections::HashMap<OsString, OsString> =
            build_command_env(vars, &ctx).into_iter().collect();
        assert_eq!(env.get(&OsString::from("NON_UTF8_VALUE")), Some(&raw));
        assert_eq!(
            env.get(&OsString::from("DIPI_MODEL")),
            Some(&OsString::from("m"))
        );
        assert_eq!(
            env.get(&OsString::from("DIPI_SESSION_ID")),
            Some(&OsString::from("s1"))
        );
        assert_eq!(
            env.get(&OsString::from("DIPI_PROVIDER")),
            Some(&OsString::from("p"))
        );
        assert_eq!(
            env.get(&OsString::from("DIPI_REASONING_LEVEL")),
            Some(&OsString::from("high"))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_emits_session_environment_metadata() {
        let dir = std::env::temp_dir();
        let ctx = ToolContext {
            cwd: dir,
            session_id: Some("sid-42".into()),
            model: Some("mock-model".into()),
            thinking_level: Some("medium".into()),
            ..Default::default()
        };
        let result = crate::Tool::execute(
            &BashTool,
            json!({"command": "printf '%s|%s|%s' \"$DIPI_SESSION_ID\" \"$DIPI_MODEL\" \"$DIPI_REASONING_LEVEL\""}),
            &ctx,
            dipi_ai::CancelToken::new(),
            None,
        )
        .await
        .expect("tool result");
        let text = result.content[0].as_text().unwrap_or("");
        assert_eq!(text, "sid-42|mock-model|medium");
    }

    #[cfg(unix)]
    #[test]
    fn background_child_holding_stdout_does_not_hang_tool() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir();
        let ctx = ToolContext {
            cwd: dir,
            ..Default::default()
        };
        let started = std::time::Instant::now();
        let result = rt.block_on(async {
            crate::Tool::execute(
                &BashTool,
                json!({"command": "sleep 5 & echo ok"}),
                &ctx,
                dipi_ai::CancelToken::new(),
                None,
            )
            .await
        });
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "elapsed {elapsed:?}"
        );
        let result = result.expect("tool result");
        let text = result.content[0].as_text().unwrap_or("");
        assert!(text.contains("ok"), "{text}");
        assert!(!result.is_error, "{text}");
    }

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
    #[cfg(unix)]
    #[tokio::test]
    async fn bash_timeout_reports_structured_state() {
        let dir = std::env::temp_dir();
        let ctx = ToolContext {
            cwd: dir,
            ..Default::default()
        };
        let result = crate::Tool::execute(
            &BashTool,
            json!({"command": "sleep 5", "timeout": 0.05}),
            &ctx,
            dipi_ai::CancelToken::new(),
            None,
        )
        .await
        .expect("timeout returns an error tool result");
        assert!(result.is_error);
        let text = result.content[0].as_text().unwrap_or("");
        assert!(text.contains("Command timed out"), "{text}");
        let structured = result.structured_content.expect("structured content");
        assert_eq!(structured["timed_out"], true, "{structured}");
        assert_eq!(structured["cancelled"], false, "{structured}");
        assert_eq!(structured["exit_code"], Value::Null, "{structured}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_live_output_file_is_capped_with_marker() {
        let dir = std::env::temp_dir();
        let ctx = ToolContext {
            cwd: dir,
            ..Default::default()
        };
        let result = crate::Tool::execute(
            &BashTool,
            json!({"command": "head -c 68157440 /dev/zero | tr '\\0' x"}),
            &ctx,
            dipi_ai::CancelToken::new(),
            None,
        )
        .await
        .expect("tool result");
        let details = result.details.as_ref().expect("details");
        assert_eq!(details["fullOutputLimitReached"], true, "{details}");
        let full_path = details["fullOutputPath"]
            .as_str()
            .expect("full output path");
        let len = std::fs::metadata(full_path).unwrap().len() as usize;
        assert!(
            len <= MAX_LIVE_OUTPUT_BYTES as usize + LIVE_OUTPUT_LIMIT_MARKER.len(),
            "live output file exceeded cap: {len}"
        );
        assert!(
            std::fs::read(full_path)
                .unwrap()
                .windows(LIVE_OUTPUT_LIMIT_MARKER.len())
                .any(|w| w == LIVE_OUTPUT_LIMIT_MARKER),
            "limit marker missing from full output file"
        );
        let text = result.content[0].as_text().unwrap_or("");
        assert!(
            text.contains("truncated at 64.0MB limit"),
            "missing full-output limit note"
        );
        let _ = std::fs::remove_file(full_path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_output_larger_than_capture_keeps_true_tail_and_full_file() {
        let dir = std::env::temp_dir();
        let ctx = ToolContext {
            cwd: dir,
            ..Default::default()
        };
        let result = crate::Tool::execute(
            &BashTool,
            json!({"command": "head -c 17825792 /dev/zero | tr '\\0' x; echo; echo END"}),
            &ctx,
            dipi_ai::CancelToken::new(),
            None,
        )
        .await;
        let result = result.expect("tool result");
        let text = result.content[0].as_text().unwrap_or("");
        assert!(
            text.contains("END"),
            "tail was missing from preview: {text}"
        );
        let full_path = result
            .details
            .as_ref()
            .and_then(|d| d.get("fullOutputPath"))
            .and_then(|v| v.as_str())
            .expect("full output path");
        let len = std::fs::metadata(full_path).unwrap().len();
        assert!(len >= 17_825_792, "full output truncated: {len}");
        let _ = std::fs::remove_file(full_path);
    }
}

#[cfg(test)]
mod capture_line_length_tests {
    use super::*;

    #[test]
    fn partial_line_length_tracks_cut_line_total() {
        let mut capture = CaptureState::default();
        capture.push_chunk(&vec![b'x'; 100_000]);
        capture.push_chunk(b"\nshort\n");
        assert_eq!(capture.total_lines(), 2);
        let lengths: Vec<usize> = capture.recent_line_lengths.iter().copied().collect();
        assert_eq!(
            line_length_from_end(&lengths, capture.current_line_bytes, true, 0),
            Some(5)
        );
        assert_eq!(
            line_length_from_end(&lengths, capture.current_line_bytes, true, 1),
            Some(100_000)
        );
        let mut unterminated = CaptureState::default();
        unterminated.push_chunk(b"long-unterminated-line");
        let lengths: Vec<usize> = unterminated.recent_line_lengths.iter().copied().collect();
        assert_eq!(
            line_length_from_end(&lengths, unterminated.current_line_bytes, false, 0),
            Some(22)
        );
    }
}
