use super::*;

impl TuiApp {
    pub(crate) fn prompt_payload_estimated_bytes(&self, message: &str) -> usize {
        use dipi_client::presentation::attachments::{MAX_IMAGE_BYTES, base64_encoded_len};
        let mut total = message.len().saturating_add(2048);
        for file in &self.pending_text_files {
            total = total
                .saturating_add(file.name.len())
                .saturating_add(file.content.len())
                .saturating_add(64);
        }
        for image in &self.pending_images {
            let encoded_len = image
                .data
                .len()
                .max(base64_encoded_len(image.size.min(MAX_IMAGE_BYTES)));
            total = total
                .saturating_add(image.name.len())
                .saturating_add(image.mime_type.len())
                .saturating_add(encoded_len)
                .saturating_add(128);
        }
        total
    }

    pub(crate) fn validate_prompt_payload_size(&self, text: &str) -> Result<(), String> {
        use dipi_client::presentation::attachments::{
            MAX_IMAGE_BYTES, MAX_PROMPT_FRAME_BYTES, base64_encoded_len,
        };
        let max_b64 = base64_encoded_len(MAX_IMAGE_BYTES);
        for image in &self.pending_images {
            if image.size > MAX_IMAGE_BYTES || image.data.len() > max_b64 {
                return Err(format!(
                    "Image {} is too large ({} raw / {} base64; max 10 MB raw, {} base64); compress or remove it before sending",
                    image.name,
                    format_file_size(image.size),
                    format_file_size(image.data.len() as u64),
                    format_file_size(max_b64 as u64)
                ));
            }
        }
        let estimated = self.prompt_payload_estimated_bytes(text);
        if estimated > MAX_PROMPT_FRAME_BYTES {
            return Err(format!(
                "Prompt too large after base64 encoding (~{} > {}); compress or remove attachments",
                format_file_size(estimated as u64),
                format_file_size(MAX_PROMPT_FRAME_BYTES as u64)
            ));
        }
        Ok(())
    }

    pub(crate) fn spawn_prompt(&mut self, text: String, delivery: PromptDelivery) {
        let has_text = !text.trim().is_empty();
        let has_attachments = self.attachment_count() > 0;
        if !has_text && !has_attachments {
            return;
        }
        if let Err(message) = self.validate_prompt_payload_size(&text) {
            self.notify_action(message, "error");
            self.dirty = true;
            return;
        }
        let pending_files = std::mem::take(&mut self.pending_text_files);
        let pending_images = std::mem::take(&mut self.pending_images);
        let mut message = format_pending_text_files(&pending_files);
        message.push_str(&text);
        let optimistic_match_text = (!pending_files.is_empty()).then(|| message.clone());
        let image_count = pending_images.len();
        let images: Vec<Value> = pending_images
            .iter()
            .map(|image| {
                json!({
                    "data": image.data.clone(),
                    "mimeType": image.mime_type,
                })
            })
            .collect();
        let mut payload = prompt_request_payload(message, images, delivery.send_mode());
        // Show the initial "Waiting for model" placeholder immediately, before the
        // backend emits its first event.
        self.streaming = true;
        self.dirty = true;
        self.transcript_dirty = true;
        if self.out_tx.is_some() {
            let op_id = uuid::Uuid::new_v4().simple().to_string();
            if !pending_files.is_empty() || !pending_images.is_empty() {
                self.prompt_draft_backups.insert(
                    op_id.clone(),
                    PromptDraftBackup {
                        pending_images,
                        pending_text_files: pending_files,
                    },
                );
            }
            if delivery == PromptDelivery::Normal && has_text {
                let entry_index = self.entries.len();
                self.entries.push(Entry::User {
                    text: text.clone(),
                    image_count,
                });
                self.optimistic_pending.push((
                    op_id.clone(),
                    optimistic_match_text.unwrap_or_else(|| text.clone()),
                ));
                self.optimistic_entry_indices
                    .insert(op_id.clone(), entry_index);
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("clientOpId".into(), json!(op_id));
                }
            }
            let delivery_name = match delivery {
                PromptDelivery::Normal => "normal",
                PromptDelivery::Steer => "steer",
                PromptDelivery::Queue => "queue",
            };
            let context =
                json!({"op_id": op_id, "text": text, "delivery": delivery_name}).to_string();
            self.spawn_session_bg("prompt", "session_send", payload, Some(context));
            return;
        }
        let backend = self.backend.clone();
        let session_id = self.current_session_id.clone();
        let mut v2_payload = payload.clone();
        if let Some(obj) = v2_payload.as_object_mut() {
            obj.insert("sessionId".into(), json!(session_id));
        }
        tokio::spawn(async move {
            let _ = backend.request("session_send", v2_payload).await;
        });
    }

    pub(crate) fn submit_editor(&mut self, as_queue: bool) {
        let current = self.editor.text();
        let has_content = !current.trim().is_empty() || self.attachment_count() > 0;
        let is_slash = current.trim_start().starts_with('/');
        if !is_slash && self.is_compacting() {
            // Keep the draft intact while compaction is running; the user may
            // keep typing, but messages cannot be sent until it completes.
            self.dirty = true;
            return;
        }
        if self.streaming
            && has_content
            && !is_slash
            && self.pending_prompts.len() >= MAX_PENDING_PROMPTS
        {
            self.status_message = "Cannot queue: pending limit reached (max 5)".into();
            self.dirty = true;
            return;
        }
        if has_content
            && !is_slash
            && let Err(message) = self.validate_prompt_payload_size(&current)
        {
            self.notify_action(message, "error");
            self.dirty = true;
            return;
        }
        let text = self.editor.take();
        if text.trim().is_empty() && self.attachment_count() == 0 {
            return;
        }
        if text.trim_start().starts_with('/') {
            self.pending_slash = Some(text);
        } else {
            self.jump_to_bottom();
            let delivery = prompt_delivery_for(self.streaming, as_queue);
            self.spawn_prompt(text, delivery);
        }
    }

    pub(crate) fn queue_question_answer(&mut self, answer: Option<String>, cancelled: bool) {
        let Some(modal) = &self.question_modal else {
            return;
        };
        if answer.is_none() && !cancelled {
            return;
        }
        self.pending_question_answer = Some(QuestionAction {
            question_id: modal.question_id.clone(),
            answer,
            cancelled,
        });
        self.status_message = "Submitting answer …".into();
        self.dirty = true;
    }
}

fn format_pending_text_files(
    files: &[dipi_client::presentation::attachments::PendingTextFile],
) -> String {
    let mut message = String::new();
    for file in files {
        message.push_str(&format!(
            "<file name=\"{}\">\n{}\n</file>\n",
            dipi_ai::util::escape_xml(&file.name),
            file.content
        ));
    }
    message
}

#[cfg(test)]
mod attachment_markup_tests {
    use super::format_pending_text_files;
    use dipi_client::presentation::attachments::PendingTextFile;

    #[test]
    fn pending_text_file_names_are_xml_escaped() {
        let files = [PendingTextFile {
            name: "a&b\"<c>.txt".into(),
            content: "body".into(),
            size: 4,
            truncated: false,
        }];
        let markup = format_pending_text_files(&files);
        assert!(
            markup.contains("<file name=\"a&amp;b&quot;&lt;c&gt;.txt\">"),
            "{markup}"
        );
        assert!(!markup.contains("a&b\"<c>"), "{markup}");
    }
}
