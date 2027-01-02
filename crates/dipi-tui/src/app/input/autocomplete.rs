use super::*;

impl TuiApp {
    pub(crate) fn clear_autocomplete(&mut self) {
        self.autocomplete_items.clear();
        self.autocomplete_selected = 0;
        self.autocomplete_start = 0;
    }

    pub(crate) fn set_autocomplete(
        &mut self,
        kind: AutocompleteKind,
        start: usize,
        query: &str,
        items: Vec<AutocompleteItem>,
    ) {
        if items.is_empty() {
            self.clear_autocomplete();
            return;
        }
        let query = if kind == AutocompleteKind::Slash {
            query.trim_start_matches('/')
        } else {
            query.trim_start_matches('@')
        };
        let selected = items
            .iter()
            .position(|item| item.value == query)
            .or_else(|| {
                items.iter().position(|item| {
                    item.value.trim_end_matches('/') == query.trim_end_matches('/')
                        && item.value.starts_with(query)
                })
            })
            .unwrap_or(0);
        self.autocomplete_kind = kind;
        self.autocomplete_start = start;
        self.autocomplete_selected = selected;
        self.autocomplete_items = items;
    }

    pub(crate) fn update_autocomplete(&mut self) {
        let row = self.editor.row;
        let col = self.editor.col;
        let line = self.editor.lines.get(row).cloned().unwrap_or_default();
        let col = col.min(line.len());
        let before: String = line[..col].iter().collect();
        let trimmed = before.trim_start();
        if trimmed.starts_with('/') && !trimmed.chars().any(char::is_whitespace) {
            let leading = before
                .chars()
                .count()
                .saturating_sub(trimmed.chars().count());
            let prefix = trimmed[1..].to_string();
            let items = filter_command_items(&self.command_items, &prefix);
            self.set_autocomplete(AutocompleteKind::Slash, leading, &prefix, items);
            return;
        }
        let chars: Vec<char> = before.chars().collect();
        let mut start = chars.len();
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        let token: String = chars[start..].iter().collect();
        if let Some(query) = token.strip_prefix('@') {
            let items = filter_file_items(&self.workspace_dirs, &self.workspace_files, query, true);
            self.set_autocomplete(AutocompleteKind::File, start, query, items);
            return;
        }
        if !token.is_empty() && (token.contains('/') || token.starts_with('.')) {
            let items =
                filter_file_items(&self.workspace_dirs, &self.workspace_files, &token, false);
            self.set_autocomplete(AutocompleteKind::File, start, &token, items);
            return;
        }
        self.clear_autocomplete();
    }

    pub(crate) fn accept_autocomplete(&mut self) {
        let Some(item) = self
            .autocomplete_items
            .get(self.autocomplete_selected)
            .cloned()
        else {
            self.clear_autocomplete();
            return;
        };
        let kind = self.autocomplete_kind;
        let start = self.autocomplete_start;
        let row = self.editor.row;
        if row >= self.editor.lines.len() {
            self.clear_autocomplete();
            return;
        }
        let col = self.editor.col.min(self.editor.lines[row].len());
        if start <= col {
            let replacement = if kind == AutocompleteKind::Slash {
                format!("/{} ", item.value)
            } else if item.is_dir {
                item.value.clone()
            } else {
                format!("{} ", item.value)
            };
            let mut token_end = col;
            while token_end < self.editor.lines[row].len()
                && !self.editor.lines[row][token_end].is_whitespace()
            {
                token_end += 1;
            }
            let mut splice_end = token_end;
            if replacement.ends_with(' ')
                && splice_end < self.editor.lines[row].len()
                && self.editor.lines[row][splice_end].is_whitespace()
            {
                splice_end += 1;
            }
            let replacement_chars: Vec<char> = replacement.chars().collect();
            let new_col = start + replacement_chars.len();
            self.editor.record_undo();
            self.editor.lines[row].splice(start..splice_end, replacement_chars);
            self.editor.col = new_col;
        }
        self.clear_autocomplete();
        self.dirty = true;
        if kind == AutocompleteKind::File && item.is_dir {
            self.update_autocomplete();
        }
    }
}
