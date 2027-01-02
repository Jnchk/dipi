use crate::glob::{glob_match, path_glob_match};
use crate::truncate::{DEFAULT_MAX_BYTES, format_size, truncate_head, truncate_line};
use crate::types::{ToolContext, ToolResult, UpdateCallback};
use async_trait::async_trait;
use dipi_ai::{CancelToken, ContentBlock};
use regex::RegexBuilder;
use serde_json::{Value, json};
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use walkdir::WalkDir;

const MAX_LIST_LIMIT: usize = 10_000;

fn resolve_existing(raw: &str, cwd: &Path) -> Result<PathBuf, String> {
    let p = crate::write::resolve_to_cwd(raw, cwd);
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("Path not found: {}", p.display()))
    }
}

fn to_posix(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

#[derive(Debug, Clone)]
struct GitIgnoreRule {
    negated: bool,
    anchored: bool,
    dir_only: bool,
    pattern: String,
}

#[derive(Default)]
struct GitIgnoreMatcher {
    cache: Mutex<HashMap<PathBuf, Arc<Vec<GitIgnoreRule>>>>,
}

fn parse_gitignore_rules(content: &str) -> Vec<GitIgnoreRule> {
    let mut rules = Vec::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (negated, rest) = match line.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let anchored = rest.starts_with('/');
        let rest = rest.trim_start_matches('/');
        let dir_only = rest.ends_with('/');
        let pattern = rest.trim_end_matches('/').to_string();
        if pattern.is_empty() {
            continue;
        }
        rules.push(GitIgnoreRule {
            negated,
            anchored,
            dir_only,
            pattern,
        });
    }
    rules
}

fn gitignore_rule_matches(rule: &GitIgnoreRule, rel: &str, is_dir: bool) -> bool {
    let components: Vec<&str> = rel.split('/').filter(|c| !c.is_empty()).collect();
    if components.is_empty() {
        return false;
    }
    if rule.pattern.contains('/') {
        for idx in 1..=components.len() {
            let is_last = idx == components.len();
            if is_last && rule.dir_only && !is_dir {
                continue;
            }
            let prefix = components[..idx].join("/");
            if glob_match(&rule.pattern, &prefix, false) {
                return true;
            }
        }
        false
    } else if rule.anchored {
        if components.len() == 1 && rule.dir_only && !is_dir {
            return false;
        }
        glob_match(&rule.pattern, components[0], false)
    } else {
        for (idx, component) in components.iter().enumerate() {
            let is_last = idx + 1 == components.len();
            if is_last && rule.dir_only && !is_dir {
                continue;
            }
            if glob_match(&rule.pattern, component, false) {
                return true;
            }
        }
        false
    }
}

impl GitIgnoreMatcher {
    fn rules_for(&self, dir: &Path) -> Arc<Vec<GitIgnoreRule>> {
        if let Some(rules) = self.cache.lock().unwrap().get(dir).cloned() {
            return rules;
        }
        let rules = Arc::new(
            std::fs::read_to_string(dir.join(".gitignore"))
                .map(|content| parse_gitignore_rules(&content))
                .unwrap_or_default(),
        );
        self.cache
            .lock()
            .unwrap()
            .insert(dir.to_path_buf(), rules.clone());
        rules
    }

    fn is_ignored(&self, root: &Path, path: &Path, is_dir: bool) -> bool {
        let git_root = root
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.to_path_buf());
        let mut dirs = Vec::new();
        let mut current = Some(root.to_path_buf());
        while let Some(dir) = current {
            let stop = dir == git_root;
            dirs.push(dir.clone());
            if stop {
                break;
            }
            current = dir.parent().map(Path::to_path_buf);
        }
        dirs.reverse();
        if let Some(parent) = path.parent()
            && let Ok(rel_parent) = parent.strip_prefix(root)
        {
            let mut current = root.to_path_buf();
            for component in rel_parent.components() {
                current.push(component);
                dirs.push(current.clone());
            }
        }
        let mut ignored = false;
        let mut seen = std::collections::HashSet::new();
        for dir in dirs {
            if !seen.insert(dir.clone()) {
                continue;
            }
            let rules = self.rules_for(&dir);
            if rules.is_empty() {
                continue;
            }
            let Ok(rel) = path.strip_prefix(&dir) else {
                continue;
            };
            let rel = to_posix(rel);
            if rel.is_empty() {
                continue;
            }
            for rule in rules.iter() {
                if gitignore_rule_matches(rule, &rel, is_dir) {
                    ignored = !rule.negated;
                }
            }
        }
        ignored
    }
}

