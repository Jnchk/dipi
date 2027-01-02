use super::*;

impl TuiApp {
    pub(crate) fn entry_from_view_kind(kind: &ViewItemKind) -> Entry {
        match kind {
            ViewItemKind::User {
                text, image_count, ..
            } => Entry::User {
                text: text.clone(),
                image_count: *image_count,
            },
            ViewItemKind::Assistant {
                blocks,
                stop_reason,
                error_message,
                streaming,
                tokens,
            } => Entry::Assistant {
                blocks: blocks.clone(),
                stop_reason: *stop_reason,
                error_message: error_message.clone(),
                streaming: *streaming,
                tokens: *tokens,
            },
            ViewItemKind::Tool {
                tool_call_id,
                name,
                args,
                status,
                output,
                duration_ms,
            } => Entry::Tool {
                id: tool_call_id.clone(),
                name: name.clone(),
                args: args.clone(),
                status: status.clone(),
                output: output.clone(),
                duration_ms: *duration_ms,
            },
            ViewItemKind::ToolResult {
                tool_call_id,
                name,
                content,
                is_error,
            } => Entry::ToolResult {
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                content: content.clone(),
                is_error: *is_error,
            },
            ViewItemKind::Info { text } => Entry::Info {
                text: text.clone(),
                level: "info",
            },
            ViewItemKind::CompactionSummary {
                summary,
                tokens_before,
                tokens_after,
            } => Entry::CompactionSummary {
                summary: summary.clone(),
                tokens_before: *tokens_before,
                tokens_after: *tokens_after,
            },
        }
    }

    pub(crate) fn apply_question_meta(&mut self, meta_question: Option<ViewQuestion>) {
        match meta_question {
            Some(q) => {
                let same = self
                    .question_modal
                    .as_ref()
                    .is_some_and(|m| m.question_id == q.question_id);
                if !same {
                    self.autocomplete_items.clear();
                    self.hover_divider = None;
                    self.hover_scrollbar = false;
                    self.question_modal = Some(QuestionModal {
                        question_id: q.question_id,
                        question: q.question,
                        options: q.options,
                        selected: 0,
                        input_mode: false,
                        input: String::new(),
                    });
                    self.status_message = "Waiting for your answer".into();
                    self.dirty = true;
                }
            }
            None => {
                if self.question_modal.take().is_some() {
                    self.question_hit_rows.clear();
                    self.pending_question_answer = None;
                    self.dirty = true;
                }
            }
        }
    }

    pub(crate) fn apply_view_meta(
        &mut self,
        previous_streaming: bool,
        previous_question: Option<ViewQuestion>,
    ) {
        let meta = self.view.meta.clone();
        self.apply_view_model_meta();
        let stream_changed = self.streaming != meta.streaming;
        self.streaming = meta.streaming;
        if !meta.cwd.trim().is_empty() && self.workspace_cwd != meta.cwd {
            self.workspace_cwd = meta.cwd.clone();
        }
        self.current_session_file = meta.session_file.clone();
        if !meta.session_id.is_empty() && self.current_session_id != meta.session_id {
            self.current_session_id = meta.session_id.clone();
        }
        self.current_session_label = meta.session_name.clone().unwrap_or_default();
        self.pending_prompts = merge_pending_prompts(
            &self.pending_prompts,
            &meta.steering_items,
            &meta.follow_up_items,
        );
        self.set_compaction_status(meta.compaction.clone());
        if previous_question != meta.question {
            self.apply_question_meta(meta.question);
        }
        if stream_changed || previous_streaming != self.streaming {
            self.sidebar_dirty = true;
        }
        self.dirty = true;
    }

