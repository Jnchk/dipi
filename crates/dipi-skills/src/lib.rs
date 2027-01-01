//! Skill discovery, frontmatter parsing, prompt formatting, and prompt templates.

use anyhow::Result;
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_NAME_LENGTH: usize = 64;
pub const MAX_DESCRIPTION_LENGTH: usize = 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub file_path: PathBuf,
    pub disable_model_invocation: bool,
    pub source: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct LoadSkillsResult {
    pub skills: Vec<Skill>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// Extract YAML frontmatter and body.
pub fn extract_frontmatter(content: &str) -> (Option<String>, String) {
    let normalized = normalize_newlines(strip_bom(content));
    let Some(first_newline) = normalized.find('\n') else {
        return (None, normalized);
    };
    if normalized[..first_newline].trim_end() != "---" {
        return (None, normalized);
    }
    let yaml_start = first_newline + 1;
    let mut cursor = yaml_start;
    loop {
        let Some(rel_end) = normalized[cursor..].find('\n') else {
            // Closing marker as the final line without a trailing newline.
            if normalized[cursor..].trim_end() == "---" {
                return (
                    Some(
                        normalized[yaml_start..cursor]
                            .trim_end_matches('\n')
                            .to_string(),
                    ),
                    String::new(),
                );
            }
            return (None, normalized);
        };
        let line_end = cursor + rel_end;
        if normalized[cursor..line_end].trim_end() == "---" {
            let yaml = normalized[yaml_start..cursor]
                .trim_end_matches('\n')
                .to_string();
            let body = normalized[line_end + 1..].trim().to_string();
            return (Some(yaml), body);
        }
        cursor = line_end + 1;
    }
}

/// Small YAML subset parser sufficient for skill/prompt frontmatter (scalars, booleans, nested maps ignored).
pub fn parse_yaml_subset(yaml: &str) -> Map<String, Value> {
    let mut map = Map::new();
    for raw_line in yaml.lines() {
        let line = raw_line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        // Only top-level keys (no indentation) are needed for skill metadata.
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches('"').trim_matches('\'').to_string();
        let value = value.trim();
        if value.is_empty() {
            // Nested map or block list; retained as empty string/map placeholder.
            map.insert(key, Value::Object(Map::new()));
            continue;
        }
        let parsed = parse_yaml_scalar(value);
        map.insert(key, parsed);
    }
    map
}

fn parse_yaml_scalar(value: &str) -> Value {
    let v = value.trim();
    if let Some(stripped) = v.strip_prefix('"')
        && let Some(inner) = stripped.strip_suffix('"')
    {
        let unescaped = inner
            .replace("\\n", "\n")
            .replace("\\t", "\t")
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
        return Value::String(unescaped);
    }
    if let Some(stripped) = v.strip_prefix('\'')
        && let Some(inner) = stripped.strip_suffix('\'')
    {
        return Value::String(inner.replace("''", "'"));
    }
    match v {
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        "null" | "Null" | "NULL" | "~" => Value::Null,
        _ => {
            let without_comment = v.split(" #").next().unwrap_or(v).trim();
            Value::String(without_comment.to_string())
        }
    }
}

pub fn parse_frontmatter(content: &str) -> Result<(Map<String, Value>, String)> {
    let (yaml, body) = extract_frontmatter(content);
    let map = match yaml {
        Some(y) => parse_yaml_subset(&y),
        None => Map::new(),
    };
    Ok((map, body))
}

pub fn strip_frontmatter(content: &str) -> String {
    parse_frontmatter(content)
        .map(|(_, b)| b)
        .unwrap_or_else(|_| content.to_string())
}

pub fn validate_name(name: &str) -> Vec<String> {
    let mut errors = Vec::new();
    if name.chars().count() > MAX_NAME_LENGTH {
        errors.push(format!(
            "name exceeds {MAX_NAME_LENGTH} characters ({})",
            name.chars().count()
        ));
    }
    let re = Regex::new(r"^[a-z0-9-]+$").unwrap();
    if !re.is_match(name) {
        errors.push(
            "name contains invalid characters (must be lowercase a-z, 0-9, hyphens only)".into(),
        );
    }
    if name.starts_with('-') || name.ends_with('-') {
        errors.push("name must not start or end with a hyphen".into());
    }
    if name.contains("--") {
        errors.push("name must not contain consecutive hyphens".into());
    }
    errors
}

pub fn validate_description(description: &str) -> Vec<String> {
    let mut errors = Vec::new();
    if description.trim().is_empty() {
        errors.push("description is required".into());
    } else if description.chars().count() > MAX_DESCRIPTION_LENGTH {
        errors.push(format!(
            "description exceeds {MAX_DESCRIPTION_LENGTH} characters ({})",
            description.chars().count()
        ));
    }
    errors
}

fn load_skill_from_file(
    file_path: &Path,
    source: &str,
    scope: &str,
) -> (Option<Skill>, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let is_declared = file_path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md");
    let raw = match fs::read_to_string(file_path) {
        Ok(s) => s,
        Err(e) => {
            diagnostics.push(Diagnostic {
                kind: "warning".into(),
                message: e.to_string(),
                path: file_path.to_path_buf(),
            });
            return (None, diagnostics);
        }
    };
    let (frontmatter, _body) = match parse_frontmatter(&raw) {
        Ok(v) => v,
        Err(e) => {
            if is_declared {
                diagnostics.push(Diagnostic {
                    kind: "warning".into(),
                    message: e.to_string(),
                    path: file_path.to_path_buf(),
                });
            }
            return (None, diagnostics);
        }
    };
    let description = frontmatter
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let has_description = !description.trim().is_empty();
    if !is_declared && !has_description {
        return (None, diagnostics);
    }
    for err in validate_description(&description) {
        diagnostics.push(Diagnostic {
            kind: "warning".into(),
            message: err,
            path: file_path.to_path_buf(),
        });
    }
    let parent_name = file_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("skill")
        .to_string();
    let name = frontmatter
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or(parent_name);
    for err in validate_name(&name) {
        diagnostics.push(Diagnostic {
            kind: "warning".into(),
            message: err,
            path: file_path.to_path_buf(),
        });
    }
    if !has_description {
        return (None, diagnostics);
    }
    let disable = frontmatter
        .get("disable-model-invocation")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    (
        Some(Skill {
            name,
            description,
            file_path: file_path.to_path_buf(),
            disable_model_invocation: disable,
            source: source.to_string(),
            scope: scope.to_string(),
        }),
        diagnostics,
    )
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn should_skip_entry(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

fn load_skills_from_dir_internal(
    dir: &Path,
    source: &str,
    scope: &str,
    include_root_files: bool,
    visited: &mut HashSet<PathBuf>,
    out: &mut LoadSkillsResult,
) {
    if !dir.exists() {
        return;
    }
    let canon = canonical(dir);
    if !visited.insert(canon) {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();

    // If this directory itself contains SKILL.md, it is a skill root and we do not recurse.
    for child in &children {
        if child.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
            let is_file = fs::metadata(child).map(|m| m.is_file()).unwrap_or(false)
                || !fs::metadata(child).map(|m| m.is_dir()).unwrap_or(false)
                    && fs::read_link(child).is_ok();
            if is_file {
                let (skill, diags) = load_skill_from_file(child, source, scope);
                if let Some(s) = skill {
                    out.skills.push(s);
                }
                out.diagnostics.extend(diags);
                return;
            }
        }
    }

    for child in children {
        let Some(name) = child
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
        else {
            continue;
        };
        if should_skip_entry(&name) {
            continue;
        }
        let meta = match fs::metadata(&child) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.is_dir() {
            let sub_canon = canonical(&child);
            if visited.contains(&sub_canon) {
                continue;
            }
            load_skills_from_dir_internal(&child, source, scope, false, visited, out);
        } else if meta.is_file() && include_root_files && name.ends_with(".md") {
            let (skill, diags) = load_skill_from_file(&child, source, scope);
            if let Some(s) = skill {
                out.skills.push(s);
            }
            out.diagnostics.extend(diags);
        }
    }
}

pub fn load_skills_from_dir(dir: &Path, source: &str, scope: &str) -> LoadSkillsResult {
    let mut out = LoadSkillsResult::default();
    let mut visited = HashSet::new();
    load_skills_from_dir_internal(dir, source, scope, true, &mut visited, &mut out);
    out
}

fn repo_root(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn agents_skill_dirs(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut current = Some(cwd.to_path_buf());
    let root = repo_root(cwd);
    while let Some(dir) = current {
        let candidate = dir.join(".agents").join("skills");
        if candidate.is_dir() {
            dirs.push(candidate);
        }
        if let Some(r) = &root
            && dir == *r
        {
            break;
        }
        current = dir.parent().map(|p| p.to_path_buf());
    }
    dirs
}

#[derive(Debug, Clone, Default)]
pub struct LoadSkillsOptions {
    pub cwd: PathBuf,
    pub agent_dir: PathBuf,
    pub skill_paths: Vec<PathBuf>,
    pub include_defaults: bool,
    pub include_project: bool,
}

pub fn load_skills(options: &LoadSkillsOptions) -> LoadSkillsResult {
    let cwd = options.cwd.clone();
    let agent_dir = options.agent_dir.clone();
    let skill_map = std::sync::Mutex::new(HashMap::<String, Skill>::new());
    let order = std::sync::Mutex::new(Vec::<String>::new());
    let real_paths = std::sync::Mutex::new(HashSet::<PathBuf>::new());
    let mut diagnostics = Vec::new();

    let add = |result: LoadSkillsResult, diagnostics: &mut Vec<Diagnostic>| {
        diagnostics.extend(result.diagnostics);
        for skill in result.skills {
            let real = canonical(&skill.file_path);
            if real_paths.lock().unwrap().contains(&real) {
                continue;
            }
            let mut map = skill_map.lock().unwrap();
            if let Some(existing) = map.get(&skill.name) {
                diagnostics.push(Diagnostic {
                    kind: "collision".into(),
                    message: format!("name \"{}\" collision", skill.name),
                    path: Path::new(&existing.file_path).to_path_buf(),
                });
                continue;
            }
            real_paths.lock().unwrap().insert(real);
            let skill_name = skill.name.clone();
            map.insert(skill_name.clone(), skill);
            order.lock().unwrap().push(skill_name);
        }
    };

    if options.include_defaults {
        add(
            load_skills_from_dir(&agent_dir.join("skills"), "user", "user"),
            &mut diagnostics,
        );
        if let Some(home) = dipi_ai::util::home_dir() {
            add(
                load_skills_from_dir(&home.join(".agents").join("skills"), "local", "user"),
                &mut diagnostics,
            );
        }
        if options.include_project {
            add(
                load_skills_from_dir(&cwd.join(".dipi").join("skills"), "project", "project"),
                &mut diagnostics,
            );
            for dir in agents_skill_dirs(&cwd) {
                add(
                    load_skills_from_dir(&dir, "local", "project"),
                    &mut diagnostics,
                );
            }
        }
    }

    for raw in &options.skill_paths {
        let resolved = resolve_path(raw, &cwd);
        if !resolved.exists() {
            diagnostics.push(Diagnostic {
                kind: "warning".into(),
                message: "skill path does not exist".into(),
                path: resolved,
            });
            continue;
        }
        let meta = match fs::metadata(&resolved) {
            Ok(m) => m,
            Err(e) => {
                diagnostics.push(Diagnostic {
                    kind: "warning".into(),
                    message: e.to_string(),
                    path: resolved,
                });
                continue;
            }
        };
        let source = if resolved.starts_with(agent_dir.join("skills")) {
            "user"
        } else if resolved.starts_with(cwd.join(".dipi").join("skills")) {
            "project"
        } else {
            "path"
        };
        let scope = match source {
            "user" => "user",
            "project" => "project",
            _ => "temporary",
        };
        if meta.is_dir() {
            add(
                load_skills_from_dir(&resolved, source, scope),
                &mut diagnostics,
            );
        } else if meta.is_file() && resolved.extension().and_then(|e| e.to_str()) == Some("md") {
            let (skill, diags) = load_skill_from_file(&resolved, source, scope);
            let result = LoadSkillsResult {
                skills: skill.into_iter().collect(),
                diagnostics: diags,
            };
            add(result, &mut diagnostics);
        } else {
            diagnostics.push(Diagnostic {
                kind: "warning".into(),
                message: "skill path is not a markdown file".into(),
                path: resolved,
            });
        }
    }

    let map = skill_map.into_inner().unwrap();
    let names = order.into_inner().unwrap();
    let skills = names
        .into_iter()
        .filter_map(|n| map.get(&n).cloned())
        .collect();
    LoadSkillsResult {
        skills,
        diagnostics,
    }
}

pub fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Format available skills for the system prompt.
pub fn format_skills_for_prompt(skills: &[Skill], file_read_tool: &str) -> String {
    let visible: Vec<&Skill> = skills
        .iter()
        .filter(|s| !s.disable_model_invocation)
        .collect();
    if visible.is_empty() {
        return String::new();
    }
    let instruction = match file_read_tool {
        "read" => "Use the read tool to load a skill's file when the task matches its description.",
        "bash" => "Use bash to load a skill's file when the task matches its description.",
        _ => "Load a skill's file when the task matches its description.",
    };
    let mut lines = vec![
        "\n\nThe following skills provide specialized instructions for specific tasks.".to_string(),
        instruction.to_string(),
        "Resolve relative paths against the skill's directory (parent of SKILL.md). Use absolute paths in tool calls.".to_string(),
        String::new(),
        "<available_skills>".to_string(),
    ];
    for skill in visible {
        lines.push("  <skill>".into());
        lines.push(format!("    <name>{}</name>", escape_xml(&skill.name)));
        lines.push(format!(
            "    <description>{}</description>",
            escape_xml(&skill.description)
        ));
        lines.push(format!(
            "    <location>{}</location>",
            escape_xml(&skill.file_path.to_string_lossy())
        ));
        lines.push("  </skill>".into());
    }
    lines.push("</available_skills>".into());
    lines.join("\n")
}

/// Expand `~` and resolve relative to cwd.
pub fn resolve_path(path: impl AsRef<Path>, cwd: &Path) -> PathBuf {
    let raw = path.as_ref();
    let s = raw.to_string_lossy();
    if s == "~"
        && let Some(home) = dipi_ai::util::home_dir()
    {
        return home;
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\"))
        && let Some(home) = dipi_ai::util::home_dir()
    {
        return home.join(rest);
    }
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    }
}

/// Load the skill instructions for `/name [args]` invocation.
pub fn expand_skill_command(skills: &[Skill], input: &str) -> Option<String> {
    let trimmed = input.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], rest[i..].trim()),
        None => (rest, ""),
    };
    let skill = skills.iter().find(|s| s.name == name)?;
    let raw = fs::read_to_string(&skill.file_path).ok()?;
    let content = strip_frontmatter(&raw);
    let mut block = format!(
        "<skill name=\"{}\" location=\"{}\">\n{}\n</skill>",
        skill.name,
        skill.file_path.to_string_lossy(),
        content
    );
    if !args.is_empty() {
        block.push_str("\n\n");
        block.push_str(args);
    }
    Some(block)
}

// ============================================================================
// Prompt templates
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct PromptTemplate {
    pub name: String,
    pub description: String,
    pub content: String,
    pub file_path: PathBuf,
    pub scope: String,
}

fn load_template_from_file(path: &Path, scope: &str) -> Option<PromptTemplate> {
    let raw = fs::read_to_string(path).ok()?;
    let (fm, body) = parse_frontmatter(&raw).ok()?;
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("template")
        .to_string();
    let mut description = fm
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if description.is_empty()
        && let Some(first) = body.lines().find(|l| !l.trim().is_empty())
    {
        description = first.trim().chars().take(60).collect();
        if first.trim().chars().count() > 60 {
            description.push_str("...");
        }
    }
    Some(PromptTemplate {
        name,
        description,
        content: body,
        file_path: path.to_path_buf(),
        scope: scope.to_string(),
    })
}

fn load_templates_from_dir(dir: &Path, scope: &str) -> Vec<PromptTemplate> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.extension().and_then(|e| e.to_str()) == Some("md")
            && fs::metadata(&path).map(|m| m.is_file()).unwrap_or(false)
            && let Some(t) = load_template_from_file(&path, scope)
        {
            out.push(t);
        }
    }
    out
}

