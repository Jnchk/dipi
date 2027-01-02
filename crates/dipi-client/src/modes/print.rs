use super::*;

pub struct PromptPlan {
    pub initial_message: Option<String>,
    pub initial_images: Vec<ContentBlock>,
    pub additional_messages: Vec<String>,
}

pub fn write_json_line(value: &Value) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".into());
    lock.write_all(text.as_bytes())?;
    lock.write_all(b"\n")?;
    lock.flush()
}

pub fn stdout_is_tty() -> bool {
    std::io::stdout().is_terminal()
}

pub fn stdin_is_tty() -> bool {
    std::io::stdin().is_terminal()
}

pub fn read_piped_stdin() -> Option<String> {
    if stdin_is_tty() {
        return None;
    }
    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf).ok()?;
    if buf.is_empty() { None } else { Some(buf) }
}

pub fn process_file_args(
    file_args: &[String],
    cwd: &Path,
) -> Result<(String, Vec<ContentBlock>), String> {
    let mut text = String::new();
    let mut images = Vec::new();
    for arg in file_args {
        let path = dipi_core::config::normalize_path(Path::new(arg), cwd);
        if !path.exists() {
            return Err(format!("File not found: {}", path.display()));
        }
        let meta = std::fs::metadata(&path)
            .map_err(|e| format!("Could not read file {}: {e}", path.display()))?;
        if meta.len() == 0 {
            continue;
        }
        let escaped_path = dipi_ai::util::escape_xml(&path.display().to_string());
        match crate::presentation::attachments::load_attachment(&path)
            .map_err(|e| format!("Could not read file {}: {e}", path.display()))?
        {
            LoadedAttachment::Image(image) => {
                images.push(ContentBlock::Image {
                    data: image.data,
                    mime_type: image.mime_type,
                });
                text.push_str(&format!("<file name=\"{escaped_path}\"></file>\n"));
            }
            LoadedAttachment::Text(file) => {
                let content = file.content;
                let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
                text.push_str(&format!(
                    "<file name=\"{escaped_path}\">\n{content}\n</file>\n"
                ));
            }
        }
    }
    Ok((text, images))
}

pub fn build_prompt_plan(
    messages: Vec<String>,
    file_args: &[String],
    stdin_content: Option<String>,
    cwd: &Path,
) -> Result<PromptPlan, String> {
    let (file_text, file_images) = process_file_args(file_args, cwd)?;
    let mut messages = messages;
    let mut parts = Vec::new();
    if let Some(stdin) = stdin_content {
        parts.push(stdin);
    }
    if !file_text.is_empty() {
        parts.push(file_text);
    }
    if !messages.is_empty() {
        parts.push(messages.remove(0));
    }
    let joined = parts.join("");
    let initial_message = if joined.is_empty() {
        None
    } else {
        Some(joined)
    };
    Ok(PromptPlan {
        initial_message,
        initial_images: file_images,
        additional_messages: messages,
    })
}
fn write_print_output_to<W: Write>(writer: &mut W, text: &str) -> std::io::Result<()> {
    writeln!(writer, "{text}")?;
    writer.flush()
}

pub async fn run_print_mode(session: Arc<AgentSession>, plan: PromptPlan) -> i32 {
    let mut results = Vec::new();
    if let Some(initial) = plan.initial_message {
        results.push(session.prompt(initial, plan.initial_images).await);
    }
    for message in plan.additional_messages {
        results.push(session.prompt(message, Vec::new()).await);
    }
    let mut had_failure = false;
    for result in &results {
        match result.last_assistant.as_ref().map(|a| &a.stop_reason) {
            Some(StopReason::Error | StopReason::Aborted) => {
                let assistant = result.last_assistant.as_ref().unwrap();
                eprintln!(
                    "{}",
                    assistant.error_message.clone().unwrap_or_else(|| format!(
                        "Request {}",
                        if assistant.stop_reason == StopReason::Aborted {
                            "aborted"
                        } else {
                            "failed"
                        }
                    ))
                );
                had_failure = true;
            }
            _ => {
                if let Some(err) = &result.error {
                    eprintln!("{err}");
                    had_failure = true;
                }
            }
        }
    }
    let last_assistant = results
        .last()
        .and_then(|result| result.last_assistant.as_ref());
    let Some(assistant) = last_assistant else {
        return if had_failure { 1 } else { 0 };
    };
    if matches!(
        assistant.stop_reason,
        StopReason::Error | StopReason::Aborted
    ) {
        return 1;
    }
    let mut stdout = std::io::stdout();
    for block in &assistant.content {
        if let ContentBlock::Text { text, .. } = block
            && let Err(e) = write_print_output_to(&mut stdout, text)
        {
            eprintln!(
                "Failed to write output: {}",
                dipi_ai::redact::redact_sensitive(&e.to_string())
            );
            return 1;
        }
    }
    if assistant.stop_reason == StopReason::Length {
        eprintln!("Response was truncated: the model reached its output token limit.");
        return 1;
    }
    if had_failure { 1 } else { 0 }
}

// ============================================================================
// RPC mode
// ============================================================================

#[cfg(test)]
mod output_failure_tests {
    use super::*;

    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed",
            ))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed",
            ))
        }
    }

    #[test]
    fn print_output_write_failure_is_propagated() {
        let mut writer = FailingWriter;
        assert!(write_print_output_to(&mut writer, "hello").is_err());
    }

    #[test]
    fn file_markup_escapes_xml_attribute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a&b.md");
        std::fs::write(&path, "content").unwrap();
        let (text, images) =
            process_file_args(&[path.to_string_lossy().into_owned()], dir.path()).unwrap();
        assert!(images.is_empty());
        assert!(text.contains("<file name=\""), "{text}");
        assert!(text.contains("a&amp;b.md"), "{text}");
        assert!(!text.contains("a&b.md"), "{text}");
    }
}
