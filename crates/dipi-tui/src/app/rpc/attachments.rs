use super::*;

impl TuiApp {
    pub(crate) fn attach_file_async(&mut self, raw: &str) {
        let Some(target) = parse_attach_path(raw) else {
            self.notify_action("Attach failed: empty path", "error");
            self.dirty = true;
            return;
        };
        let cwd = if !self.workspace_cwd.is_empty() {
            PathBuf::from(&self.workspace_cwd)
        } else {
            std::env::current_dir().unwrap_or_default()
        };
        let path = dipi_core::config::normalize_path(Path::new(&target), &cwd);
        let Some(tx) = self.out_tx.clone() else {
            let loaded = load_attachment(&path);
            self.apply_attachment_result(loaded);
            return;
        };
        let display_path = target.clone();
        let session_key = self.current_session_key();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || load_attachment(&path))
                .await
                .unwrap_or_else(|e| Err(format!("attachment task failed: {e}")));
            let _ = tx.send(TuiMsg::AttachLoaded {
                path: display_path,
                session_key,
                result,
            });
        });
    }

    pub(crate) fn attach_file(&mut self, raw: &str) {
        let Some(target) = parse_attach_path(raw) else {
            self.notify_action("Attach failed: empty path", "error");
            self.dirty = true;
            return;
        };
        let cwd = if !self.workspace_cwd.is_empty() {
            PathBuf::from(&self.workspace_cwd)
        } else {
            std::env::current_dir().unwrap_or_default()
        };
        let path = dipi_core::config::normalize_path(Path::new(&target), &cwd);
        let loaded = load_attachment(&path);
        self.apply_attachment_result(loaded);
    }

    pub(crate) fn apply_attachment_result_for_session(
        &mut self,
        session_key: &str,
        loaded: Result<LoadedAttachment, String>,
    ) {
        if session_key.is_empty() || session_key == self.current_session_key() {
            self.apply_attachment_result(loaded);
            return;
        }
        let mut draft = self
            .session_input_drafts
            .get(session_key)
            .cloned()
            .unwrap_or(crate::editor::SessionInputDraft {
                lines: vec![Vec::new()],
                row: 0,
                col: 0,
                pending_images: Vec::new(),
                pending_text_files: Vec::new(),
            });
        match loaded {
            Ok(LoadedAttachment::Image(image)) => {
                let name = image.name.clone();
                draft
                    .pending_images
                    .retain(|existing| existing.name != name);
                draft
                    .pending_text_files
                    .retain(|existing| existing.name != name);
                let detail = Self::attachment_kind_label_image(&image);
                draft.pending_images.push(image);
                self.notify_action(format!("Attached {detail} (previous session)"), "success");
            }
            Ok(LoadedAttachment::Text(file)) => {
                let name = file.name.clone();
                draft
                    .pending_text_files
                    .retain(|existing| existing.name != name);
                draft
                    .pending_images
                    .retain(|existing| existing.name != name);
                let detail = Self::attachment_kind_label_text(&file);
                draft.pending_text_files.push(file);
                self.notify_action(format!("Attached {detail} (previous session)"), "success");
            }
            Err(e) => {
                self.notify_action(format!("Attach failed: {e}"), "error");
            }
        }
        self.session_input_drafts
            .insert(session_key.to_string(), draft);
        self.dirty = true;
    }

    pub(crate) fn apply_attachment_result(&mut self, loaded: Result<LoadedAttachment, String>) {
        match loaded {
            Ok(LoadedAttachment::Image(image)) => {
                let name = image.name.clone();
                let replaced = self
                    .pending_images
                    .iter()
                    .position(|existing| existing.name == name)
                    .map(|idx| {
                        self.pending_images.remove(idx);
                        true
                    })
                    .or_else(|| {
                        self.pending_text_files
                            .iter()
                            .position(|existing| existing.name == name)
                            .map(|idx| {
                                self.pending_text_files.remove(idx);
                                true
                            })
                    })
                    .unwrap_or(false);
                let detail = Self::attachment_kind_label_image(&image);
                self.pending_images.push(image);
                if replaced {
                    self.notify_action(format!("Replaced attachment {detail}"), "success");
                } else {
                    self.notify_action(format!("Attached {detail}"), "success");
                }
            }
            Ok(LoadedAttachment::Text(file)) => {
                let name = file.name.clone();
                let replaced = self
                    .pending_text_files
                    .iter()
                    .position(|existing| existing.name == name)
                    .map(|idx| {
                        self.pending_text_files.remove(idx);
                        true
                    })
                    .or_else(|| {
                        self.pending_images
                            .iter()
                            .position(|existing| existing.name == name)
                            .map(|idx| {
                                self.pending_images.remove(idx);
                                true
                            })
                    })
                    .unwrap_or(false);
                let detail = Self::attachment_kind_label_text(&file);
                self.pending_text_files.push(file);
                if replaced {
                    self.notify_action(format!("Replaced attachment {detail}"), "success");
                } else {
                    self.notify_action(format!("Attached {detail}"), "success");
                }
            }
            Err(e) => {
                self.notify_action(format!("Attach failed: {e}"), "error");
            }
        }
        self.dirty = true;
    }

    pub(crate) fn attachment_count(&self) -> usize {
        self.pending_images.len() + self.pending_text_files.len()
    }

    pub(crate) fn attachment_kind_label_image(image: &PendingImage) -> String {
        format!(
            "[image] {} ({}, {})",
            image.name,
            image.mime_type,
            format_file_size(image.size)
        )
    }

    pub(crate) fn attachment_kind_label_text(file: &PendingTextFile) -> String {
        format!(
            "[file] {}{} ({})",
            file.name,
            if file.truncated { " (truncated)" } else { "" },
            format_file_size(file.size)
        )
    }

    pub(crate) fn attachment_detail_list(&self) -> String {
        let mut parts = Vec::new();
        for image in &self.pending_images {
            parts.push(Self::attachment_kind_label_image(image));
        }
        for file in &self.pending_text_files {
            parts.push(Self::attachment_kind_label_text(file));
        }
        parts.join(" · ")
    }

    pub(crate) fn attachment_preview_block(&self, main_w: usize) -> Vec<String> {
        if self.attachment_count() == 0 || main_w == 0 {
            return Vec::new();
        }
        let raw = sanitize_control_chars(&dipi_ai::redact::redact_sensitive(&format!(
            " Attachments: {}",
            self.attachment_detail_list()
        )));
        let mut lines = wrap_text(&raw, main_w);
        if lines.is_empty() {
            lines.push(String::new());
        }
        if lines.len() > 3 {
            lines.truncate(3);
            let last = lines.pop().unwrap_or_default();
            let truncated = format!("{} …", truncate_chars(&last, main_w.saturating_sub(2)));
            lines.push(truncated);
        }
        lines
            .into_iter()
            .map(|line| {
                format!(
                    "{ATTACHMENT_PREVIEW_STYLE}{}{RESET}",
                    pad_display(&line, main_w)
                )
            })
            .collect()
    }

    pub(crate) fn remove_attachment_by_index(&mut self, index: usize) -> Option<String> {
        if index == 0 || index > self.attachment_count() {
            return None;
        }
        if index <= self.pending_images.len() {
            Some(self.pending_images.remove(index - 1).name)
        } else {
            Some(
                self.pending_text_files
                    .remove(index - 1 - self.pending_images.len())
                    .name,
            )
        }
    }
}