struct LsHeapEntry {
    sort_key: (String, String),
    rendered: String,
}

impl PartialEq for LsHeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.sort_key == other.sort_key
    }
}
impl Eq for LsHeapEntry {}
impl Ord for LsHeapEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sort_key.cmp(&other.sort_key)
    }
}
impl PartialOrd for LsHeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn push_grep_output(
    line: String,
    output_lines: &mut Vec<String>,
    output_bytes: &mut usize,
    output_line_count: &mut usize,
) -> bool {
    let line_len = line.len();
    let included = *output_bytes <= DEFAULT_MAX_BYTES;
    if included {
        output_lines.push(line);
    }
    *output_bytes = output_bytes.saturating_add(line_len.saturating_add(1));
    *output_line_count += 1;
    !included
}

pub struct GrepTool;

#[async_trait]
impl crate::Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }
    fn label(&self) -> &str {
        "grep"
    }
    fn description(&self) -> &str {
        "Search file contents for a pattern. Returns matching lines with file paths and line numbers. Respects .gitignore. Output is truncated to 100 matches or 50KB (whichever is hit first). Long lines are truncated to 500 chars."
    }
    fn prompt_snippet(&self) -> &str {
        "Search file contents for patterns (respects .gitignore)"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Search pattern (regex or literal string)"},
                "path": {"type": "string", "description": "Directory or file to search (default: current directory)"},
                "glob": {"type": "string", "description": "Filter files by glob pattern relative to path, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth"},
                "ignoreCase": {"type": "boolean", "description": "Case-insensitive search (default: false)"},
                "literal": {"type": "boolean", "description": "Treat pattern as literal string instead of regex (default: false)"},
                "context": {"type": "number", "description": "Number of lines to show before and after each match (default: 0)"},
                "limit": {"type": "number", "description": "Maximum number of matches to return (default: 100)"}
            },
            "required": ["pattern"]
        })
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
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Validation failed: pattern is required".to_string())?;
        let literal = args
            .get("literal")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ignore_case = args
            .get("ignoreCase")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let glob = args.get("glob").and_then(|v| v.as_str());
        const MAX_CONTEXT_LINES: usize = 100;
        const MAX_LIMIT: usize = 10_000;
        let context = args
            .get("context")
            .and_then(|v| v.as_f64())
            .filter(|n| *n > 0.0)
            .map(|n| (n.floor() as usize).min(MAX_CONTEXT_LINES))
            .unwrap_or(0);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_f64())
            .map(|n| (n.floor().max(1.0)) as usize)
            .map(|n| n.min(MAX_LIMIT))
            .unwrap_or(100);
        let cwd = if ctx.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| ".".into())
        } else {
            ctx.cwd.clone()
        };
        let search_path = resolve_existing(
            args.get("path").and_then(|v| v.as_str()).unwrap_or("."),
            &cwd,
        )?;
        let pattern_re = if literal {
            regex::escape(pattern)
        } else {
            pattern.to_string()
        };
        let re = RegexBuilder::new(&pattern_re)
            .case_insensitive(ignore_case)
            .multi_line(true)
            .build()
            .map_err(|e| format!("Invalid regex pattern: {e}"))?;
        let is_dir = search_path.is_dir();
        if !is_dir {
            let meta = std::fs::metadata(&search_path)
                .map_err(|e| format!("Could not check {}: {e}", search_path.display()))?;
            if !meta.is_file() {
                return Err(format!("Not a regular file: {}", search_path.display()));
            }
        }
        let root_for_rel = if is_dir {
            search_path.clone()
        } else {
            search_path.parent().unwrap_or(&search_path).to_path_buf()
        };
        let files: Box<dyn Iterator<Item = PathBuf>> = if is_dir {
            let root = root_for_rel.clone();
            let matcher = Arc::new(GitIgnoreMatcher::default());
            let filter_root = root.clone();
            let filter_matcher = matcher.clone();
            Box::new(
                WalkDir::new(search_path.clone())
                    .follow_links(false)
                    .into_iter()
                    .filter_entry(move |entry| {
                        if entry.file_name().to_string_lossy() == ".git" {
                            return false;
                        }
                        if entry.depth() == 0 {
                            return true;
                        }
                        !filter_matcher.is_ignored(
                            &filter_root,
                            entry.path(),
                            entry.file_type().is_dir(),
                        )
                    })
                    .filter_map(move |entry| {
                        let entry = entry.ok()?;
                        if !entry.file_type().is_file() && !entry.file_type().is_symlink() {
                            return None;
                        }
                        let path = entry.path();
                        if entry.file_type().is_symlink() && !path.is_file() {
                            return None;
                        }
                        Some(path.to_path_buf())
                    }),
            )
        } else {
            Box::new(std::iter::once(search_path.clone()))
        };
        let mut output_lines: Vec<String> = Vec::new();
        let mut match_count = 0usize;
        let mut match_limit_reached = false;
        let mut lines_truncated = false;
        let mut output_bytes = 0usize;
        let mut output_line_count = 0usize;
        let mut output_omitted = false;

        'files: for file in files {
            if cancel.is_cancelled() {
                return Err("Operation aborted".into());
            }
            let relative = file
                .strip_prefix(&root_for_rel)
                .map(to_posix)
                .unwrap_or_else(|_| {
                    if is_dir {
                        to_posix(&file)
                    } else {
                        file.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    }
                });
            if let Some(g) = glob
                && is_dir
                && !path_glob_match(g, &relative, ignore_case)
            {
                continue;
            }
            let Ok(mut file_handle) = std::fs::File::open(&file) else {
                continue;
            };
            let mut prefix = [0u8; 8192];
            let prefix_len = match file_handle.read(&mut prefix) {
                Ok(n) => n,
                Err(_) => continue,
            };
            if prefix[..prefix_len].contains(&0) {
                continue;
            }
            if file_handle.seek(SeekFrom::Start(0)).is_err() {
                continue;
            }
            let mut reader = BufReader::new(file_handle);
            let mut before: VecDeque<(usize, String, bool)> = VecDeque::new();
            let mut after_remaining = 0usize;
            let mut line_no = 0usize;
            const MAX_SCAN_LINE_BYTES: usize = 1024 * 1024;
            loop {
                if cancel.is_cancelled() {
                    return Err("Operation aborted".into());
                }
                let next = match dipi_ai::util::read_capped_line(&mut reader, MAX_SCAN_LINE_BYTES) {
                    Ok(value) => value,
                    Err(_) => break,
                };
                let Some((bytes, _actual_len, had_newline)) = next else {
                    break;
                };
                let mut line_text = String::from_utf8_lossy(&bytes).into_owned();
                if line_text.ends_with('\r') {
                    line_text.pop();
                }
                let is_match = re.is_match(&line_text);
                if is_match {
                    if match_count >= limit {
                        match_limit_reached = true;
                        break 'files;
                    }
                    match_count += 1;
                    for (context_line_no, truncated_text, was_truncated) in before.drain(..) {
                        if was_truncated {
                            lines_truncated = true;
                        }
                        output_omitted |= push_grep_output(
                            format!("{relative}-{}- {truncated_text}", context_line_no + 1),
                            &mut output_lines,
                            &mut output_bytes,
                            &mut output_line_count,
                        );
                    }
                    let (truncated_text, was_truncated) = truncate_line(&line_text, None);
                    if was_truncated {
                        lines_truncated = true;
                    }
                    output_omitted |= push_grep_output(
                        format!("{relative}:{}: {truncated_text}", line_no + 1),
                        &mut output_lines,
                        &mut output_bytes,
                        &mut output_line_count,
                    );
                    after_remaining = context;
                } else if after_remaining > 0 {
                    let (truncated_text, was_truncated) = truncate_line(&line_text, None);
                    if was_truncated {
                        lines_truncated = true;
                    }
                    output_omitted |= push_grep_output(
                        format!("{relative}-{}- {truncated_text}", line_no + 1),
                        &mut output_lines,
                        &mut output_bytes,
                        &mut output_line_count,
                    );
                    after_remaining -= 1;
                } else if context > 0 {
                    let (truncated_text, was_truncated) = truncate_line(&line_text, None);
                    before.push_back((line_no, truncated_text, was_truncated));
                    if before.len() > context {
                        before.pop_front();
                    }
                }
                line_no += 1;
                if !had_newline {
                    break;
                }
            }
        }
        if match_count == 0 {
            return Ok(ToolResult {
                content: vec![ContentBlock::text("No matches found")],
                ..Default::default()
            });
        }
        let raw_output = output_lines.join("\n");
        let mut truncation = truncate_head(&raw_output, Some(usize::MAX), Some(DEFAULT_MAX_BYTES));
        if output_omitted && !truncation.truncated {
            // Omitted lines can leave the retained output exactly at the byte
            // limit, where truncate_head alone sees no overflow to report.
            truncation.truncated = true;
            truncation.truncated_by = Some("bytes".into());
        }
        truncation.total_lines = output_line_count;
        truncation.total_bytes = output_bytes.saturating_sub(1);
        let mut output = truncation.content.clone();
        let mut details = serde_json::Map::new();
        let mut notices = Vec::new();
        if match_limit_reached {
            notices.push(format!(
                "{limit} matches limit reached. Use limit={} for more, or refine pattern",
                limit * 2
            ));
            details.insert("matchLimitReached".into(), json!(limit));
        }
        if truncation.truncated {
            notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES)));
            details.insert("truncation".into(), json!(truncation));
        }
        if lines_truncated {
            notices
                .push("Some lines truncated to 500 chars. Use read tool to see full lines".into());
            details.insert("linesTruncated".into(), json!(true));
        }
        if !notices.is_empty() {
            output.push_str(&format!("\n\n[{}]", notices.join(". ")));
        }
        Ok(ToolResult {
            content: vec![ContentBlock::text(output)],
            details: if details.is_empty() {
                None
            } else {
                Some(Value::Object(details))
            },
            ..Default::default()
        })
    }
}

