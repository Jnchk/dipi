use crate::app::TuiApp;
use crate::events::{TuiMsg, session_event_matches};
use dipi_ai::types::AgentMessage;
#[cfg(test)]
use dipi_ai::types::StopReason;
use dipi_client::presentation::session_text::display_cwd;
use dipi_client::presentation::tool_summary::tool_result_status;
use dipi_client::view_model::SessionPatch;
use dipi_client::view_model::SessionSnapshot;
use dipi_client::view_model::SessionViewModel;
use dipi_client::view_model::ViewEffect;
use dipi_client::view_model::ViewItemKind;
use dipi_client::view_model::ViewOp;
use dipi_client::view_model::ViewQuestion;
use dipi_core::agent::CompactionStatus;
use dipi_core::events::SessionEvent;
use serde_json::Value;
use serde_json::json;
#[cfg(test)]
use std::collections::BTreeSet;

use crate::model::{ActiveMcpInfo, ActiveSkillInfo, QuestionModal};
use crate::notifications::{NotificationKey, NotificationLevel};
use crate::render::{merge_pending_prompts, model_display_label};
#[cfg(test)]
use crate::transcript::has_unfinished_tool_call;
use crate::transcript::{ContextUsage, Entry, compaction_failure_text, result_content_text};

impl TuiApp {
    pub(crate) fn apply_model_value(&mut self, model: &Value) {
        let provider = model.get("provider").and_then(Value::as_str).unwrap_or("");
        let model_id = model.get("id").and_then(Value::as_str).unwrap_or("");
        let model_name = model.get("name").and_then(Value::as_str);
        if let Some(label) = model_display_label(provider, model_id, model_name)
            && self.current_model_label != label
        {
            self.current_model_label = label;
            self.dirty = true;
        }
    }
}

impl TuiApp {
    pub(crate) fn apply_view_model_meta(&mut self) {
        if let Some(model) = self.view.meta.model.clone() {
            self.apply_model_value(&model);
        }
        if let Some(level) = self.view.meta.thinking_level.clone() {
            let level = level.trim();
            if !level.is_empty() && self.current_thinking != level {
                self.current_thinking = level.to_string();
                self.dirty = true;
            }
        }
    }
}

