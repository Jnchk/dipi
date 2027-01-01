use super::*;
#[cfg(test)]
use crate::transcript::has_unfinished_tool_call;
#[cfg(test)]
use dipi_ai::types::StopReason;
#[cfg(test)]
use std::collections::BTreeSet;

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
