use super::*;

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
        let value = strip_yaml_comment(value).trim();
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

fn strip_yaml_comment(value: &str) -> &str {
    let mut chars = value.char_indices();
    let mut quote: Option<char> = None;
    while let Some((idx, c)) = chars.next() {
        if let Some(q) = quote {
            if q == '"' && c == '\\' {
                let _ = chars.next();
                continue;
            }
            if q == '\'' && c == '\'' {
                if chars.clone().next().is_some_and(|(_, next)| next == '\'') {
                    let _ = chars.next();
                } else {
                    quote = None;
                }
                continue;
            }
            if c == q {
                quote = None;
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            continue;
        }
        if c == '#' {
            let boundary = idx == 0
                || value[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
            if boundary {
                return value[..idx].trim_end();
            }
        }
    }
    value
}

fn parse_yaml_scalar(value: &str) -> Value {
    let v = strip_yaml_comment(value).trim();
    if let Some(stripped) = v.strip_prefix('"')
        && let Some(inner) = stripped.strip_suffix('"')
    {
        let mut unescaped = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                unescaped.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => unescaped.push('\n'),
                Some('t') => unescaped.push('\t'),
                Some('r') => unescaped.push('\r'),
                Some('"') => unescaped.push('"'),
                Some('\\') => unescaped.push('\\'),
                Some(other) => {
                    unescaped.push('\\');
                    unescaped.push(other);
                }
                None => unescaped.push('\\'),
            }
        }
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
        _ => Value::String(v.to_string()),
    }
}

pub fn parse_frontmatter(content: &str) -> Result<(Map<String, Value>, String), String> {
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
