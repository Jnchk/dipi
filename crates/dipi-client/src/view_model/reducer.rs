use super::*;
use crate::presentation::tool_summary::tool_result_status;

impl SessionViewModel {
    pub fn record_event(&mut self, event: &SessionEvent) -> (Vec<ViewOp>, Vec<ViewEffect>) {
        let mut ops = Vec::new();
        let mut effects = Vec::new();
        self.record_agent_event(event, &mut ops, &mut effects);
        self.record_message_event(event, &mut ops, &mut effects);
        self.record_tool_event(event, &mut ops, &mut effects);
        self.record_meta_event(event, &mut ops, &mut effects);
        (ops, effects)
    }

    fn record_agent_event(
        &mut self,
        event: &SessionEvent,
        ops: &mut Vec<ViewOp>,
        effects: &mut Vec<ViewEffect>,
    ) {
        match event {
            SessionEvent::AgentStart => {
                self.meta.streaming = true;
                self.push_meta(ops);
            }
            SessionEvent::AgentSettled { aborted } => {
                self.meta.streaming = false;
                self.active_assistant = None;
                self.last_tool_preview.clear();
                self.push_meta(ops);
                effects.push(ViewEffect::AgentSettled { aborted: *aborted });
            }
            SessionEvent::TurnStart => {
                self.meta.streaming = true;
                self.push_meta(ops);
            }
            _ => {}
        }
    }

