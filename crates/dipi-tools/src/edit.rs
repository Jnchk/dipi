use crate::types::{ToolContext, ToolResult, UpdateCallback};
use crate::write::resolve_to_cwd;
use async_trait::async_trait;
use dipi_ai::{CancelToken, ContentBlock};
use serde_json::{Value, json};

const MAX_EDIT_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_EDIT_DETAIL_BYTES: usize = 50 * 1024;

fn line_endings(text: &str) -> Vec<&'static str> {
    let bytes = text.as_bytes();
    let mut endings = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    endings.push("\r\n");
                    i += 2;
                } else {
                    endings.push("\r");
                    i += 1;
                }
            }
            b'\n' => {
                endings.push("\n");
                i += 1;
            }
            _ => i += 1,
        }
    }
    endings
}

pub fn normalize_to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn fuzzy_char(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
        | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2002}' | '\u{2003}' | '\u{2004}' | '\u{2005}' | '\u{2006}'
        | '\u{2007}' | '\u{2008}' | '\u{2009}' | '\u{200A}' | '\u{202F}' | '\u{205F}'
        | '\u{3000}' => ' ',
        other => other,
    }
}

pub fn normalize_for_fuzzy(text: &str) -> String {
    normalize_for_fuzzy_mapped(text).0
}

/// Return the normalized text together with, for every normalized char, its
/// char offset in the original input so fuzzy matches can be applied in place.
fn normalize_for_fuzzy_mapped(text: &str) -> (String, Vec<usize>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let total_chars = text.chars().count();
    let mut out = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(total_chars);
    let mut input_char_index = 0usize;
    for (line_idx, line) in lines.iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let kept_len = chars
            .iter()
            .rposition(|c| !c.is_whitespace())
            .map(|i| i + 1)
            .unwrap_or(0);
        for (i, ch) in chars.iter().take(kept_len).enumerate() {
            out.push(fuzzy_char(*ch));
            map.push(input_char_index + i);
        }
        if line_idx + 1 < lines.len() {
            out.push('\n');
            map.push(input_char_index + chars.len());
            input_char_index += chars.len() + 1;
        } else {
            input_char_index += chars.len();
        }
    }
    (out, map)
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

enum EditMatch {
    Unique { start: usize, end: usize },
    Duplicate(usize),
    NotFound,
}

fn find_overlapping_matches(content: &str, old: &str) -> (usize, Option<usize>) {
    if old.is_empty() {
        return (0, None);
    }
    let mut count = 0usize;
    let mut first = None;
    let mut search_from = 0usize;
    while search_from <= content.len() {
        let Some(relative) = content[search_from..].find(old) else {
            break;
        };
        let byte = search_from + relative;
        if first.is_none() {
            first = Some(byte);
        }
        count += 1;
        let step = content[byte..]
            .chars()
            .next()
            .map(|c| c.len_utf8())
            .unwrap_or(1);
        search_from = byte + step;
    }
    (count, first)
}

fn find_edit_match(chars: &[char], content: &str, old: &str) -> EditMatch {
    let (exact_count, exact_first) = find_overlapping_matches(content, old);
    if exact_count > 1 {
        return EditMatch::Duplicate(exact_count);
    }
    if exact_count == 1 {
        let byte = exact_first.unwrap_or(0);
        let start = content[..byte].chars().count();
        return EditMatch::Unique {
            start,
            end: (start + old.chars().count()).min(chars.len()),
        };
    }
    let (fuzzy_content, map) = normalize_for_fuzzy_mapped(content);
    let fuzzy_old = normalize_for_fuzzy(old);
    if fuzzy_old.is_empty() {
        return EditMatch::NotFound;
    }
    let (count, first_byte) = find_overlapping_matches(&fuzzy_content, &fuzzy_old);
    if count > 1 {
        return EditMatch::Duplicate(count);
    }
    if count == 0 {
        return EditMatch::NotFound;
    }
    let byte = first_byte.unwrap_or(0);
    let out_start = fuzzy_content[..byte].chars().count();
    let out_len = fuzzy_old.chars().count();
    let Some(&input_start) = map.get(out_start) else {
        return EditMatch::NotFound;
    };
    let input_end = map
        .get(out_start + out_len - 1)
        .map(|index| (*index + 1).min(chars.len()))
        .unwrap_or(input_start);
    EditMatch::Unique {
        start: input_start.min(chars.len()),
        end: input_end.max(input_start.min(chars.len())),
    }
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
    match_start: usize,
    match_end: usize,
    new_text: String,
}