    pub(crate) fn apply_view_effect(&mut self, effect: ViewEffect) {
        match effect {
            ViewEffect::AgentSettled { aborted } => {
                self.streaming = false;
                self.prompt_completion_seq = self.prompt_completion_seq.saturating_add(1);
                self.sidebar_dirty = true;
                self.context_dirty = true;
                if aborted {
                    self.notify_action("Generation aborted", "info");
                }
            }
            ViewEffect::CompactionChanged => {
                self.compaction_status_dirty = true;
                self.context_dirty = true;
                self.sidebar_dirty = true;
            }
            ViewEffect::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => self.notify_keyed(
                NotificationKey::Retry,
                format!("Retrying {attempt}/{max_attempts} in {delay_ms}ms: {error_message}"),
                "info",
            ),
            ViewEffect::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => {
                if success {
                    self.notify_keyed(
                        NotificationKey::Retry,
                        format!("Retry succeeded on attempt {attempt}"),
                        "success",
                    );
                } else {
                    self.notify_keyed(
                        NotificationKey::Retry,
                        format!(
                            "Retry failed after attempt {attempt}: {}",
                            final_error.unwrap_or_default()
                        ),
                        "error",
                    );
                }
            }
            ViewEffect::CwdChanged { cwd } => {
                self.workspace_cwd = cwd.clone();
                self.sidebar_dirty = true;
                self.dirty = true;
                self.status_message = format!("Working directory: {}", display_cwd(&cwd));
            }
            ViewEffect::SessionInfoChanged { name } => {
                self.sidebar_dirty = true;
                if let Some(name) = name {
                    self.status_message = format!("Session renamed to {name}");
                } else {
                    self.status_message = "Session name cleared".into();
                }
            }
            ViewEffect::ThinkingLevelChanged { level } => {
                self.current_thinking = level;
            }
            ViewEffect::BashExecutionUpdate { delta } => {
                if let Some(Entry::Info { text, .. }) = self.entries.last_mut() {
                    text.push_str(&delta);
                } else {
                    self.info(delta, "info");
                }
            }
            ViewEffect::QuestionAnswered { answer, cancelled } => {
                self.question_modal = None;
                self.question_hit_rows.clear();
                self.pending_question_answer = None;
                if cancelled {
                    self.status_message = "Question cancelled".into();
                } else if let Some(answer) = answer {
                    self.status_message = format!("Answered: {answer}");
                }
                self.dirty = true;
            }
        }
    }

    pub(crate) fn remove_entry_and_reindex(&mut self, idx: usize) {
        if idx >= self.entries.len() {
            return;
        }
        self.entries.remove(idx);
        if let Some(current) = self.current_assistant {
            if current == idx {
                self.current_assistant = None;
            } else if current > idx {
                self.current_assistant = Some(current - 1);
            }
        }
        let removed_key = self
            .view_entry_indices
            .iter()
            .find_map(|(k, v)| (*v == idx).then(|| k.clone()));
        if let Some(key) = removed_key {
            self.view_entry_indices.remove(&key);
        }
        for value in self.view_entry_indices.values_mut() {
            if *value > idx {
                *value -= 1;
            }
        }
        self.optimistic_entry_indices.retain(|_, value| {
            if *value == idx {
                false
            } else {
                if *value > idx {
                    *value -= 1;
                }
                true
            }
        });
    }

    fn remove_optimistic_entry(&mut self, op_id: &str, text: &str) {
        if let Some(idx) = self.optimistic_entry_indices.remove(op_id)
            && idx < self.entries.len()
            && matches!(&self.entries[idx], Entry::User { .. })
        {
            self.remove_entry_and_reindex(idx);
            return;
        }
        // Fallback for tests or entries not registered in the index: only an
        // optimistic entry (not mapped to any authoritative view item) may be removed.
        let mapped: std::collections::HashSet<usize> =
            self.view_entry_indices.values().copied().collect();
        if let Some(idx) = self.entries.iter().enumerate().position(|(i, entry)| {
            !mapped.contains(&i) && matches!(entry, Entry::User { text: t, .. } if t == text)
        }) {
            self.remove_entry_and_reindex(idx);
        }
    }

    pub(crate) fn remove_optimistic_prompt(&mut self, op_id: &str, text: &str) {
        self.optimistic_pending
            .retain(|(pending_id, _)| pending_id != op_id);
        self.remove_optimistic_entry(op_id, text);
    }

    pub(crate) fn reconcile_optimistic_user_op(&mut self, op_id: &str) -> bool {
        let Some(pos) = self
            .optimistic_pending
            .iter()
            .position(|(pending_id, _)| pending_id == op_id)
        else {
            return false;
        };
        let (op_id, text) = self.optimistic_pending.remove(pos);
        self.remove_optimistic_entry(&op_id, &text);
        true
    }

    pub(crate) fn reconcile_optimistic_user(&mut self, text: &str) -> bool {
        let Some(pos) = self
            .optimistic_pending
            .iter()
            .position(|(_, pending_text)| pending_text == text)
        else {
            return false;
        };
        let op_id = self.optimistic_pending.remove(pos).0;
        self.remove_optimistic_entry(&op_id, text);
        true
    }

    pub(crate) fn push_view_entry(&mut self, item: &dipi_client::view_model::ViewItem) {
        let entry = Self::entry_from_view_kind(&item.kind);
        let is_streaming_assistant = matches!(
            &item.kind,
            ViewItemKind::Assistant {
                streaming: true,
                ..
            }
        );
        let idx = self.entries.len();
        self.entries.push(entry);
        self.view_entry_indices.insert(item.id.clone(), idx);
        if is_streaming_assistant {
            self.current_assistant = Some(idx);
        }
    }
}