    fn record_message_event(
        &mut self,
        event: &SessionEvent,
        ops: &mut Vec<ViewOp>,
        _effects: &mut Vec<ViewEffect>,
    ) {
        match event {
            SessionEvent::MessageStart { message } => match message {
                AgentMessage::User(u) => {
                    let images = match &u.content {
                        MessageContent::Blocks(blocks) => {
                            blocks.iter().filter(|b| b.is_image()).count()
                        }
                        MessageContent::Text(_) => 0,
                    };
                    let id = self.alloc_id();
                    let item = self.bump_or_insert(
                        id,
                        ViewItemKind::User {
                            text: u.content.text(),
                            image_count: images,
                            client_op_id: user_client_op_id(u),
                        },
                    );
                    self.push_upsert(item, ops);
                }
                AgentMessage::Assistant(a) => {
                    let id = self.alloc_id();
                    let tokens = a.usage.total();
                    let item = self.bump_or_insert(
                        id.clone(),
                        ViewItemKind::Assistant {
                            blocks: a.content.clone(),
                            stop_reason: a.stop_reason,
                            error_message: a.error_message.clone(),
                            streaming: true,
                            tokens,
                        },
                    );
                    self.active_assistant = Some(id);
                    self.push_upsert(item, ops);
                }
                AgentMessage::ToolResult(r) => {
                    self.record_tool_result(r, ops);
                }
                _ => {}
            },
            SessionEvent::MessageUpdate { message, event } => {
                let Some(item_id) = self.active_assistant.clone().or_else(|| {
                    self.items.iter().rev().find_map(|item| match &item.kind {
                        ViewItemKind::Assistant {
                            streaming: true, ..
                        } => Some(item.id.clone()),
                        _ => None,
                    })
                }) else {
                    return;
                };
                self.active_assistant = Some(item_id.clone());
                let tokens = message.usage.total();
                let current_tokens = self
                    .item(&item_id)
                    .and_then(|item| match &item.kind {
                        ViewItemKind::Assistant { tokens, .. } => Some(*tokens),
                        _ => None,
                    })
                    .unwrap_or(0);
                if tokens != current_tokens {
                    self.push_op(
                        ViewOp::AssistantTokens {
                            item_id: item_id.clone(),
                            tokens,
                            streaming: true,
                        },
                        ops,
                    );
                }
                match event {
                    dipi_ai::types::AssistantStreamEvent::TextDelta {
                        content_index,
                        delta,
                        ..
                    } => {
                        if !delta.is_empty() {
                            self.push_op(
                                ViewOp::AppendText {
                                    item_id,
                                    content_index: *content_index,
                                    text: delta.clone(),
                                },
                                ops,
                            );
                        }
                    }
                    dipi_ai::types::AssistantStreamEvent::ThinkingDelta {
                        content_index,
                        delta,
                        ..
                    } => {
                        if !delta.is_empty() {
                            self.push_op(
                                ViewOp::AppendThinking {
                                    item_id,
                                    content_index: *content_index,
                                    text: delta.clone(),
                                },
                                ops,
                            );
                        }
                    }
                    dipi_ai::types::AssistantStreamEvent::ToolcallStart {
                        content_index,
                        partial,
                    }
                    | dipi_ai::types::AssistantStreamEvent::ToolcallEnd {
                        content_index,
                        partial,
                    } => {
                        if let Some(ContentBlock::ToolCall { id, name, .. }) =
                            partial.content.get(*content_index)
                        {
                            self.push_op(
                                ViewOp::ToolCallMeta {
                                    item_id,
                                    content_index: *content_index,
                                    id: id.clone(),
                                    name: name.clone(),
                                },
                                ops,
                            );
                        }
                    }
                    dipi_ai::types::AssistantStreamEvent::ToolcallDelta {
                        content_index,
                        delta,
                        partial,
                    } => {
                        if let Some(ContentBlock::ToolCall { id, name, .. }) =
                            partial.content.get(*content_index)
                        {
                            self.push_op(
                                ViewOp::ToolCallMeta {
                                    item_id: item_id.clone(),
                                    content_index: *content_index,
                                    id: id.clone(),
                                    name: name.clone(),
                                },
                                ops,
                            );
                        }
                        if !delta.is_empty() {
                            self.push_op(
                                ViewOp::AppendToolArgs {
                                    item_id,
                                    content_index: *content_index,
                                    delta: delta.clone(),
                                },
                                ops,
                            );
                        }
                    }
                    _ => {}
                }
            }
            SessionEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(a) => {
                    let id = self
                        .active_assistant
                        .take()
                        .or_else(|| {
                            self.items.iter().rev().find_map(|item| match item.kind {
                                ViewItemKind::Assistant { .. } => Some(item.id.clone()),
                                _ => None,
                            })
                        })
                        .unwrap_or_else(|| self.alloc_id());
                    let item = self.bump_or_insert(
                        id,
                        ViewItemKind::Assistant {
                            blocks: a.content.clone(),
                            stop_reason: a.stop_reason,
                            error_message: a.error_message.clone(),
                            streaming: false,
                            tokens: a.usage.total(),
                        },
                    );
                    self.push_upsert(item, ops);
                }
                AgentMessage::User(u) => {
                    let images = match &u.content {
                        MessageContent::Blocks(blocks) => {
                            blocks.iter().filter(|b| b.is_image()).count()
                        }
                        MessageContent::Text(_) => 0,
                    };
                    let text = u.content.text();
                    if let Some(item) = self
                        .items
                        .iter()
                        .rev()
                        .find(|item| matches!(item.kind, ViewItemKind::User { .. }))
                        && let ViewItemKind::User {
                            text: existing_text,
                            image_count,
                            client_op_id,
                        } = &item.kind
                        && (*existing_text != text || *image_count != images)
                    {
                        let mut updated = item.clone();
                        updated.version = updated.version.saturating_add(1);
                        updated.kind = ViewItemKind::User {
                            text,
                            image_count: images,
                            client_op_id: client_op_id.clone(),
                        };
                        self.push_upsert(updated, ops);
                    }
                }
                AgentMessage::ToolResult(r) => {
                    self.record_tool_result(r, ops);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn record_tool_event(
        &mut self,
        event: &SessionEvent,
        ops: &mut Vec<ViewOp>,
        _effects: &mut Vec<ViewEffect>,
    ) {
        match event {
            SessionEvent::ToolExecutionStart {
                tool_call_id,
                tool_name,
                args,
            } => {
                let id = format!("tool:{tool_call_id}");
                let item = self.bump_or_insert(
                    id,
                    ViewItemKind::Tool {
                        tool_call_id: tool_call_id.clone(),
                        name: tool_name.clone(),
                        args: args.clone(),
                        status: "running".into(),
                        output: String::new(),
                        duration_ms: None,
                    },
                );
                self.last_tool_preview.remove(tool_call_id);
                self.push_upsert(item, ops);
            }
            SessionEvent::ToolExecutionUpdate {
                tool_call_id,
                partial_result,
                ..
            } => {
                let id = format!("tool:{tool_call_id}");
                let output = event_result_text(partial_result);
                if self.item(&id).is_none() {
                    let item = self.bump_or_insert(
                        id.clone(),
                        ViewItemKind::Tool {
                            tool_call_id: tool_call_id.clone(),
                            name: String::new(),
                            args: Value::Null,
                            status: "running".into(),
                            output: String::new(),
                            duration_ms: None,
                        },
                    );
                    self.push_upsert(item, ops);
                }
                let previous = self.last_tool_preview.get(tool_call_id).cloned();
                if let Some(prev) = previous
                    && output.starts_with(&prev)
                    && output.len() > prev.len()
                {
                    let delta = output[prev.len()..].to_string();
                    self.last_tool_preview.insert(tool_call_id.clone(), output);
                    self.push_op(ViewOp::AppendToolOutput { item_id: id, delta }, ops);
                } else {
                    self.last_tool_preview
                        .insert(tool_call_id.clone(), output.clone());
                    self.push_op(
                        ViewOp::SetToolOutput {
                            item_id: id,
                            output,
                        },
                        ops,
                    );
                }
            }
            SessionEvent::ToolExecutionEnd {
                tool_call_id,
                tool_name,
                result,
                is_error,
                duration_ms,
            } => {
                self.last_tool_preview.remove(tool_call_id);
                let id = format!("tool:{tool_call_id}");
                let output = event_result_text(result);
                let status = tool_result_status(*is_error, &output).to_string();
                if self.item(&id).is_none() {
                    let item = self.bump_or_insert(
                        id.clone(),
                        ViewItemKind::Tool {
                            tool_call_id: tool_call_id.clone(),
                            name: tool_name.clone(),
                            args: Value::Null,
                            status: "running".into(),
                            output: String::new(),
                            duration_ms: None,
                        },
                    );
                    self.push_upsert(item, ops);
                }
                self.push_op(
                    ViewOp::SetToolEnd {
                        item_id: id,
                        status,
                        output,
                        duration_ms: *duration_ms,
                    },
                    ops,
                );
            }
            _ => {}
        }
    }

    fn record_meta_event(
        &mut self,
        event: &SessionEvent,
        ops: &mut Vec<ViewOp>,
        effects: &mut Vec<ViewEffect>,
    ) {
        match event {
            SessionEvent::QueueUpdate {
                steering_items,
                follow_up_items,
            } => {
                self.meta.steering_items = steering_items.clone();
                self.meta.follow_up_items = follow_up_items.clone();
                self.push_meta(ops);
            }
            SessionEvent::SessionInfoChanged { name } => {
                self.meta.session_name = name.clone();
                self.push_meta(ops);
                effects.push(ViewEffect::SessionInfoChanged { name: name.clone() });
            }
            SessionEvent::ThinkingLevelChanged { level } => {
                self.meta.thinking_level = Some(level.clone());
                self.push_meta(ops);
                effects.push(ViewEffect::ThinkingLevelChanged {
                    level: level.clone(),
                });
            }
            SessionEvent::ModelChanged { model } => {
                self.meta.model = serde_json::to_value(model).ok();
                self.push_meta(ops);
            }
            SessionEvent::CompactionStart { reason } => {
                self.meta.is_compacting = true;
                self.meta.compaction = Some(CompactionStatus {
                    id: CompactionStatus::new_id(),
                    reason: reason.clone(),
                    status: "running".into(),
                    tokens_before: None,
                    tokens_after: None,
                    error_message: None,
                });
                self.push_meta(ops);
                effects.push(ViewEffect::CompactionChanged);
            }
            SessionEvent::CompactionEnd {
                reason,
                result,
                aborted,
                error_message,
                ..
            } => {
                let id = self
                    .meta
                    .compaction
                    .as_ref()
                    .map(|c| c.id.clone())
                    .unwrap_or_else(CompactionStatus::new_id);
                let status = if result.is_some() {
                    "done"
                } else if *aborted {
                    "cancelled"
                } else {
                    "error"
                };
                self.meta.is_compacting = false;
                self.meta.compaction = Some(CompactionStatus {
                    id,
                    reason: reason.clone(),
                    status: status.into(),
                    tokens_before: result.as_ref().map(|r| r.tokens_before),
                    tokens_after: result.as_ref().and_then(|r| r.estimated_tokens_after),
                    error_message: error_message.clone(),
                });
                self.push_meta(ops);
                if let Some(result) = result {
                    if !result.context_messages.is_empty() {
                        self.replace_items_from_messages(
                            &result.context_messages,
                            result.tokens_before,
                            result.estimated_tokens_after,
                            ops,
                        );
                    } else {
                        let item_id = self.alloc_id();
                        let item = self.bump_or_insert(
                            item_id,
                            ViewItemKind::CompactionSummary {
                                summary: result.summary.clone(),
                                tokens_before: result.tokens_before,
                                tokens_after: result.estimated_tokens_after,
                            },
                        );
                        self.push_upsert(item, ops);
                    }
                }
                effects.push(ViewEffect::CompactionChanged);
            }
            SessionEvent::AutoRetryStart {
                attempt,
                max_attempts,
                delay_ms,
                error_message,
            } => effects.push(ViewEffect::AutoRetryStart {
                attempt: *attempt,
                max_attempts: *max_attempts,
                delay_ms: *delay_ms,
                error_message: error_message.clone(),
            }),
            SessionEvent::AutoRetryEnd {
                success,
                attempt,
                final_error,
            } => effects.push(ViewEffect::AutoRetryEnd {
                success: *success,
                attempt: *attempt,
                final_error: final_error.clone(),
            }),
            SessionEvent::BashExecutionUpdate { delta, .. } => {
                effects.push(ViewEffect::BashExecutionUpdate {
                    delta: delta.clone(),
                });
            }
            SessionEvent::CwdChanged { cwd } => {
                self.meta.cwd = cwd.clone();
                self.push_meta(ops);
                effects.push(ViewEffect::CwdChanged { cwd: cwd.clone() });
            }
            SessionEvent::QuestionAsked {
                question_id,
                question,
                options,
            } => {
                self.meta.question = Some(ViewQuestion {
                    question_id: question_id.clone(),
                    question: question.clone(),
                    options: options.clone(),
                });
                self.push_meta(ops);
            }
            SessionEvent::QuestionAnswered {
                answer, cancelled, ..
            } => {
                self.meta.question = None;
                self.push_meta(ops);
                effects.push(ViewEffect::QuestionAnswered {
                    answer: answer.clone(),
                    cancelled: *cancelled,
                });
            }
            _ => {}
        }
    }

    pub(crate) fn record_tool_result(
        &mut self,
        r: &dipi_ai::types::ToolResultMessage,
        ops: &mut Vec<ViewOp>,
    ) {
        let text = r.content_text();
        let id = format!("tool:{}", r.tool_call_id);
        if let Some(existing) = self.items.iter_mut().find(|i| i.id == id) {
            existing.version = existing.version.saturating_add(1);
            if let ViewItemKind::Tool { status, output, .. } = &mut existing.kind {
                *status = tool_result_status(r.is_error, &text).to_string();
                *output = text;
            }
            let item = existing.clone();
            ops.push(ViewOp::Upsert { item });
        } else {
            let id = format!("tr:{}", r.tool_call_id);
            let item = self.bump_or_insert(
                id,
                ViewItemKind::ToolResult {
                    tool_call_id: r.tool_call_id.clone(),
                    name: r.tool_name.clone(),
                    content: text,
                    is_error: r.is_error,
                },
            );
            self.push_upsert(item, ops);
        }
    }
}