impl TuiApp {
    pub(crate) fn apply_state_value(&mut self, state: &Value) {
        let provider = state
            .get("model")
            .and_then(|m| m.get("provider"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let model_id = state
            .get("model")
            .and_then(|m| m.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let model_name = state
            .get("model")
            .and_then(|m| m.get("name"))
            .and_then(|v| v.as_str());
        let thinking = state
            .get("thinkingLevel")
            .and_then(|v| v.as_str())
            .unwrap_or("off");
        let name = state
            .get("sessionName")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let id = state
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        self.current_session_id = id.to_string();
        self.current_session_file = state
            .get("sessionFile")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Some(label) = model_display_label(provider, model_id, model_name) {
            self.current_model_label = label;
        }
        self.current_thinking = thinking.to_string();
        if let Some(cwd) = state.get("cwd").and_then(|v| v.as_str())
            && !cwd.trim().is_empty()
            && self.workspace_cwd != cwd
        {
            self.workspace_cwd = cwd.to_string();
            self.dirty = true;
        }
        let created = state
            .get("sessionCreated")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        self.current_session_label = match name {
            Some(n) => n,
            None => dipi_core::session::default_session_title(created),
        };
        let active_skills: Vec<ActiveSkillInfo> = state
            .get("activeSkills")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let active_mcp: Vec<ActiveMcpInfo> = state
            .get("activeMcp")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        if active_skills != self.active_skills || active_mcp != self.active_mcp {
            self.active_skills = active_skills;
            self.active_mcp = active_mcp;
            self.right_panel_scroll = 0;
            self.dirty = true;
        }
        if let Some(compaction) = state.get("compaction").cloned()
            && let Ok(Some(status)) = serde_json::from_value::<Option<CompactionStatus>>(compaction)
        {
            self.apply_compaction_status(&status);
        }
    }
}

impl TuiApp {
    pub(crate) fn apply_context_stats(&mut self, stats: &Value) {
        let Some(usage) = ContextUsage::from_stats(stats) else {
            return;
        };
        if usage.tokens != self.context_usage.tokens
            || usage.window != self.context_usage.window
            || (usage.percent - self.context_usage.percent).abs() >= 0.5
        {
            self.context_usage = usage;
            self.dirty = true;
        }
    }
}

impl TuiApp {
    pub(crate) fn accepts_session_event(&self, session_id: Option<&str>) -> bool {
        session_event_matches(&self.current_session_id, session_id)
    }
}

impl TuiApp {
    pub(crate) fn handle_connection_closed(&mut self, message: String) {
        if self.connection_lost {
            return;
        }
        self.connection_lost = true;
        self.streaming = false;
        self.reconnect_attempt = 0;
        self.next_reconnect_at = Some(std::time::Instant::now());
        self.reconnect_in_flight = false;
        self.connection_lost_message = message.clone();
        dipi_client::debug_log::log_event("tui", "connection_lost", json!({"message": message}));
        self.push_notification(
            NotificationKey::Connection,
            format!("Connection lost: {message} — reconnecting …"),
            NotificationLevel::Error,
            None,
        );
        self.dirty = true;
        self.sidebar_dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn compaction_statuses_match(
        a: Option<&CompactionStatus>,
        b: Option<&CompactionStatus>,
    ) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.reason == b.reason
                    && a.status == b.status
                    && a.tokens_before == b.tokens_before
                    && a.tokens_after == b.tokens_after
                    && a.error_message == b.error_message
            }
            _ => false,
        }
    }
}

impl TuiApp {
    pub(crate) fn set_compaction_status(&mut self, status: Option<CompactionStatus>) {
        if Self::compaction_statuses_match(self.compaction_status.as_ref(), status.as_ref()) {
            return;
        }
        let was_running = self
            .compaction_status
            .as_ref()
            .is_some_and(|status| status.status == "running");
        let was_compacting = self.is_compacting();
        if was_running
            && let Some(new_status) = &status
            && let Some((message, cancelled)) = compaction_failure_text(new_status)
        {
            self.entries
                .push(Entry::CompactionFailure { message, cancelled });
        }
        self.compaction_status = status;
        if was_compacting != self.is_compacting() {
            self.sidebar_dirty = true;
        }
        self.transcript_dirty = true;
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn apply_compaction_status(&mut self, status: &CompactionStatus) {
        self.set_compaction_status(Some(status.clone()));
    }
}

impl TuiApp {
    #[cfg(test)]
    pub(crate) async fn load_history(&mut self) {
        self.entries.clear();
        self.compaction_status = None;
        self.pending_prompts.clear();
        self.pending_cancel_hit_rows.clear();
        self.fold_overrides.clear();
        self.tool_overrides.clear();
        self.thinking_overrides.clear();
        self.prompt_overrides.clear();
        self.selection = None;
        self.current_assistant = None;
        self.streaming = false;
        self.clear_search();
        self.jump_to_bottom();
        let (messages, live) = match self
            .request(
                "session_messages",
                json!({"sessionId": self.current_session_id, "limit": 200}),
            )
            .await
        {
            Ok(data) => {
                let messages = dipi_client::backend::parse_messages(data.get("messages"));
                let live = data
                    .get("liveState")
                    .cloned()
                    .and_then(|value| {
                        serde_json::from_value::<dipi_core::agent::LiveState>(value).ok()
                    })
                    .unwrap_or_default();
                (messages, live)
            }
            Err(e) => {
                self.notify_action(format!("Failed to load messages: {e}"), "error");
                (Vec::new(), dipi_core::agent::LiveState::default())
            }
        };
        if let Some(status) = live.compaction.clone() {
            self.apply_compaction_status(&status);
        }
        self.pending_prompts =
            merge_pending_prompts(&[], &live.steering_items, &live.follow_up_items);
        let completed_tools: BTreeSet<String> = messages
            .iter()
            .filter_map(|message| match message {
                AgentMessage::ToolResult(result) => Some(result.tool_call_id.clone()),
                _ => None,
            })
            .collect();
        for msg in messages {
            self.handle_message_history(msg);
        }
        // Restore an in-progress turn (streaming assistant message and active
        // tools) that has not been persisted to the session history yet.
        if let Some(q) = live.question.clone() {
            self.question_modal = Some(QuestionModal {
                question_id: q.question_id,
                question: q.question,
                options: q.options,
                selected: 0,
                input_mode: false,
                input: String::new(),
            });
        } else {
            self.question_modal = None;
        }
        let live_streaming = live.streaming || live.assistant.is_some() || !live.tools.is_empty();
        if let Some(assistant) = live.assistant {
            let blocks = assistant.content.clone();
            let stop_reason = assistant.stop_reason;
            let error_message = assistant.error_message.clone();
            let tokens = assistant.usage.total();
            self.entries.push(Entry::Assistant {
                blocks,
                stop_reason,
                error_message,
                streaming: true,
                tokens,
            });
            self.current_assistant = Some(self.entries.len() - 1);
        }
        let had_live_tools = !live.tools.is_empty();
        for tool in live.tools {
            if completed_tools.contains(&tool.tool_call_id) {
                continue;
            }
            let output = result_content_text(&tool.output);
            self.entries.push(Entry::Tool {
                id: tool.tool_call_id,
                name: tool.tool_name,
                args: tool.args,
                status: tool.status,
                output,
                duration_ms: tool.duration_ms,
            });
        }
        if live_streaming
            && self.current_assistant.is_none()
            && !had_live_tools
            && let Some(Entry::Assistant {
                blocks,
                stop_reason,
                streaming,
                ..
            }) = self.entries.iter_mut().rev().find(|entry| {
                !matches!(
                    entry,
                    Entry::Info { .. } | Entry::Tool { .. } | Entry::ToolResult { .. }
                )
            })
            && *stop_reason == StopReason::ToolUse
            && has_unfinished_tool_call(blocks, &completed_tools)
        {
            // History persisted the assistant tool-call message but its
            // execution event has not arrived yet: keep the live phase status.
            // If every tool call already has a persisted ToolResult, the turn is
            // actually waiting for the next model response, not calling a tool.
            *streaming = true;
        }
        self.streaming = live_streaming;
        self.transcript_dirty = true;
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn handle_message_history(&mut self, msg: AgentMessage) {
        match msg {
            AgentMessage::User(u) => {
                let images = match &u.content {
                    dipi_ai::types::MessageContent::Blocks(b) => {
                        b.iter().filter(|x| x.is_image()).count()
                    }
                    _ => 0,
                };
                self.entries.push(Entry::User {
                    text: u.content.text(),
                    image_count: images,
                });
            }
            AgentMessage::Assistant(a) => {
                self.entries.push(Entry::Assistant {
                    blocks: a.content.clone(),
                    stop_reason: a.stop_reason,
                    error_message: a.error_message.clone(),
                    streaming: false,
                    tokens: a.usage.total(),
                });
            }
            AgentMessage::ToolResult(r) => {
                self.entries.push(Entry::ToolResult {
                    tool_call_id: r.tool_call_id.clone(),
                    name: r.tool_name.clone(),
                    content: r.content_text(),
                    is_error: r.is_error,
                });
            }
            AgentMessage::System(_) => {}
            AgentMessage::CompactionSummary(c) => {
                self.entries.push(Entry::CompactionSummary {
                    summary: c.summary,
                    tokens_before: c.tokens_before,
                    tokens_after: None,
                });
            }
            AgentMessage::BranchSummary(b) => {
                self.info(
                    format!("Branch summary: {}", b.summary.lines().next().unwrap_or("")),
                    "info",
                );
            }
            AgentMessage::Custom(c) => {
                self.info(c.content.text(), "info");
            }
            AgentMessage::BashExecution(b) => {
                self.info(format!("$ {}\n{}", b.command, b.output), "info");
            }
        }
    }
}

impl TuiApp {
    pub(crate) fn handle_event(&mut self, event: SessionEvent) {
        self.dirty = true;
        self.transcript_dirty = true;
        if matches!(
            &event,
            SessionEvent::MessageStart { .. }
                | SessionEvent::MessageEnd { .. }
                | SessionEvent::ToolExecutionEnd { .. }
                | SessionEvent::AgentSettled { .. }
                | SessionEvent::CompactionEnd { .. }
                | SessionEvent::CwdChanged { .. }
        ) {
            self.context_dirty = true;
        }
        match event {
            SessionEvent::AgentStart => {
                self.streaming = true;
                self.sidebar_dirty = true;
            }
            SessionEvent::AgentSettled { aborted } => {
                self.streaming = false;
                self.sidebar_dirty = true;
                if aborted {
                    self.notify_action("Generation aborted", "info");
                }
            }
            SessionEvent::TurnStart => {
                self.streaming = true;
                self.sidebar_dirty = true;
            }
            SessionEvent::MessageStart { message } => match message {
                AgentMessage::User(u) => {
                    let images = match &u.content {
                        dipi_ai::types::MessageContent::Blocks(b) => {
                            b.iter().filter(|x| x.is_image()).count()
                        }
                        _ => 0,
                    };
                    self.entries.push(Entry::User {
                        text: u.content.text(),
                        image_count: images,
                    });
                }
                AgentMessage::Assistant(a) => {
                    let tokens = a.usage.total();
                    self.entries.push(Entry::Assistant {
                        blocks: a.content,
                        stop_reason: a.stop_reason,
                        error_message: a.error_message,
                        streaming: true,
                        tokens,
                    });
                    self.current_assistant = Some(self.entries.len() - 1);
                }
                AgentMessage::ToolResult(r) => {
                    self.update_tool_result(&r);
                }
                _ => {}
            },
            SessionEvent::MessageUpdate { message, .. } => {
                if let Some(idx) = self.current_assistant
                    && let Some(Entry::Assistant {
                        blocks,
                        streaming,
                        tokens,
                        ..
                    }) = self.entries.get_mut(idx)
                {
                    *tokens = message.usage.total();
                    *blocks = message.content;
                    *streaming = true;
                }
            }
            SessionEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(a) => {
                    if let Some(idx) = self.current_assistant.take() {
                        if let Some(Entry::Assistant {
                            blocks,
                            stop_reason,
                            error_message,
                            streaming,
                            tokens,
                        }) = self.entries.get_mut(idx)
                        {
                            *blocks = a.content;
                            *stop_reason = a.stop_reason;
                            *error_message = a.error_message;
                            *streaming = false;
                            *tokens = a.usage.total();
                        } else {
                            self.entries.push(Entry::Assistant {
                                blocks: a.content,
                                stop_reason: a.stop_reason,
                                error_message: a.error_message,
                                streaming: false,
                                tokens: a.usage.total(),
                            });
                        }
                    } else {
                        self.entries.push(Entry::Assistant {
                            blocks: a.content,
                            stop_reason: a.stop_reason,
                            error_message: a.error_message,
                            streaming: false,
                            tokens: a.usage.total(),
                        });
                    }
                }
                AgentMessage::ToolResult(r) => {
                    self.update_tool_result(&r);
                }
                AgentMessage::User(u) => {
                    if let Some(Entry::User { text, .. }) = self
                        .entries
                        .iter_mut()
                        .rev()
                        .find(|e| matches!(e, Entry::User { .. }))
                    {
                        *text = u.content.text();
                    }
                }
                _ => {}
            },
            SessionEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => {
                self.entries.push(Entry::Tool {
                    id: tool_call_id,
                    name: tool_name,
                    args,
                    status: "running".into(),
                    output: String::new(),
                    duration_ms: None,
                });
            }
            SessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => {
                if let Some(Entry::Tool { output, .. }) =
                    self.entries.iter_mut().rev().find(|e| match e {
                        Entry::Tool { id, .. } => id == &tool_call_id,
                        _ => false,
                    })
                {
                    *output = result_content_text(&partial_result);
                }
            }
            SessionEvent::ToolExecutionEnd {
                tool_call_id,
                result,
                is_error,
                duration_ms,
                ..
            } => {
                let output_text = result_content_text(&result);
                if let Some(Entry::Tool {
                    status,
                    output,
                    duration_ms: d,
                    ..
                }) = self.entries.iter_mut().rev().find(|e| match e {
                    Entry::Tool { id, .. } => id == &tool_call_id,
                    _ => false,
                }) {
                    *status = tool_result_status(is_error, &output_text).into();
                    *output = output_text;
                    *d = duration_ms;
                }
                self.sidebar_dirty = true;
            }
            SessionEvent::CompactionStart { reason } => {
                if !self.is_compacting() {
                    self.apply_compaction_status(&CompactionStatus {
                        id: CompactionStatus::new_id(),
                        reason: reason.clone(),
                        status: "running".into(),
                        tokens_before: None,
                        tokens_after: None,
                        error_message: None,
                    });
                }
                self.compaction_status_dirty = true;
            }
            SessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                error_message,
                ..
            } => {
                let id = self
                    .compaction_status
                    .as_ref()
                    .map(|status| status.id.clone())
                    .unwrap_or_else(CompactionStatus::new_id);
                let status = if result.is_some() {
                    "done"
                } else if aborted {
                    "cancelled"
                } else {
                    "error"
                };
                self.apply_compaction_status(&CompactionStatus {
                    id,
                    reason: reason.clone(),
                    status: status.into(),
                    tokens_before: result.as_ref().map(|result| result.tokens_before),
                    tokens_after: result
                        .as_ref()
                        .and_then(|result| result.estimated_tokens_after),
                    error_message: error_message.clone(),
                });
                if let Some(result) = result {
                    if !result.context_messages.is_empty() {
                        self.entries.clear();
                        self.view_entry_indices.clear();
                        self.current_assistant = None;
                        self.fold_overrides.clear();
                        self.tool_overrides.clear();
                        self.thinking_overrides.clear();
                        self.prompt_overrides.clear();
                        for message in result.context_messages.clone() {
                            self.handle_message_history(message);
                        }
                        for entry in &mut self.entries {
                            if let Entry::CompactionSummary {
                                tokens_before,
                                tokens_after,
                                ..
                            } = entry
                            {
                                *tokens_before = result.tokens_before;
                                *tokens_after = result.estimated_tokens_after;
                                break;
                            }
                        }
                    } else {
                        self.entries.push(Entry::CompactionSummary {
                            summary: result.summary,
                            tokens_before: result.tokens_before,
                            tokens_after: result.estimated_tokens_after,
                        });
                    }
                    self.transcript_dirty = true;
                }
                self.compaction_status_dirty = true;
            }
            SessionEvent::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => {
                self.notify_keyed(
                    NotificationKey::Retry,
                    format!("Retrying {attempt}/{max_attempts} in {delay_ms}ms: {error_message}"),
                    "info",
                );
            }
            SessionEvent::AutoRetryEnd {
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
            SessionEvent::CwdChanged { cwd } => {
                self.workspace_cwd = cwd.clone();
                self.sidebar_dirty = true;
                self.dirty = true;
                self.status_message = format!("Working directory: {}", display_cwd(&cwd));
            }
            SessionEvent::SessionInfoChanged { name } => {
                self.sidebar_dirty = true;
                if let Some(name) = name {
                    self.status_message = format!("Session renamed to {name}");
                } else {
                    self.status_message = "Session name cleared".into();
                }
            }
            SessionEvent::BashExecutionUpdate { delta, .. } => {
                if let Some(Entry::Info { text, .. }) = self.entries.last_mut() {
                    text.push_str(&delta);
                } else {
                    self.info(delta, "info");
                }
            }
            SessionEvent::QueueUpdate {
                steering_items,
                follow_up_items,
            } => {
                self.pending_prompts =
                    merge_pending_prompts(&self.pending_prompts, &steering_items, &follow_up_items);
                if self.status_message.starts_with("Pending:") {
                    self.status_message.clear();
                }
                self.dirty = true;
            }
            SessionEvent::QuestionAsked {
                question_id,
                question,
                options,
            } => {
                self.autocomplete_items.clear();
                self.hover_divider = None;
                self.hover_scrollbar = false;
                self.question_modal = Some(QuestionModal {
                    question_id,
                    question,
                    options,
                    selected: 0,
                    input_mode: false,
                    input: String::new(),
                });
                self.status_message = "Waiting for your answer".into();
                self.dirty = true;
            }
            SessionEvent::QuestionAnswered {
                question_id,
                answer,
                cancelled,
            } => {
                if self
                    .question_modal
                    .as_ref()
                    .is_some_and(|m| m.question_id == question_id)
                {
                    self.question_modal = None;
                    self.question_hit_rows.clear();
                }
                self.pending_question_answer = None;
                if cancelled {
                    self.status_message = "Question cancelled".into();
                } else if let Some(answer) = answer {
                    self.status_message = format!("Answered: {answer}");
                }
                self.dirty = true;
            }
            _ => {}
        }
    }
}

impl TuiApp {
    pub(crate) fn entry_from_view_kind(kind: &ViewItemKind) -> Entry {
        match kind {
            ViewItemKind::User { text, image_count } => Entry::User {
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
}

impl TuiApp {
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
}

impl TuiApp {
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
        if !meta.session_file.is_empty() {
            self.current_session_file = meta.session_file.clone();
        }
        if !meta.session_id.is_empty() && self.current_session_id != meta.session_id {
            self.current_session_id = meta.session_id.clone();
        }
        if let Some(name) = &meta.session_name {
            self.current_session_label = name.clone();
        }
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
}

impl TuiApp {
    pub(crate) fn apply_view_effect(&mut self, effect: ViewEffect) {
        match effect {
            ViewEffect::AgentSettled { aborted } => {
                self.streaming = false;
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
}

impl TuiApp {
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
    }
}

impl TuiApp {
    pub(crate) fn reconcile_optimistic_user(&mut self, text: &str) -> bool {
        let Some(pos) = self
            .optimistic_pending
            .iter()
            .position(|(_, pending_text)| pending_text == text)
        else {
            return false;
        };
        let op_id = self.optimistic_pending.remove(pos).0;
        if let Some(idx) = self
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User { text: t, .. } if t == text))
        {
            self.remove_entry_and_reindex(idx);
        }
        let _ = op_id;
        true
    }
}

impl TuiApp {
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

impl TuiApp {
    pub(crate) fn sync_view_item(&mut self, id: &str) {
        let Some(item) = self.view.item(id).cloned() else {
            if let Some(&idx) = self.view_entry_indices.get(id) {
                self.remove_entry_and_reindex(idx);
            }
            return;
        };
        let entry = Self::entry_from_view_kind(&item.kind);
        let is_streaming_assistant = matches!(
            &item.kind,
            ViewItemKind::Assistant {
                streaming: true,
                ..
            }
        );
        if let Some(&idx) = self.view_entry_indices.get(id)
            && idx < self.entries.len()
        {
            self.entries[idx] = entry;
            if is_streaming_assistant {
                self.current_assistant = Some(idx);
            } else if self.current_assistant == Some(idx)
                && matches!(
                    item.kind,
                    ViewItemKind::Assistant {
                        streaming: false,
                        ..
                    }
                )
            {
                self.current_assistant = None;
            }
            return;
        }
        self.push_view_entry(&item);
    }
}

impl TuiApp {
    pub(crate) fn apply_view_snapshot(&mut self, snapshot: SessionSnapshot) {
        let old_key = self.current_session_key();
        let new_id = snapshot.session_id.clone();
        let new_file = snapshot.meta.session_file.clone();
        let new_key = if !new_id.is_empty() {
            format!("id:{new_id}")
        } else if !new_file.is_empty() {
            format!("file:{new_file}")
        } else {
            String::new()
        };
        let identity_changed = old_key != new_key;
        let session_changed = !old_key.is_empty() && !new_key.is_empty() && old_key != new_key;
        if session_changed {
            self.save_current_session_draft();
        }
        let Ok(view) = SessionViewModel::from_snapshot(snapshot) else {
            return;
        };
        self.view = view;
        self.entries.clear();
        self.view_entry_indices.clear();
        self.compaction_status = None;
        self.current_assistant = None;
        self.fold_overrides.clear();
        self.tool_overrides.clear();
        self.thinking_overrides.clear();
        self.prompt_overrides.clear();
        self.selection = None;
        self.clear_search();
        if identity_changed {
            self.context_usage = ContextUsage::default();
            self.active_skills.clear();
            self.active_mcp.clear();
            self.current_session_label.clear();
        }
        self.current_session_id = self.view.session_id.clone();
        self.current_session_file = self.view.meta.session_file.clone();
        self.apply_view_model_meta();
        if let Some(name) = &self.view.meta.session_name {
            self.current_session_label = name.clone();
        }
        self.workspace_cwd = if self.view.meta.cwd.trim().is_empty() {
            self.workspace_cwd.clone()
        } else {
            self.view.meta.cwd.clone()
        };
        self.streaming = self.view.meta.streaming;
        self.pending_prompts = merge_pending_prompts(
            &[],
            &self.view.meta.steering_items,
            &self.view.meta.follow_up_items,
        );
        self.question_modal = None;
        self.question_hit_rows.clear();
        self.apply_question_meta(self.view.meta.question.clone());
        let items = self.view.items.clone();
        for item in &items {
            self.push_view_entry(item);
        }
        self.set_compaction_status(self.view.meta.compaction.clone());
        self.transcript_dirty = true;
        self.dirty = true;
        self.sidebar_dirty = true;
        self.context_dirty = true;
        self.needs_snapshot = false;
        if session_changed {
            self.restore_current_session_draft();
        }
        // View meta carries model/thinking/cwd/queues, while session-scoped
        // aggregates (active skills/MCP, created timestamp/label) come from
        // get_state; refresh them after every snapshot without blocking here.
        self.spawn_session_bg("state", "session_inspect", Value::Null, None);
    }
}

impl TuiApp {
    pub(crate) fn apply_view_patch(&mut self, patch: SessionPatch) {
        if self.view.session_id.is_empty() {
            self.needs_snapshot = true;
            return;
        }
        if patch.session_id != self.view.session_id {
            return;
        }
        let previous_streaming = self.streaming;
        let previous_question = self.view.meta.question.clone();
        let effects = patch.effects.clone();
        let structural = patch.ops.iter().any(|op| {
            matches!(
                op,
                ViewOp::Upsert { .. }
                    | ViewOp::Remove { .. }
                    | ViewOp::SetToolEnd { .. }
                    | ViewOp::SetMeta { .. }
            )
        });
        let dirty_ids = match self.view.apply_patch(&patch) {
            Ok(dirty) => dirty,
            Err(_) => {
                self.needs_snapshot = true;
                return;
            }
        };
        let transcript_changed = !dirty_ids.is_empty();
        for id in dirty_ids {
            let existed = self.view_entry_indices.contains_key(&id);
            let item = self.view.item(&id).cloned();
            if let Some(item) = item {
                if !existed && let ViewItemKind::User { text, .. } = &item.kind {
                    self.reconcile_optimistic_user(text);
                }
                self.sync_view_item(&id);
            } else if let Some(&idx) = self.view_entry_indices.get(&id) {
                self.remove_entry_and_reindex(idx);
            }
        }
        self.apply_view_meta(previous_streaming, previous_question);
        let stream_changed = previous_streaming != self.streaming;
        for effect in effects {
            self.apply_view_effect(effect);
        }
        if structural {
            self.context_dirty = true;
        }
        // Meta-only patches that do not change visible items or the streaming
        // phase must not rebuild the entire transcript (large histories would
        // otherwise freeze input during the Waiting-for-model transition).
        if transcript_changed || stream_changed {
            self.transcript_dirty = true;
        }
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn handle_view_frame(&mut self, frame: dipi_client::backend::ViewFrame) {
        match frame {
            dipi_client::backend::ViewFrame::Snapshot(snapshot) => {
                self.apply_view_snapshot(snapshot)
            }
            dipi_client::backend::ViewFrame::Patch(patch) => self.apply_view_patch(patch),
            dipi_client::backend::ViewFrame::ResyncRequired { .. } => {
                self.needs_snapshot = true;
                self.dirty = true;
            }
        }
    }
}

impl TuiApp {
    pub(crate) fn handle_tui_message(&mut self, msg: TuiMsg) {
        match msg {
            TuiMsg::Key(key) => self.handle_key(key),
            TuiMsg::Event { session_id, event } => {
                if self.accepts_session_event(session_id.as_deref()) {
                    self.handle_event(event);
                }
            }
            TuiMsg::View(frame) => self.handle_view_frame(frame),
            TuiMsg::Rpc { tag, result } => self.handle_rpc_result(&tag, result),
            TuiMsg::AttachLoaded { path, result } => {
                let _ = path;
                self.apply_attachment_result(result);
            }
            TuiMsg::Reconnected(result) => match result {
                Ok(new_backend) => {
                    self.backend = new_backend;
                    self.connection_lost = false;
                    self.reconnect_attempt = 0;
                    self.next_reconnect_at = None;
                    self.reconnect_in_flight = false;
                    self.connection_lost_message.clear();
                    self.notifications
                        .retain(|n| n.key != NotificationKey::Connection);
                    self.question_modal = None;
                    self.pending_question_answer = None;
                    self.streaming = false;
                    dipi_client::debug_log::log_event("tui", "reconnected", json!({}));
                    self.notify_action("Reconnected", "success");
                    self.sidebar_dirty = true;
                    self.dirty = true;
                    self.spawn_session_bg("state", "session_inspect", Value::Null, None);
                    self.spawn_session_bg("stats", "session_stats", Value::Null, None);
                }
                Err(e) => {
                    self.reconnect_in_flight = false;
                    dipi_client::debug_log::log_event(
                        "tui",
                        "reconnect_failed",
                        json!({"attempt": self.reconnect_attempt, "error": e}),
                    );
                    if self.connection_lost {
                        let exponent = self.reconnect_attempt.saturating_sub(1).min(10);
                        let delay_ms = (1_000u64 << exponent).min(10_000);
                        self.next_reconnect_at = Some(
                            std::time::Instant::now() + std::time::Duration::from_millis(delay_ms),
                        );
                        let message = if self.connection_lost_message.is_empty() {
                            "Connection lost".to_string()
                        } else {
                            format!("Connection lost: {}", self.connection_lost_message)
                        };
                        self.push_notification(
                            NotificationKey::Connection,
                            format!(
                                "{message} — reconnecting (attempt {}, retry in {}s) …",
                                self.reconnect_attempt.saturating_add(1),
                                delay_ms / 1000
                            ),
                            NotificationLevel::Warning,
                            None,
                        );
                        self.dirty = true;
                    } else {
                        self.notify_action(format!("Reconnect failed: {e}"), "error");
                    }
                }
            },
            TuiMsg::ConnectionClosed(message) => self.handle_connection_closed(message),
        }
    }
}

impl TuiApp {
    pub(crate) fn update_tool_result(&mut self, r: &dipi_ai::types::ToolResultMessage) {
        let output_text = r.content_text();
        if let Some(Entry::Tool { status, output, .. }) =
            self.entries.iter_mut().rev().find(|e| match e {
                Entry::Tool { id, .. } => id == &r.tool_call_id,
                _ => false,
            })
        {
            *status = tool_result_status(r.is_error, &output_text).into();
            *output = output_text;
            return;
        }
        self.entries.push(Entry::ToolResult {
            tool_call_id: r.tool_call_id.clone(),
            name: r.tool_name.clone(),
            content: r.content_text(),
            is_error: r.is_error,
        });
    }
}
