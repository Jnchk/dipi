use super::*;
use std::collections::BTreeSet;

impl SessionViewModel {
    pub fn new(session_id: impl Into<String>) -> Self {
        let session_id = session_id.into();
        Self {
            session_id,
            revision: 0,
            items: Vec::new(),
            meta: ViewMeta::default(),
            next_seq: 1,
            active_assistant: None,
            last_tool_preview: std::collections::HashMap::new(),
        }
    }

    pub fn seed_from_history(
        session_id: &str,
        messages: &[AgentMessage],
        live: &LiveState,
        state: &Value,
    ) -> Self {
        let mut view = Self::new(session_id);
        view.meta = meta_from_state(state, session_id);
        view.meta.streaming = live.streaming || live.assistant.is_some() || !live.tools.is_empty();
        for (idx, msg) in messages.iter().enumerate() {
            if let Some(item) = message_to_view_item(msg, idx + 1) {
                view.items.push(item);
            }
        }
        view.next_seq = (messages.len() as u64).saturating_add(1);
        if let Some(assistant) = &live.assistant {
            let id = view.alloc_id();
            view.items.push(ViewItem {
                id: id.clone(),
                version: 1,
                kind: ViewItemKind::Assistant {
                    blocks: assistant.content.clone(),
                    stop_reason: assistant.stop_reason,
                    error_message: assistant.error_message.clone(),
                    streaming: true,
                    tokens: assistant.usage.total(),
                },
            });
            view.active_assistant = Some(id);
        }
        let completed: BTreeSet<String> = messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ToolResult(r) => Some(r.tool_call_id.clone()),
                _ => None,
            })
            .collect();
        for tool in &live.tools {
            if completed.contains(&tool.tool_call_id) {
                continue;
            }
            let output = event_result_text(&tool.output);
            let id = format!("tool:{}", tool.tool_call_id);
            view.items.push(ViewItem {
                id,
                version: 1,
                kind: ViewItemKind::Tool {
                    tool_call_id: tool.tool_call_id.clone(),
                    name: tool.tool_name.clone(),
                    args: tool.args.clone(),
                    status: tool.status.clone(),
                    output,
                    duration_ms: tool.duration_ms,
                },
            });
        }
        view.meta.steering_items = live.steering_items.clone();
        view.meta.follow_up_items = live.follow_up_items.clone();
        if let Some(q) = &live.question {
            view.meta.question = Some(ViewQuestion {
                question_id: q.question_id.clone(),
                question: q.question.clone(),
                options: q.options.clone(),
            });
        }
        view.meta.compaction = live.compaction.clone();
        view
    }

    pub(crate) fn alloc_id(&mut self) -> String {
        let id = format!("m:{}", self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);
        id
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let mut meta = self.meta.clone();
        meta.session_id = self.session_id.clone();
        SessionSnapshot {
            protocol_version: VIEW_PROTOCOL_VERSION,
            session_id: self.session_id.clone(),
            revision: self.revision,
            items: self.items.clone(),
            meta,
        }
    }

    pub fn from_snapshot(snapshot: SessionSnapshot) -> Result<Self, PatchError> {
        if snapshot.protocol_version != VIEW_PROTOCOL_VERSION {
            return Err(PatchError::ProtocolVersion(snapshot.protocol_version));
        }
        let mut view = Self::new(snapshot.session_id.clone());
        view.revision = snapshot.revision;
        view.meta = snapshot.meta;
        view.meta.session_id = snapshot.session_id.clone();
        let max_seq = snapshot
            .items
            .iter()
            .filter_map(|item| item.id.strip_prefix("m:"))
            .filter_map(|n| n.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        view.next_seq = max_seq.saturating_add(1);
        view.active_assistant = snapshot
            .items
            .iter()
            .rev()
            .find(|item| {
                matches!(
                    item.kind,
                    ViewItemKind::Assistant {
                        streaming: true,
                        ..
                    }
                )
            })
            .map(|item| item.id.clone());
        view.items = snapshot.items;
        Ok(view)
    }

    pub(crate) fn replace_items_from_messages(
        &mut self,
        messages: &[AgentMessage],
        tokens_before: u64,
        tokens_after: Option<u64>,
        ops: &mut Vec<ViewOp>,
    ) {
        for item in &self.items {
            ops.push(ViewOp::Remove {
                item_id: item.id.clone(),
            });
        }
        let mut items = Vec::new();
        for (idx, message) in messages.iter().enumerate() {
            if let Some(mut item) = message_to_view_item(message, idx + 1) {
                if let ViewItemKind::CompactionSummary {
                    tokens_before: before,
                    tokens_after: after,
                    ..
                } = &mut item.kind
                {
                    *before = tokens_before;
                    *after = tokens_after;
                }
                items.push(item);
            }
        }
        self.next_seq = (messages.len() as u64).saturating_add(1);
        self.active_assistant = None;
        self.last_tool_preview.clear();
        self.items = items;
        for item in &self.items {
            ops.push(ViewOp::Upsert { item: item.clone() });
        }
    }
}
