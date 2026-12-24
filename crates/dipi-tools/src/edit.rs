use crate::types::{ToolContext, ToolResult, UpdateCallback};
use crate::write::resolve_to_cwd;
use async_trait::async_trait;
use dipi_ai::{CancelToken, ContentBlock};
use serde_json::{Value, json};

pub fn normalize_to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn normalize_for_fuzzy(text: &str) -> String {
    text.split('\n')
        .map(|l| l.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
        .replace(['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'], "'")
        .replace(['\u{201C}', '\u{201D}', '\u{201E}', '\u{201F}'], "\"")
        .replace(
            [
                '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}',
            ],
            "-",
        )
        .replace(
            [
                '\u{00A0}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}',
                '\u{2008}', '\u{2009}', '\u{200A}', '\u{202F}', '\u{205F}', '\u{3000}',
            ],
            " ",
        )
}

fn split_bom(s: &str) -> (&str, &str) {
    match s.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", s),
    }
}

fn prepare_edit_arguments(mut input: Value) -> Value {
    let Some(obj) = input.as_object_mut() else {
        return input;
    };
    if let Some(Value::String(s)) = obj.get("edits").cloned() {
        if let Ok(parsed) = serde_json::from_str::<Value>(&s) {
            if parsed.is_array() {
                obj.insert("edits".into(), parsed);
            } else if is_single_edit(&parsed) {
                obj.insert("edits".into(), Value::Array(vec![parsed]));
            }
        }
    } else if let Some(edits) = obj.get("edits").cloned()
        && is_single_edit(&edits)
    {
        obj.insert("edits".into(), Value::Array(vec![edits]));
    }
    let old_legacy = obj
        .get("oldText")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let new_legacy = obj
        .get("newText")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    if let (Some(old), Some(new)) = (old_legacy, new_legacy) {
        let mut edits = obj
            .get("edits")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        edits.push(json!({"oldText": old, "newText": new}));
        obj.remove("oldText");
        obj.remove("newText");
        obj.insert("edits".into(), Value::Array(edits));
    }
    input
}

fn is_single_edit(v: &Value) -> bool {
    v.get("oldText").and_then(|x| x.as_str()).is_some()
        && v.get("newText").and_then(|x| x.as_str()).is_some()
}

#[derive(Debug, Clone)]
struct Edit {
    old_text: String,
    new_text: String,
}

fn fuzzy_find(content: &str, old: &str) -> Option<(usize, usize, bool)> {
    if let Some(idx) = content.find(old) {
        return Some((idx, old.len(), false));
    }
    let fc = normalize_for_fuzzy(content);
    let fo = normalize_for_fuzzy(old);
    fc.find(&fo).map(|idx| (idx, fo.len(), true))
}

fn count_occurrences(content: &str, old: &str) -> usize {
    let fuzzy_content = normalize_for_fuzzy(content);
    let fuzzy_old = normalize_for_fuzzy(old);
    if fuzzy_old.is_empty() {
        return 0;
    }
    fuzzy_content.matches(&fuzzy_old).count()
}

fn not_found(path: &str, idx: usize, total: usize) -> String {
    if total == 1 {
        format!(
            "Could not find the exact text in {path}. The old text must match exactly including all whitespace and newlines."
        )
    } else {
        format!(
            "Could not find edits[{idx}] in {path}. The oldText must match exactly including all whitespace and newlines."
        )
    }
}

fn duplicate(path: &str, idx: usize, total: usize, occurrences: usize) -> String {
    if total == 1 {
        format!(
            "Found {occurrences} occurrences of the text in {path}. The text must be unique. Please provide more context to make it unique."
        )
    } else {
        format!(
            "Found {occurrences} occurrences of edits[{idx}] in {path}. Each oldText must be unique. Please provide more context to make it unique."
        )
    }
}

struct MatchedEdit {
    edit_index: usize,
    match_index: usize,
    match_length: usize,
    new_text: String,
}

