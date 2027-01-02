use super::*;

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
            if c == '\\' && i + 1 < chars.len() && (chars[i + 1] == q || chars[i + 1] == '\\') {
                current.push(chars[i + 1]);
                i += 1;
            } else if c == q {
                quote = None;
            } else {
                current.push(c);
            }
        } else if c == '\\' && i + 1 < chars.len() {
            current.push(chars[i + 1]);
            has_token = true;
            i += 1;
        } else if c == '"' || c == '\'' {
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
                    .and_then(|n| (n > 0).then(|| args_owned.get(n - 1).cloned()).flatten())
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
            .and_then(|n| (n > 0).then(|| args_owned.get(n - 1).cloned()).flatten())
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
