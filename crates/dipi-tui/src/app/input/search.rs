use super::*;

impl TuiApp {
    pub(crate) fn ensure_transcript_cache(&mut self) {
        let (cols, _) = terminal_size();
        let cols = cols.max(20);
        let (_, main_w) = self.layout_widths(cols);
        let transcript_w = transcript_content_width(main_w);
        if self.transcript_dirty
            || self.cached_width != transcript_w
            || self.cached_expanded != self.details_expanded
        {
            let mut built = build_transcript_with_all_overrides(
                &self.entries,
                transcript_w,
                self.details_expanded,
                &self.fold_overrides,
                &self.tool_overrides,
                &self.thinking_overrides,
                &self.prompt_overrides,
                self.streaming,
            );
            if let Some(status) = &self.compaction_status
                && let Some(line) = compaction_status_line(status)
            {
                ensure_blank(&mut built.lines);
                built.lines.push(line);
                ensure_blank(&mut built.lines);
            }
            self.cached_rendered = built.lines;
            self.cached_fold_lines = built.fold_lines;
            self.cached_tool_fold_lines = built.tool_fold_lines;
            self.cached_thinking_fold_lines = built.thinking_fold_lines;
            self.cached_prompt_fold_lines = built.prompt_fold_lines;
            self.cached_fold_blocks = built.fold_blocks;
            self.cached_child_folds = built.child_folds;
            self.cached_width = transcript_w;
            self.cached_expanded = self.details_expanded;
            self.cached_activity_status = built.activity_status;
            self.transcript_dirty = false;
            self.search_dirty = true;
        }
    }

    pub(crate) fn update_search_matches(&mut self) {
        if self.search_query.is_empty() {
            self.search_matches.clear();
            self.search_current = None;
            self.search_dirty = false;
            return;
        }
        if !self.search_dirty {
            return;
        }
        self.ensure_transcript_cache();
        self.search_matches = compute_search_matches(
            &self.cached_rendered,
            &self.search_query,
            self.search_case_sensitive,
        );
        if self.search_matches.is_empty() {
            self.search_current = None;
        } else {
            let current = self
                .search_current
                .unwrap_or(0)
                .min(self.search_matches.len() - 1);
            self.search_current = Some(current);
        }
        self.search_dirty = false;
    }

    pub(crate) fn assistant_messages_latest_first(&self) -> Vec<String> {
        self.entries
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::Assistant { blocks, .. } => {
                    let text = blocks
                        .iter()
                        .filter_map(|block| block.as_text())
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    if text.is_empty() { None } else { Some(text) }
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn user_prompts_latest_first(&self) -> Vec<String> {
        self.entries
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::User { text, .. } if !text.is_empty() => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn code_blocks_latest_first(&self) -> Vec<String> {
        let mut blocks_out = Vec::new();
        for entry in self.entries.iter().rev() {
            let Entry::Assistant { blocks, .. } = entry else {
                continue;
            };
            for block in blocks.iter().rev() {
                if let Some(text) = block.as_text() {
                    let mut extracted =
                        dipi_client::presentation::markdown::fenced_code_blocks(text);
                    extracted.reverse();
                    for block in extracted {
                        blocks_out.push(block.code);
                    }
                }
            }
        }
        blocks_out
    }

    pub(crate) fn tool_outputs_latest_first(&self) -> Vec<String> {
        let mut outputs = Vec::new();
        for entry in self.entries.iter().rev() {
            match entry {
                Entry::Tool { output, .. } if !output.is_empty() => {
                    outputs.push(output.clone());
                }
                Entry::ToolResult { content, .. } if !content.is_empty() => {
                    outputs.push(content.clone());
                }
                _ => {}
            }
        }
        outputs
    }

    pub(crate) fn clear_search(&mut self) {
        self.search_query.clear();
        self.search_case_sensitive = false;
        self.search_matches.clear();
        self.search_current = None;
        self.search_dirty = false;
        self.pending_scroll_to_line = None;
    }

    pub(crate) fn show_search_status(&mut self) {
        if self.search_matches.is_empty() {
            self.notify_action(format!("No matches for {}", self.search_query), "info");
        } else {
            let current = self.search_current.unwrap_or(0) + 1;
            let total = self.search_matches.len();
            let suffix = if self.search_case_sensitive {
                " (case-sensitive)"
            } else {
                ""
            };
            self.notify_action(
                format!("Match {current}/{total} for {}{suffix}", self.search_query),
                "info",
            );
        }
    }

    pub(crate) fn set_search(&mut self, query: String, case_sensitive: bool) {
        self.search_query = query;
        self.search_case_sensitive = case_sensitive;
        self.search_current = None;
        self.search_dirty = true;
        self.search_matches.clear();
        self.update_search_matches();
        if let Some(first) = self.search_matches.first() {
            self.pending_scroll_to_line = Some(first.line);
        }
        self.transcript_dirty = true;
        self.dirty = true;
    }

    pub(crate) fn search_ranges_for_line(&self, line_idx: usize) -> Vec<(usize, usize, bool)> {
        let mut ranges = Vec::new();
        for (idx, m) in self.search_matches.iter().enumerate() {
            if m.line == line_idx {
                ranges.push((m.start_col, m.end_col, Some(idx) == self.search_current));
            }
        }
        ranges
    }
}