pub fn load_prompt_templates(
    cwd: &Path,
    agent_dir: &Path,
    prompt_paths: &[PathBuf],
    include_defaults: bool,
    include_project: bool,
) -> Vec<PromptTemplate> {
    let mut out = Vec::new();
    if include_defaults {
        out.extend(load_templates_from_dir(&agent_dir.join("prompts"), "user"));
        if include_project {
            out.extend(load_templates_from_dir(
                &cwd.join(".dipi").join("prompts"),
                "project",
            ));
        }
    }
    for raw in prompt_paths {
        let resolved = resolve_path(raw, cwd);
        if resolved.is_dir() {
            out.extend(load_templates_from_dir(&resolved, "temporary"));
        } else if resolved.extension().and_then(|e| e.to_str()) == Some("md")
            && let Some(t) = load_template_from_file(&resolved, "temporary")
        {
            out.push(t);
        }
    }
    // Deduplicate by name keeping first.
    let mut seen = HashSet::new();
    out.retain(|t| seen.insert(t.name.clone()));
    out
}

/// Shell-like command argument splitting used by prompt templates.
pub fn parse_command_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' && i + 1 < chars.len() && chars[i + 1] == q {
                current.push(q);
                i += 1;
            } else if c == q {
                quote = None;
            } else {
                current.push(c);
            }
        } else if (c == '"' || c == '\'') && !has_token {
            quote = Some(c);
            has_token = true;
        } else if c.is_whitespace() {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(c);
            has_token = true;
        }
        i += 1;
    }
    if has_token {
        args.push(current);
    }
    args
}