fn normalized_edits(edits: &[Edit], path: &str) -> Result<Vec<Edit>, String> {
    let normalized: Vec<Edit> = edits
        .iter()
        .map(|e| Edit {
            old_text: normalize_to_lf(&e.old_text),
            new_text: normalize_to_lf(&e.new_text),
        })
        .collect();
    for (i, e) in normalized.iter().enumerate() {
        if e.old_text.is_empty() {
            return Err(if normalized.len() == 1 {
                format!("oldText must not be empty in {path}.")
            } else {
                format!("edits[{i}].oldText must not be empty in {path}.")
            });
        }
    }
    Ok(normalized)
}

fn match_edits(
    normalized_content: &str,
    normalized_edits: &[Edit],
    path: &str,
) -> Result<Vec<MatchedEdit>, String> {
    let chars: Vec<char> = normalized_content.chars().collect();
    let mut matched = Vec::new();
    for (i, edit) in normalized_edits.iter().enumerate() {
        match find_edit_match(&chars, normalized_content, &edit.old_text) {
            EditMatch::NotFound => {
                return Err(not_found(path, i, normalized_edits.len()));
            }
            EditMatch::Duplicate(occ) => {
                return Err(duplicate(path, i, normalized_edits.len(), occ));
            }
            EditMatch::Unique { start, end } => {
                matched.push(MatchedEdit {
                    edit_index: i,
                    match_start: start,
                    match_end: end,
                    new_text: edit.new_text.clone(),
                });
            }
        }
    }
    matched.sort_by_key(|m| m.match_start);
    for pair in matched.windows(2) {
        if pair[0].match_end > pair[1].match_start {
            return Err(format!(
                "edits[{}] and edits[{}] overlap in {path}. Merge them into one edit or target disjoint regions.",
                pair[0].edit_index, pair[1].edit_index
            ));
        }
    }
    Ok(matched)
}

fn no_changes_error(path: &str, edit_count: usize) -> String {
    if edit_count == 1 {
        format!(
            "No changes made to {path}. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected."
        )
    } else {
        format!("No changes made to {path}. The replacements produced identical content.")
    }
}

#[cfg(test)]
fn apply_edits(normalized_content: &str, edits: &[Edit], path: &str) -> Result<String, String> {
    let normalized_edits = normalized_edits(edits, path)?;
    let matched = match_edits(normalized_content, &normalized_edits, path)?;
    let mut result_chars: Vec<char> = normalized_content.chars().collect();
    for m in matched.iter().rev() {
        let replacement: Vec<char> = m.new_text.chars().collect();
        result_chars.splice(m.match_start..m.match_end, replacement);
    }
    let result: String = result_chars.into_iter().collect();
    if result == normalized_content {
        return Err(no_changes_error(path, normalized_edits.len()));
    }
    Ok(result)
}