pub struct FindTool;

#[async_trait]
impl crate::Tool for FindTool {
    fn name(&self) -> &str {
        "find"
    }
    fn label(&self) -> &str {
        "find"
    }
    fn description(&self) -> &str {
        "Search for files by glob pattern. Returns matching file paths relative to the search directory. Respects .gitignore. Output is truncated to 1000 results or 50KB (whichever is hit first)."
    }
    fn prompt_snippet(&self) -> &str {
        "Find files by glob pattern (respects .gitignore)"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Glob pattern relative to the search directory, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth"},
                "path": {"type": "string", "description": "Directory to search in (default: current directory)"},
                "limit": {"type": "number", "description": "Maximum number of results (default: 1000)"}
            },
            "required": ["pattern"]
        })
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
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Validation failed: pattern is required".to_string())?;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_f64())
            .map(|n| (n.floor().max(1.0)) as usize)
            .unwrap_or(1000)
            .min(MAX_LIST_LIMIT);
        let cwd = if ctx.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| ".".into())
        } else {
            ctx.cwd.clone()
        };
        let search_path = resolve_existing(
            args.get("path").and_then(|v| v.as_str()).unwrap_or("."),
            &cwd,
        )?;
        let mut pattern = pattern.to_string();
        while let Some(rest) = pattern.strip_prefix("./") {
            pattern = rest.to_string();
        }
        let is_absolute = pattern.starts_with('/');
        let relative_root = if search_path.is_dir() {
            search_path.clone()
        } else {
            search_path.parent().unwrap_or(&search_path).to_path_buf()
        };
        let mut result_heap: BinaryHeap<String> = BinaryHeap::new();
        let mut result_limit_reached = false;
        let search_is_file = search_path.is_file();
        let entries: Box<dyn Iterator<Item = PathBuf>> = if search_is_file {
            Box::new(std::iter::once(search_path.clone()))
        } else {
            let root = relative_root.clone();
            let matcher = Arc::new(GitIgnoreMatcher::default());
            let filter_root = root.clone();
            let filter_matcher = matcher.clone();
            Box::new(
                WalkDir::new(search_path.clone())
                    .follow_links(false)
                    .into_iter()
                    .filter_entry(move |entry| {
                        if entry.file_name().to_string_lossy() == ".git" {
                            return false;
                        }
                        if entry.depth() == 0 {
                            return true;
                        }
                        !filter_matcher.is_ignored(
                            &filter_root,
                            entry.path(),
                            entry.file_type().is_dir(),
                        )
                    })
                    .filter_map(move |entry| {
                        let entry = entry.ok()?;
                        if entry.file_type().is_dir() {
                            return None;
                        }
                        Some(entry.path().to_path_buf())
                    }),
            )
        };
        for path in entries {
            if cancel.is_cancelled() {
                return Err("Operation aborted".into());
            }
            let rel = if search_is_file {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                path.strip_prefix(&relative_root)
                    .map(to_posix)
                    .unwrap_or_else(|_| to_posix(&path))
            };
            let candidate = if is_absolute {
                to_posix(&path)
            } else {
                rel.clone()
            };
            if !path_glob_match(&pattern, &candidate, false) {
                continue;
            }
            if result_heap.len() >= limit {
                result_limit_reached = true;
                result_heap.push(rel);
                result_heap.pop();
            } else {
                result_heap.push(rel);
            }
        }
        let mut results = result_heap.into_vec();
        results.sort();
        if results.is_empty() {
            return Ok(ToolResult {
                content: vec![ContentBlock::text("No files found matching pattern")],
                ..Default::default()
            });
        }
        let raw_output = results.join("\n");
        let mut truncation = truncate_head(&raw_output, Some(usize::MAX), Some(DEFAULT_MAX_BYTES));
        truncation.total_lines = results.len();
        let mut output = truncation.content.clone();
        let mut details = serde_json::Map::new();
        let mut notices = Vec::new();
        if result_limit_reached {
            notices.push(format!(
                "{limit} results limit reached. Use limit={} for more, or refine pattern",
                limit * 2
            ));
            details.insert("resultLimitReached".into(), json!(limit));
        }
        if truncation.truncated {
            notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES)));
            details.insert("truncation".into(), json!(truncation));
        }
        if !notices.is_empty() {
            output.push_str(&format!("\n\n[{}]", notices.join(". ")));
        }
        Ok(ToolResult {
            content: vec![ContentBlock::text(output)],
            details: if details.is_empty() {
                None
            } else {
                Some(Value::Object(details))
            },
            ..Default::default()
        })
    }
}

