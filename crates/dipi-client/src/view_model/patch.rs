use super::*;

impl SessionViewModel {
    pub fn apply_patch(&mut self, patch: &SessionPatch) -> Result<Vec<String>, PatchError> {
        if patch.protocol_version != VIEW_PROTOCOL_VERSION {
            return Err(PatchError::ProtocolVersion(patch.protocol_version));
        }
        if patch.session_id != self.session_id {
            return Err(PatchError::StaleSession {
                expected: self.session_id.clone(),
                got: patch.session_id.clone(),
            });
        }
        if patch.base_revision != self.revision {
            return Err(PatchError::RevisionMismatch {
                expected: self.revision,
                got: patch.base_revision,
            });
        }
        let mut dirty = Vec::new();
        for op in &patch.ops {
            self.apply_op(op, &mut dirty);
        }
        self.revision = patch.revision;
        Ok(dirty)
    }

    pub(crate) fn apply_op(&mut self, op: &ViewOp, dirty: &mut Vec<String>) {
        match op {
            ViewOp::Upsert { item } => {
                self.put_item(item.id.clone(), item.clone(), dirty);
            }
            ViewOp::Remove { item_id } => {
                self.items.retain(|item| item.id != *item_id);
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendText {
                item_id,
                content_index,
                text,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        if *content_index == blocks.len() {
                            blocks.push(ContentBlock::text(""));
                        }
                        if let Some(block) = blocks.get_mut(*content_index) {
                            match block {
                                ContentBlock::Text { text: existing, .. } => {
                                    existing.push_str(text)
                                }
                                other => *other = ContentBlock::text(text.clone()),
                            }
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendThinking {
                item_id,
                content_index,
                text,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        if *content_index == blocks.len() {
                            blocks.push(ContentBlock::thinking(""));
                        }
                        if let Some(block) = blocks.get_mut(*content_index) {
                            match block {
                                ContentBlock::Thinking { thinking, .. } => thinking.push_str(text),
                                other => *other = ContentBlock::thinking(text.clone()),
                            }
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::ToolCallMeta {
                item_id,
                content_index,
                id,
                name,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        if *content_index == blocks.len() {
                            blocks.push(ContentBlock::tool_call("", "", Value::Null));
                        }
                        if let Some(block) = blocks.get_mut(*content_index) {
                            match block {
                                ContentBlock::ToolCall {
                                    id: existing_id,
                                    name: existing_name,
                                    arguments,
                                    ..
                                } => {
                                    if !id.is_empty() {
                                        *existing_id = id.clone();
                                    }
                                    if !name.is_empty() {
                                        *existing_name = name.clone();
                                    }
                                    if !arguments.is_string() {
                                        *arguments = Value::String(String::new());
                                    }
                                }
                                other => {
                                    *other = ContentBlock::tool_call(
                                        id.clone(),
                                        name.clone(),
                                        Value::String(String::new()),
                                    )
                                }
                            }
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendToolArgs {
                item_id,
                content_index,
                delta,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Assistant { blocks, .. } = &mut item.kind {
                        if *content_index == blocks.len() {
                            blocks.push(ContentBlock::tool_call(
                                "",
                                "",
                                Value::String(String::new()),
                            ));
                        }
                        if let Some(block) = blocks.get_mut(*content_index) {
                            match block {
                                ContentBlock::ToolCall { arguments, .. } => {
                                    let mut current = match &*arguments {
                                        Value::String(s) => s.clone(),
                                        other => other.to_string(),
                                    };
                                    current.push_str(delta);
                                    *arguments = Value::String(current);
                                }
                                other => {
                                    *other = ContentBlock::tool_call(
                                        "",
                                        "",
                                        Value::String(delta.clone()),
                                    )
                                }
                            }
                        }
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AssistantTokens {
                item_id,
                tokens,
                streaming,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Assistant {
                        tokens: t,
                        streaming: s,
                        ..
                    } = &mut item.kind
                    {
                        *t = *tokens;
                        *s = *streaming;
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::SetToolOutput { item_id, output } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Tool { output: o, .. } = &mut item.kind {
                        *o = output.clone();
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::AppendToolOutput { item_id, delta } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Tool { output, .. } = &mut item.kind {
                        output.push_str(delta);
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::SetToolEnd {
                item_id,
                status,
                output,
                duration_ms,
            } => {
                if let Some(item) = self.item_mut(item_id) {
                    item.version = item.version.saturating_add(1);
                    if let ViewItemKind::Tool {
                        status: s,
                        output: o,
                        duration_ms: d,
                        ..
                    } = &mut item.kind
                    {
                        *s = status.clone();
                        *o = output.clone();
                        *d = *duration_ms;
                    }
                }
                if !dirty.contains(item_id) {
                    dirty.push(item_id.clone());
                }
            }
            ViewOp::SetMeta { meta } => {
                self.meta = meta.clone();
                self.meta.session_id = self.session_id.clone();
            }
        }
    }

    pub(crate) fn put_item(&mut self, id: String, item: ViewItem, dirty: &mut Vec<String>) {
        if let Some(existing) = self.items.iter_mut().find(|i| i.id == id) {
            *existing = item;
        } else {
            self.items.push(item);
        }
        if !dirty.contains(&id) {
            dirty.push(id);
        }
    }

    pub fn item(&self, id: &str) -> Option<&ViewItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub(crate) fn item_mut(&mut self, id: &str) -> Option<&mut ViewItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    pub(crate) fn bump_or_insert(&mut self, id: String, kind: ViewItemKind) -> ViewItem {
        let version = self
            .items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.version.saturating_add(1))
            .unwrap_or(1);
        ViewItem { id, version, kind }
    }

    pub(crate) fn push_upsert(&mut self, item: ViewItem, ops: &mut Vec<ViewOp>) {
        let mut dirty = Vec::new();
        self.put_item(item.id.clone(), item.clone(), &mut dirty);
        ops.push(ViewOp::Upsert { item });
    }

    pub(crate) fn push_op(&mut self, op: ViewOp, ops: &mut Vec<ViewOp>) {
        let mut dirty = Vec::new();
        self.apply_op(&op, &mut dirty);
        ops.push(op);
    }

    pub(crate) fn push_meta(&mut self, ops: &mut Vec<ViewOp>) {
        self.meta.session_id = self.session_id.clone();
        ops.push(ViewOp::SetMeta {
            meta: self.meta.clone(),
        });
    }
}