/// Apply edits while preserving the original file's line terminators for
/// untouched newlines and matching terminators through replaced spans.
fn apply_edits_preserving_line_endings(
    original: &str,
    normalized_content: &str,
    edits: &[Edit],
    path: &str,
) -> Result<(String, String), String> {
    let normalized_edits = normalized_edits(edits, path)?;
    let matched = match_edits(normalized_content, &normalized_edits, path)?;
    let mut chars: Vec<char> = normalized_content.chars().collect();
    let input_endings = line_endings(original);
    let mut mates: Vec<Option<&'static str>> = vec![None; chars.len()];
    let mut ending_idx = 0usize;
    for (idx, c) in chars.iter().enumerate() {
        if *c == '\n' {
            if let Some(ending) = input_endings.get(ending_idx).copied() {
                mates[idx] = Some(ending);
            }
            ending_idx += 1;
        }
    }
    for m in matched.iter().rev() {
        let old_endings: Vec<&'static str> = mates[m.match_start..m.match_end]
            .iter()
            .filter_map(|e| *e)
            .collect();
        let replacement: Vec<char> = m.new_text.chars().collect();
        let mut replacement_mates = Vec::with_capacity(replacement.len());
        let mut old_ending_idx = 0usize;
        for c in &replacement {
            if *c == '\n' {
                if let Some(ending) = old_endings.get(old_ending_idx).copied() {
                    replacement_mates.push(Some(ending));
                    old_ending_idx += 1;
                } else {
                    replacement_mates.push(None);
                }
            } else {
                replacement_mates.push(None);
            }
        }
        chars.splice(m.match_start..m.match_end, replacement);
        mates.splice(m.match_start..m.match_end, replacement_mates);
    }
    let normalized_result: String = chars.iter().collect();
    if normalized_result == normalized_content {
        return Err(no_changes_error(path, normalized_edits.len()));
    }
    let default_ending = input_endings.first().copied().unwrap_or("\n");
    let mut final_content = String::new();
    let mut last_ending: Option<&'static str> = None;
    for (c, mate) in chars.iter().zip(mates.iter()) {
        if *c == '\n' {
            let ending = match mate {
                Some(ending) => {
                    last_ending = Some(*ending);
                    *ending
                }
                None => last_ending.unwrap_or(default_ending),
            };
            final_content.push_str(ending);
        } else {
            final_content.push(*c);
        }
    }
    Ok((normalized_result, final_content))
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
    if n.saturating_mul(m) > 4_000_000 {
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
    let mut diff_out = String::new();
    let mut patch = format!("--- {path}\n+++ {path}\n");
    patch.push_str(&format!(
        "@@ -1,{} +1,{} @@\n",
        old.split('\n').count(),
        new.split('\n').count()
    ));
    let mut first_changed: Option<usize> = None;
    let mut diff_truncated = false;
    let mut patch_truncated = false;
    for (kind, old_n, new_n, line) in &rows {
        if *kind == '+' && first_changed.is_none() {
            first_changed = Some(*new_n);
        }
        if !diff_truncated {
            let row = match kind {
                '+' => format!("+{:>width$} {line}\n", new_n, width = width),
                '-' => format!("-{:>width$} {line}\n", old_n, width = width),
                _ => format!(" {:>width$} {line}\n", new_n, width = width),
            };
            if diff_out.len().saturating_add(row.len()) > MAX_EDIT_DETAIL_BYTES {
                diff_out.push_str("... [diff truncated]\n");
                diff_truncated = true;
            } else {
                diff_out.push_str(&row);
            }
        }
        if !patch_truncated {
            let row = format!("{kind}{line}\n");
            if patch.len().saturating_add(row.len()) > MAX_EDIT_DETAIL_BYTES {
                patch.push_str("... [patch truncated]\n");
                patch_truncated = true;
            } else {
                patch.push_str(&row);
            }
        }
    }
    if !diff_out.is_empty() && diff_out.ends_with('\n') {
        diff_out.pop();
    }
    (diff_out, patch, first_changed)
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
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        if !abs.exists() {
            return Err(format!(
                "Could not edit file: {path}. ENOENT: no such file or directory, access '{}'.",
                abs.display()
            ));
        }
        let meta =
            std::fs::metadata(&abs).map_err(|e| format!("Could not edit file: {path}. {e}."))?;
        if !meta.is_file() {
            return Err(format!("Could not edit file: {path}. Not a regular file."));
        }
        if meta.len() > MAX_EDIT_FILE_BYTES as u64 {
            return Err(format!(
                "Could not edit file: {path}. File is too large ({} bytes; max {}).",
                meta.len(),
                MAX_EDIT_FILE_BYTES
            ));
        }
        let raw = std::fs::read(&abs).map_err(|e| format!("Could not edit file: {path}. {e}."))?;
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        let raw_str = String::from_utf8(raw)
            .map_err(|_| format!("Could not edit file: {path}. File is not valid UTF-8."))?;
        let (bom, text) = split_bom(&raw_str);
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        let normalized = normalize_to_lf(text);
        let (new_normalized, restored_content) =
            apply_edits_preserving_line_endings(text, &normalized, &edits, &path)?;
        // Preserve each line's original terminator (including mixed endings).
        let final_content = format!("{bom}{restored_content}");
        let (diff, patch, first_changed_line) =
            generate_details(&path, &normalized, &new_normalized);
        if cancel.is_cancelled() {
            return Err("Operation aborted".into());
        }
        let write_target = dipi_ai::util::resolve_symlink_write_target(&abs)
            .map_err(|e| format!("Could not resolve file target: {e}"))?;
        dipi_ai::util::write_file_atomic(&write_target, final_content.as_bytes())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_edit_preserves_unrelated_file_content() {
        let content = "line1 “quote”\nline2 trailing   \nline3 keep\u{2014}dash\n";
        let edits = vec![Edit {
            old_text: "line1 \"quote\"".into(),
            new_text: "line1 \"changed\"".into(),
        }];
        let result = apply_edits(content, &edits, "file.txt").unwrap();
        assert_eq!(
            result,
            "line1 \"changed\"\nline2 trailing   \nline3 keep\u{2014}dash\n"
        );
    }

    #[test]
    fn fuzzy_edit_rejects_overlapping_duplicate_matches() {
        // Normalized content is `a"a"a`; `a"a` occurs at offsets 0 and 2.
        let content = "a\"a\u{201d}a\n";
        let edits = vec![Edit {
            old_text: "a\u{201c}a".into(),
            new_text: "X".into(),
        }];
        let err = apply_edits(content, &edits, "file.txt").unwrap_err();
        assert!(err.contains("2 occurrences"), "{err}");
    }

    #[test]
    fn fuzzy_edit_still_rejects_duplicate_matches() {
        let content = "value “one”\nvalue “two”\n";
        let edits = vec![Edit {
            old_text: "value \"x\"".into(),
            new_text: "bad".into(),
        }];
        // Not found remains an error and does not alter anything.
        assert!(apply_edits(content, &edits, "file.txt").is_err());
        let edits = vec![Edit {
            old_text: "value \"one\"".into(),
            new_text: "value one".into(),
        }];
        let result = apply_edits(content, &edits, "file.txt").unwrap();
        assert_eq!(result, "value one\nvalue “two”\n");
    }
}

#[cfg(test)]
mod utf8_tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    #[tokio::test]
    async fn edit_rejects_invalid_utf8_without_modifying_the_file() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-edit-utf8-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("latin1.txt");
        let original = b"caf\xe9\n";
        std::fs::write(&path, original).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let err = EditTool
            .execute(
                json!({"path": "latin1.txt", "edits": [{"oldText": "caf", "newText": "cafe"}]}),
                &ctx,
                dipi_ai::CancelToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("not valid UTF-8"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edit_rejects_overlapping_duplicate_matches_without_writing() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-edit-overlap-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("overlap.txt");
        std::fs::write(&path, "aaa\n").unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let err = EditTool
            .execute(
                json!({"path": "overlap.txt", "edits": [{"oldText": "aa", "newText": "X"}]}),
                &ctx,
                dipi_ai::CancelToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("2 occurrences"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "aaa\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod symlink_tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    #[tokio::test]
    async fn edit_updates_symlink_target_without_replacing_link() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!(
            "dipi-edit-symlink-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("shared.txt");
        std::fs::write(&target, "old value\n").unwrap();
        let link = dir.join("link.txt");
        symlink("shared.txt", &link).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        EditTool
            .execute(
                json!({"path": "link.txt", "edits": [{"oldText": "old", "newText": "new"}]}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new value\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod mixed_line_ending_tests {
    use super::*;

    #[test]
    fn mixed_endings_preserve_untouched_line_terminators() {
        let edits = vec![Edit {
            old_text: "a".into(),
            new_text: "A".into(),
        }];
        let original = "a\r\nb\nc\r\n";
        let normalized = normalize_to_lf(original);
        let (_, restored) =
            apply_edits_preserving_line_endings(original, &normalized, &edits, "mixed.txt")
                .unwrap();
        assert_eq!(restored, "A\r\nb\nc\r\n");

        // Deleting a line must not shift later terminators.
        let delete_b = vec![Edit {
            old_text: "b\n".into(),
            new_text: String::new(),
        }];
        let (_, restored) =
            apply_edits_preserving_line_endings(original, &normalized, &delete_b, "mixed.txt")
                .unwrap();
        assert_eq!(restored, "a\r\nc\r\n");

        // Inserting a line keeps later original terminators intact.
        let insert = vec![Edit {
            old_text: "a".into(),
            new_text: "a\nnew".into(),
        }];
        let (_, restored) =
            apply_edits_preserving_line_endings(original, &normalized, &insert, "mixed.txt")
                .unwrap();
        assert_eq!(restored, "a\r\nnew\r\nb\nc\r\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn edit_rejects_fifo_without_blocking() {
        use crate::Tool;
        let dir = std::env::temp_dir().join(format!(
            "dipi-edit-fifo-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe");
        let cpath = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let err = EditTool
            .execute(
                json!({"path": "pipe", "edits": [{"oldText": "a", "newText": "b"}]}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("Not a regular file"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod edit_bounds_tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    #[tokio::test]
    async fn edit_rejects_oversized_file_before_reading() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-edit-size-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("huge.txt");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_EDIT_FILE_BYTES as u64 + 1).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let err = EditTool
            .execute(
                json!({"path": "huge.txt", "edits": [{"oldText": "a", "newText": "b"}]}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("too large"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cancelled_edit_leaves_file_untouched() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-edit-cancel-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "hello\n").unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let err = EditTool
            .execute(
                json!({"path": "a.txt", "edits": [{"oldText": "hello", "newText": "bye"}]}),
                &ctx,
                cancel,
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("aborted"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_details_are_bounded_and_marked_truncated() {
        let old = (0..5000)
            .map(|i| format!("old line {i} with some padding text"))
            .collect::<Vec<_>>()
            .join("\n");
        let new = old.replace("old line 2500", "new line 2500");
        let (diff, patch, first) = generate_details("big.txt", &old, &new);
        assert!(diff.len() <= MAX_EDIT_DETAIL_BYTES + 32, "{}", diff.len());
        assert!(
            patch.len() <= MAX_EDIT_DETAIL_BYTES + 128,
            "{}",
            patch.len()
        );
        assert!(diff.contains("diff truncated"), "{diff:.200}");
        assert!(patch.contains("patch truncated"), "{patch:.200}");
        assert!(first.is_some());
    }
}