pub struct LsTool;

#[async_trait]
impl crate::Tool for LsTool {
    fn name(&self) -> &str {
        "ls"
    }
    fn label(&self) -> &str {
        "ls"
    }
    fn description(&self) -> &str {
        "List directory contents. Returns entries sorted alphabetically, with '/' suffix for directories. Includes dotfiles. Output is truncated to 500 entries or 50KB (whichever is hit first)."
    }
    fn prompt_snippet(&self) -> &str {
        "List directory contents"
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Directory to list (default: current directory)"},
                "limit": {"type": "number", "description": "Maximum number of entries to return (default: 500)"}
            }
        })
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
        let limit = args
            .get("limit")
            .and_then(|v| v.as_f64())
            .map(|n| (n.floor().max(1.0)) as usize)
            .unwrap_or(500)
            .min(MAX_LIST_LIMIT);
        let cwd = if ctx.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| ".".into())
        } else {
            ctx.cwd.clone()
        };
        let dir = resolve_existing(
            args.get("path").and_then(|v| v.as_str()).unwrap_or("."),
            &cwd,
        )?;
        let meta = std::fs::metadata(&dir)
            .map_err(|e| format!("Could not check {}: {e}", dir.display()))?;
        if !meta.is_dir() {
            return Err(format!("Not a directory: {}", dir.display()));
        }
        let read = std::fs::read_dir(&dir).map_err(|e| format!("Cannot read directory: {e}"))?;
        let mut heap: BinaryHeap<LsHeapEntry> = BinaryHeap::new();
        let mut entry_limit_reached = false;
        for entry in read.flatten() {
            if cancel.is_cancelled() {
                return Err("Operation aborted".into());
            }
            let Ok(entry_name) = entry.file_name().into_string() else {
                continue;
            };
            let full = dir.join(&entry_name);
            let Ok(meta) = std::fs::metadata(&full) else {
                continue;
            };
            let suffix = if meta.is_dir() { "/" } else { "" };
            heap.push(LsHeapEntry {
                sort_key: (entry_name.to_lowercase(), entry_name.clone()),
                rendered: format!("{entry_name}{suffix}"),
            });
            if heap.len() > limit {
                heap.pop();
                entry_limit_reached = true;
            }
        }
        let mut entries: Vec<LsHeapEntry> = heap.into_vec();
        entries.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
        let results: Vec<String> = entries.into_iter().map(|e| e.rendered).collect();
        if results.is_empty() {
            return Ok(ToolResult {
                content: vec![ContentBlock::text("(empty directory)")],
                ..Default::default()
            });
        }
        let raw_output = results.join("\n");
        let mut truncation = truncate_head(&raw_output, Some(usize::MAX), Some(DEFAULT_MAX_BYTES));
        truncation.total_lines = results.len();
        let mut output = truncation.content.clone();
        let mut details = serde_json::Map::new();
        let mut notices = Vec::new();
        if entry_limit_reached {
            notices.push(format!(
                "{limit} entries limit reached. Use limit={} for more",
                limit * 2
            ));
            details.insert("entryLimitReached".into(), json!(limit));
        }
        if truncation.truncated {
            notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES)));
            details.insert("truncation".into(), json!(truncation));
        }
        if !notices.is_empty() {
            output.push_str(&format!("\n\n[{}]", notices.join(". ")));
        }
        Ok(ToolResult {
            content: vec![ContentBlock::text(output)],
            details: if details.is_empty() {
                None
            } else {
                Some(Value::Object(details))
            },
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dipi-grep-test-{name}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn find_applies_limit_to_sorted_top_results() {
        let dir = temp_dir("find-limit");
        for name in ["c.txt", "a.txt", "b.txt", "d.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = FindTool
            .execute(
                json!({"pattern": "*.txt", "limit": 2}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(text.starts_with("a.txt\nb.txt"), "{text}");
        let details = result.details.unwrap();
        assert_eq!(details["resultLimitReached"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn grep_streams_large_files_with_context() {
        let dir = temp_dir("large");
        let mut content = String::new();
        for i in 0..200_000 {
            if i == 199_998 {
                content.push_str("needle here\n");
            } else {
                content.push_str("plain line\n");
            }
        }
        let path = dir.join("large.txt");
        std::fs::write(&path, content).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = GrepTool
            .execute(
                json!({"pattern": "needle", "path": "large.txt", "context": 1}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("large.txt:199999: needle here"), "{text}");
        assert!(text.contains("plain line"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn grep_clamps_context_and_limit_arguments() {
        let dir = temp_dir("clamp");
        let mut content = String::new();
        for i in 1..=250 {
            if i == 250 {
                content.push_str("needle here\n");
            } else {
                content.push_str(&format!("line {i}\n"));
            }
        }
        let path = dir.join("clamp.txt");
        std::fs::write(&path, content).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = GrepTool
            .execute(
                json!({
                    "pattern": "needle",
                    "path": "clamp.txt",
                    "context": 1e12,
                    "limit": 1e12
                }),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("clamp.txt-150- line 150"), "{text}");
        assert!(!text.contains("clamp.txt-149- "), "{text}");
        assert!(!text.contains("clamp.txt-1- "), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod grep_eof_tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dipi-grep-eof-test-{name}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn grep_does_not_report_phantom_trailing_empty_line() {
        let dir = temp_dir("phantom");
        std::fs::write(dir.join("one.txt"), "alpha\n").unwrap();
        std::fs::write(dir.join("empty.txt"), "").unwrap();
        std::fs::write(dir.join("unterminated.txt"), "omega").unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = GrepTool
            .execute(
                json!({"pattern": "^$", "path": "one.txt"}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert_eq!(text, "No matches found", "{text}");

        let result = GrepTool
            .execute(
                json!({"pattern": "^", "path": "empty.txt"}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert_eq!(text, "No matches found", "{text}");

        let result = GrepTool
            .execute(
                json!({"pattern": "omega$", "path": "unterminated.txt"}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("unterminated.txt:1: omega"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod list_limit_tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    #[tokio::test]
    async fn find_and_ls_clamp_huge_model_limits() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-list-limit-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..(MAX_LIST_LIMIT + 2) {
            std::fs::write(dir.join(format!("f{i:05}.txt")), "").unwrap();
        }
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let find = FindTool
            .execute(
                json!({"pattern": "*.txt", "limit": 1e30}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            find.details
                .as_ref()
                .and_then(|d| d.get("resultLimitReached"))
                .and_then(Value::as_u64),
            Some(MAX_LIST_LIMIT as u64),
            "{:?}",
            find.details
        );
        let ls = LsTool
            .execute(json!({"limit": 1e30}), &ctx, CancelToken::new(), None)
            .await
            .unwrap();
        assert_eq!(
            ls.details
                .as_ref()
                .and_then(|d| d.get("entryLimitReached"))
                .and_then(Value::as_u64),
            Some(MAX_LIST_LIMIT as u64),
            "{:?}",
            ls.details
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod gitignore_nested_tests {
    use super::*;
    use crate::Tool;
    use crate::search::{FindTool, GrepTool};
    use crate::types::ToolContext;

    #[tokio::test]
    async fn gitignore_matches_nested_dirs_anchors_and_nested_gitignore() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-gitignore-nested-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::create_dir_all(dir.join("crates/pkg/target")).unwrap();
        std::fs::create_dir_all(dir.join("pkg/node_modules")).unwrap();
        std::fs::create_dir_all(dir.join("pkg/keep")).unwrap();
        std::fs::write(dir.join(".gitignore"), "/rootonly\ntarget/\nnode_modules\n").unwrap();
        std::fs::write(dir.join("pkg/.gitignore"), "secret.txt\n").unwrap();
        for (rel, content) in [
            ("rootonly", "needle"),
            ("sub/rootonly", "needle"),
            ("sub/rootonly.txt", "needle"),
            ("target/generated.txt", "needle"),
            ("crates/pkg/target/generated.txt", "needle"),
            ("pkg/node_modules/a.txt", "needle"),
            ("pkg/secret.txt", "needle"),
            ("pkg/keep/ok.txt", "needle"),
        ] {
            std::fs::write(dir.join(rel), content).unwrap();
        }
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let find = FindTool
            .execute(
                json!({"pattern": "*.txt", "limit": 100}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = find.content[0].as_text().unwrap();
        assert!(text.contains("sub/rootonly"), "{text}");
        assert!(text.contains("pkg/keep/ok.txt"), "{text}");
        for ignored in [
            "target/generated.txt",
            "crates/pkg/target/generated.txt",
            "pkg/node_modules/a.txt",
            "pkg/secret.txt",
        ] {
            assert!(
                !text.contains(ignored),
                "{ignored} should be ignored: {text}"
            );
        }
        let grep = GrepTool
            .execute(
                json!({"pattern": "needle", "limit": 100}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = grep.content[0].as_text().unwrap();
        assert!(text.contains("sub/rootonly"), "{text}");
        assert!(text.contains("pkg/keep/ok.txt"), "{text}");
        for ignored in [
            "target/generated.txt",
            "crates/pkg/target/generated.txt",
            "pkg/node_modules/a.txt",
            "pkg/secret.txt",
        ] {
            assert!(
                !text.contains(ignored),
                "{ignored} should be ignored: {text}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod crlf_grep_tests {
    use super::*;
    use crate::Tool;
    use crate::search::GrepTool;
    use crate::types::ToolContext;

    #[tokio::test]
    async fn grep_matches_lines_with_crlf_without_stray_cr() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-grep-crlf-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("crlf.txt");
        std::fs::write(&path, "foo\r\nbar\r\n").unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        for pattern in ["foo$", "^bar$"] {
            let result = GrepTool
                .execute(
                    json!({"pattern": pattern, "path": "crlf.txt"}),
                    &ctx,
                    CancelToken::new(),
                    None,
                )
                .await
                .unwrap();
            let text = result.content[0].as_text().unwrap();
            assert!(text.contains("crlf.txt:"), "{pattern}: {text}");
            assert!(!text.contains('\r'), "{pattern}: {text:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod fifo_path_tests {
    use super::*;
    use crate::Tool;
    use crate::search::GrepTool;
    use crate::types::ToolContext;

    #[tokio::test]
    async fn grep_rejects_explicit_fifo_path_without_blocking() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-grep-fifo-test-{}-{}",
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
        let err = GrepTool
            .execute(
                json!({"pattern": "x", "path": "pipe"}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(err.contains("Not a regular file"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ls_checks_cancellation_while_iterating_entries() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-ls-cancel-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..1500 {
            std::fs::write(dir.join(format!("f{i:04}.txt")), "").unwrap();
        }
        let cancel = CancelToken::new();
        let cancel_task = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            cancel_task.cancel();
        });
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = LsTool
            .execute(json!({"path": "."}), &ctx, cancel, None)
            .await;
        let _ = std::fs::remove_dir_all(&dir);
        let err = match result {
            Ok(_) => panic!("ls scan should have been cancelled"),
            Err(e) => e,
        };
        assert!(err.contains("Operation aborted"), "{err}");
    }
}

#[cfg(test)]
mod grep_byte_boundary_tests {
    use super::*;
    use crate::Tool;
    use crate::types::ToolContext;

    #[tokio::test]
    async fn omitted_match_at_exact_byte_boundary_reports_truncation() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-grep-boundary-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let count = 124usize;
        let mut base_total = 0usize;
        for i in 1..=count {
            base_total += format!("g.txt:{i}: needle").len();
        }
        base_total += count - 1; // newlines between output lines
        let extra = DEFAULT_MAX_BYTES - base_total;
        let pad_each = extra / count;
        let rem = extra % count;
        assert!(pad_each + usize::from(rem > 0) <= 500 - "needle".len());
        let mut file = String::new();
        let mut produced = Vec::new();
        for i in 1..=count {
            let pad = pad_each + usize::from(i <= rem);
            let content = format!("needle{}", "a".repeat(pad));
            file.push_str(&content);
            file.push('\n');
            produced.push(format!("g.txt:{i}: {content}"));
        }
        assert_eq!(produced.join("\n").len(), DEFAULT_MAX_BYTES);
        file.push_str("needle tail\n");
        std::fs::write(dir.join("g.txt"), file).unwrap();
        let ctx = ToolContext {
            cwd: dir.clone(),
            ..Default::default()
        };
        let result = GrepTool
            .execute(
                json!({"pattern": "needle", "path": "g.txt", "limit": 1000}),
                &ctx,
                CancelToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("50.0KB limit reached"), "{text}");
        assert!(!text.contains("needle tail"), "{text}");
        let details = result.details.unwrap();
        assert_eq!(details["truncation"]["truncated"], true, "{details}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod gitignore_boundary_tests {
    use super::*;
    use crate::{Tool, types::ToolContext};

    #[tokio::test]
    async fn parent_gitignore_applies_only_inside_git_repo() {
        let base = std::env::temp_dir().join(format!(
            "dipi-gitignore-boundary-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let outer = base.join("outer");
        let inner = outer.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(outer.join(".gitignore"), "*.txt\n").unwrap();
        std::fs::write(inner.join("visible.txt"), "needle").unwrap();
        let ctx = ToolContext {
            cwd: inner.clone(),
            ..Default::default()
        };
        let result = FindTool
            .execute(json!({"pattern": "*.txt"}), &ctx, CancelToken::new(), None)
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(text.contains("visible.txt"), "{text}");

        std::fs::create_dir_all(outer.join(".git")).unwrap();
        let result = FindTool
            .execute(json!({"pattern": "*.txt"}), &ctx, CancelToken::new(), None)
            .await
            .unwrap();
        let text = result.content[0].as_text().unwrap();
        assert!(!text.contains("visible.txt"), "{text}");
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod grep_context_memory_tests {
    use super::*;

    #[test]
    fn gitignore_cache_and_context_keep_truncated_previews() {
        let long = format!("line-{}", "x".repeat(2000));
        let (truncated, was_truncated) = truncate_line(&long, None);
        assert!(was_truncated);
        assert!(truncated.chars().count() <= 520);
    }
}