fn apply_edits(normalized_content: &str, edits: &[Edit], path: &str) -> Result<String, String> {
    let normalized_edits: Vec<Edit> = edits
        .iter()
        .map(|e| Edit {
            old_text: normalize_to_lf(&e.old_text),
            new_text: normalize_to_lf(&e.new_text),
        })
        .collect();
    for (i, e) in normalized_edits.iter().enumerate() {
        if e.old_text.is_empty() {
            return Err(if normalized_edits.len() == 1 {
                format!("oldText must not be empty in {path}.")
            } else {
                format!("edits[{i}].oldText must not be empty in {path}.")
            });
        }
    }
    let initial_matches: Vec<Option<(usize, usize, bool)>> = normalized_edits
        .iter()
        .map(|e| fuzzy_find(normalized_content, &e.old_text))
        .collect();
    let used_fuzzy = initial_matches
        .iter()
        .any(|m| matches!(m, Some((_, _, true))));
    let base = if used_fuzzy {
        normalize_for_fuzzy(normalized_content)
    } else {
        normalized_content.to_string()
    };
    let mut matched = Vec::new();
    for (i, edit) in normalized_edits.iter().enumerate() {
        let Some((idx, len, _)) = fuzzy_find(&base, &edit.old_text) else {
            return Err(not_found(path, i, normalized_edits.len()));
        };
        let occ = count_occurrences(&base, &edit.old_text);
        if occ > 1 {
            return Err(duplicate(path, i, normalized_edits.len(), occ));
        }
        matched.push(MatchedEdit {
            edit_index: i,
            match_index: idx,
            match_length: len,
            new_text: edit.new_text.clone(),
        });
    }
    matched.sort_by_key(|m| m.match_index);
    for pair in matched.windows(2) {
        if pair[0].match_index + pair[0].match_length > pair[1].match_index {
            return Err(format!(
                "edits[{}] and edits[{}] overlap in {path}. Merge them into one edit or target disjoint regions.",
                pair[0].edit_index, pair[1].edit_index
            ));
        }
    }
    let mut result = base.clone();
    for m in matched.iter().rev() {
        result.replace_range(m.match_index..m.match_index + m.match_length, &m.new_text);
    }
    if result == base {
        return Err(if normalized_edits.len() == 1 {
            format!(
                "No changes made to {path}. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected."
            )
        } else {
            format!("No changes made to {path}. The replacements produced identical content.")
        });
    }
    Ok(result)
}

fn split_lines_keep(content: &str) -> Vec<&str> {
    if content.is_empty() {
        return vec![];
    }
    let mut v: Vec<&str> = content.split('\n').collect();
    if content.ends_with('\n') {
        v.pop();
    }
    v
}