/// Substitute `$1`, `$@`, `$ARGUMENTS`, `${N:-default}`, `${@:N}` placeholders.
pub fn substitute_args(content: &str, args: &[String]) -> String {
    let all_args = args.join(" ");
    let re = Regex::new(
        r"\$\{(\d+|ARGUMENTS|@):-([^}]*)\}|\$\{@:(\d+)(?::(\d+))?\}|\$(ARGUMENTS|@|\d+)",
    )
    .unwrap();
    let args_owned: Vec<String> = args.to_vec();
    let all_owned = all_args.clone();
    re.replace_all(content, |caps: &regex::Captures| {
        if let Some(target) = caps.get(1) {
            let default = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            let target = target.as_str();
            let value = if target == "@" || target == "ARGUMENTS" {
                all_owned.clone()
            } else {
                target
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| args_owned.get(n.saturating_sub(1)).cloned())
                    .unwrap_or_default()
            };
            return if value.is_empty() {
                default.to_string()
            } else {
                value
            };
        }
        if let Some(start) = caps.get(3) {
            let mut idx = start.as_str().parse::<usize>().unwrap_or(1);
            if idx == 0 {
                idx = 1;
            }
            let start_idx = idx - 1;
            if start_idx >= args_owned.len() {
                return String::new();
            }
            if let Some(len) = caps.get(4) {
                let len = len.as_str().parse::<usize>().unwrap_or(0);
                return args_owned
                    .iter()
                    .skip(start_idx)
                    .take(len)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            return args_owned[start_idx..].join(" ");
        }
        let simple = caps.get(5).map(|m| m.as_str()).unwrap_or("");
        if simple == "ARGUMENTS" || simple == "@" {
            return all_owned.clone();
        }
        simple
            .parse::<usize>()
            .ok()
            .and_then(|n| args_owned.get(n.saturating_sub(1)).cloned())
            .unwrap_or_default()
    })
    .into_owned()
}

