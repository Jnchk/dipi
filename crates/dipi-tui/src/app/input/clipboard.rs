use super::*;

impl TuiApp {
    pub(crate) fn deliver_clipboard(&mut self, text: &str) -> Result<(), String> {
        if self.terminal_caps.osc52 {
            self.pending_clipboard_escape = Some(osc52_clipboard_sequence(text));
            return Ok(());
        }
        if let Some(command) = self.clipboard_command.clone() {
            return copy_via_external_command(&command, text);
        }
        Err(
        "Copy unavailable: terminal does not support OSC 52 (set DIPI_OSC52=1 or configure DIPI_CLIPBOARD_COMMAND=wl-copy|xclip|xsel|clip.exe)"
            .into(),
    )
    }

    pub(crate) fn copy_text_with_notice(&mut self, text: String, notice: String) {
        if text.is_empty() {
            self.notify_action("Nothing to copy", "warning");
            return;
        }
        match self.deliver_clipboard(&text) {
            Ok(()) => {
                self.push_notification(
                    NotificationKey::Copied,
                    notice,
                    NotificationLevel::Success,
                    Some(COPIED_NOTIFICATION_TTL),
                );
                self.dirty = true;
            }
            Err(error) => {
                self.notify_action(
                    format!("Copy failed: {}", dipi_ai::redact::redact_sensitive(&error)),
                    "error",
                );
            }
        }
    }
}