fn diff_lines(old: &str, new: &str) -> Vec<(char, usize, usize, String)> {
    let old_lines = split_lines_keep(old);
    let new_lines = split_lines_keep(new);
    let n = old_lines.len();
    let m = new_lines.len();
    // Limit O(n*m) memory for huge files.
    if n * m > 4_000_000 {
        let mut out = Vec::new();
        for (i, l) in old_lines.iter().enumerate() {
            out.push(('-', i + 1, 0, l.to_string()));
        }
        for (i, l) in new_lines.iter().enumerate() {
            out.push(('+', 0, i + 1, l.to_string()));
        }
        return out;
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if old_lines[i] == new_lines[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old_lines[i] == new_lines[j] {
            out.push((' ', i + 1, j + 1, old_lines[i].to_string()));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(('-', i + 1, 0, old_lines[i].to_string()));
            i += 1;
        } else {
            out.push(('+', 0, j + 1, new_lines[j].to_string()));
            j += 1;
        }
    }
    while i < n {
        out.push(('-', i + 1, 0, old_lines[i].to_string()));
        i += 1;
    }
    while j < m {
        out.push(('+', 0, j + 1, new_lines[j].to_string()));
        j += 1;
    }
    out
}

fn generate_details(path: &str, old: &str, new: &str) -> (String, String, Option<usize>) {
    let rows = diff_lines(old, new);
    let max_line = old.split('\n').count().max(new.split('\n').count());
    let width = max_line.to_string().len();
    let mut diff_out = Vec::new();
    let mut first_changed: Option<usize> = None;
    // Show all context for simplicity (Pi trims to 4 lines around changes; this is still informative).
    for (kind, old_n, new_n, line) in &rows {
        match kind {
            '+' => {
                if first_changed.is_none() {
                    first_changed = Some(*new_n);
                }
                diff_out.push(format!("+{:>width$} {line}", new_n, width = width));
            }
            '-' => {
                diff_out.push(format!("-{:>width$} {line}", old_n, width = width));
            }
            _ => {
                diff_out.push(format!(" {:>width$} {line}", new_n, width = width));
            }
        }
    }
    let mut patch = format!("--- {path}\n+++ {path}\n");
    patch.push_str(&format!(
        "@@ -1,{} +1,{} @@\n",
        old.split('\n').count(),
        new.split('\n').count()
    ));
    for (kind, _, _, line) in &rows {
        patch.push(*kind);
        patch.push_str(line);
        patch.push('\n');
    }
    (diff_out.join("\n"), patch, first_changed)
}

pub struct EditTool;

#[async_trait]
impl crate::Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }
    fn label(&self) -> &str {
        "edit"
    }
    fn description(&self) -> &str {
        "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes."
    }
    fn prompt_snippet(&self) -> &str {
        "Make precise file edits with exact text replacement, including multiple disjoint edits in one call"
    }
    fn guidelines(&self) -> Vec<String> {
        vec![
            "Use edit for targeted changes. Batch changes to one file in a single call.".into(),
            "Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping; merge nearby changes without including large unchanged regions.".into(),
        ]
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the file to edit (relative or absolute)"},
                "edits": {
                    "type": "array",
                    "description": "One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "oldText": {"type": "string", "description": "Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call."},
                            "newText": {"type": "string", "description": "Replacement text for this targeted edit."}
                        },
                        "required": ["oldText", "newText"]
                    }
                }
            },
            "required": ["path", "edits"]
        })
    }
    fn prepare_arguments(&self, args: Value) -> Value {
        prepare_edit_arguments(args)
    }
    async fn execute(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancelToken,
        _on_update: Option<UpdateCallback>,
    ) -> Result<ToolResult, String> {
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        let args = prepare_edit_arguments(args);
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Validation failed: path is required".to_string())?
            .to_string();
        let edits_json = args
            .get("edits")
            .and_then(|v| v.as_array())
            .ok_or_else(|| {
                "Edit tool input is invalid. edits must contain at least one replacement."
                    .to_string()
            })?;
        if edits_json.is_empty() {
            return Err(
                "Edit tool input is invalid. edits must contain at least one replacement.".into(),
            );
        }
        let mut edits = Vec::new();
        for e in edits_json {
            let old_text = e
                .get("oldText")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Validation failed: edits[].oldText is required".to_string())?
                .to_string();
            let new_text = e
                .get("newText")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Validation failed: edits[].newText is required".to_string())?
                .to_string();
            edits.push(Edit { old_text, new_text });
        }
        let cwd = if ctx.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| ".".into())
        } else {
            ctx.cwd.clone()
        };
        let abs = resolve_to_cwd(&path, &cwd);
        if !abs.exists() {
            return Err(format!(
                "Could not edit file: {path}. ENOENT: no such file or directory, access '{}'.",
                abs.display()
            ));
        }
        let raw = std::fs::read(&abs).map_err(|e| format!("Could not edit file: {path}. {e}."))?;
        let raw_str = String::from_utf8_lossy(&raw).into_owned();
        let (bom, text) = split_bom(&raw_str);
        let normalized = normalize_to_lf(text);
        let new_normalized = apply_edits(&normalized, &edits, &path)?;
        // Preserve CRLF files by converting all line endings back.
        let had_crlf = text.contains("\r\n");
        let final_content = if had_crlf {
            format!("{bom}{}", new_normalized.replace('\n', "\r\n"))
        } else if text.contains('\r') && !text.contains('\n') {
            format!("{bom}{}", new_normalized.replace('\n', "\r"))
        } else {
            format!("{bom}{new_normalized}")
        };
        let (diff, patch, first_changed_line) =
            generate_details(&path, &normalized, &new_normalized);
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        std::fs::write(&abs, final_content.as_bytes())
            .map_err(|e| format!("Could not write file: {e}"))?;
        let mut details = serde_json::Map::new();
        details.insert("diff".into(), json!(diff));
        details.insert("patch".into(), json!(patch));
        if let Some(line) = first_changed_line {
            details.insert("firstChangedLine".into(), json!(line));
        }
        Ok(ToolResult {
            content: vec![ContentBlock::text(format!(
                "Successfully replaced {} block(s) in {path}.",
                edits.len()
            ))],
            details: Some(Value::Object(details)),
            ..Default::default()
        })
    }
}