pub fn expand_prompt_template(input: &str, templates: &[PromptTemplate]) -> String {
    if !input.starts_with('/') {
        return input.to_string();
    }
    let rest = &input[1..];
    let (name, args_string) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], rest[i..].trim()),
        None => (rest, ""),
    };
    let Some(template) = templates.iter().find(|t| t.name == name) else {
        return input.to_string();
    };
    let args = parse_command_args(args_string);
    substitute_args(&template.content, &args)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[allow(dead_code)]
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dipi-skills-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn empty_and_unclosed_frontmatter_do_not_panic() {
        let (yaml, body) = parse_frontmatter("---\n---\nbody\n").unwrap();
        assert_eq!(yaml.len(), 0);
        assert_eq!(body, "body");
        let (yaml, body) = parse_frontmatter("---\n---").unwrap();
        assert_eq!(yaml.len(), 0);
        assert_eq!(body, "");
        let (yaml, body) = parse_frontmatter("---\nname: x\nno closing").unwrap();
        assert!(yaml.is_empty());
        assert_eq!(body, "---\nname: x\nno closing");
        let (yaml, body) = parse_frontmatter("---").unwrap();
        assert!(yaml.is_empty());
        assert_eq!(body, "---");
    }

    #[test]
    fn frontmatter_and_validation() {
        let (fm, body) = parse_frontmatter("---\nname: \"my-skill\"\ndescription: Hello world\ndisable-model-invocation: true\n---\nBody line\n").unwrap();
        assert_eq!(fm.get("name").unwrap(), "my-skill");
        assert_eq!(fm.get("description").unwrap(), "Hello world");
        assert_eq!(
            fm.get("disable-model-invocation").unwrap(),
            &Value::Bool(true)
        );
        assert_eq!(body, "Body line");
        assert!(
            validate_name("Good")
                .iter()
                .any(|e| e.contains("invalid characters"))
        );
        assert!(
            validate_name("bad--name")
                .iter()
                .any(|e| e.contains("consecutive"))
        );
        assert!(!validate_description("").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn discovery_symlinks_collisions_and_commands() {
        let root = temp_dir("discovery");
        let agent_dir = root.join("agent");
        let cwd = root.join("cwd");
        let external = root.join("external-skill");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(
            external.join("SKILL.md"),
            "---\nname: ext\ndescription: External skill\n---\nExternal body",
        )
        .unwrap();
        let skills = agent_dir.join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        symlink(&external, skills.join("ext-link")).unwrap();
        // duplicate name in another dir should lose and produce collision diagnostic
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            other.join("SKILL.md"),
            "---\nname: ext\ndescription: Duplicate\n---\nDup",
        )
        .unwrap();
        let res = load_skills(&LoadSkillsOptions {
            cwd: cwd.clone(),
            agent_dir: agent_dir.clone(),
            skill_paths: vec![other],
            include_defaults: true,
            include_project: true,
        });
        assert_eq!(res.skills.len(), 1);
        assert_eq!(res.skills[0].name, "ext");
        assert!(res.diagnostics.iter().any(|d| d.kind == "collision"));
        let expanded = expand_skill_command(&res.skills, "/ext do it").unwrap();
        assert!(expanded.contains("<skill name=\"ext\""));
        assert!(expanded.ends_with("do it"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn prompt_template_arg_substitution() {
        let args = parse_command_args("one \"two words\" 'three'");
        assert_eq!(args, vec!["one", "two words", "three"]);
        assert_eq!(
            substitute_args("$1 $2 $@", &args),
            "one two words one two words three"
        );
        assert_eq!(
            substitute_args("${1:-default} ${@:2}", &args),
            "one two words three"
        );
        assert_eq!(substitute_args("${9:-fallback}", &args), "fallback");
    }

    #[test]
    fn loads_real_machine_skill_directory_read_only() {
        let Some(home) = dipi_ai::util::home_dir() else {
            return;
        };
        let agent_dir = home.join(".dipi");
        let skills_dir = agent_dir.join("skills");
        if !skills_dir.exists() {
            return;
        }
        let cwd = std::env::temp_dir();
        let result = load_skills(&LoadSkillsOptions {
            cwd,
            agent_dir,
            skill_paths: vec![],
            include_defaults: true,
            include_project: true,
        });
        // On this machine the user skill directory contains symlinked skill directories
        // (diagram-design, gorden-ppt-skill); at minimum loading must succeed without panics.
        assert!(
            result
                .skills
                .iter()
                .all(|s| !s.name.is_empty() && !s.description.is_empty())
        );
        if skills_dir.symlink_metadata().is_ok() {
            let has_entries = std::fs::read_dir(&skills_dir)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
            if has_entries {
                assert!(
                    !result.skills.is_empty(),
                    "expected symlinked machine skills to load: {:?}",
                    result.diagnostics
                );
            }
        }
    }
}
