//! Session title, path, token, and display-width text helpers.

use unicode_width::UnicodeWidthChar;

pub fn char_display_width(c: char) -> usize {
    if c == '\t' {
        4
    } else {
        UnicodeWidthChar::width(c).unwrap_or(0)
    }
}

pub fn display_width(text: &str) -> usize {
    text.chars().map(char_display_width).sum()
}

/// Truncate a string to fit in `width` terminal cells, appending ` …` when needed.
pub fn truncate_chars(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if display_width(text) <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }
    let budget = width.saturating_sub(2);
    let mut out = String::new();
    let mut used = 0usize;
    for c in text.chars() {
        let w = char_display_width(c);
        if used + w > budget {
            break;
        }
        out.push(c);
        used += w;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        return "…".to_string();
    }
    out.push_str(" …");
    out
}

pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut used = 0usize;
        for c in raw_line.chars() {
            let w = char_display_width(c);
            if !current.is_empty() && used + w > width {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(c);
            used += w;
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub fn format_tokens(tokens: u64) -> String {
    let (value, suffix) = if tokens >= 1_000_000 {
        (tokens as f64 / 1_000_000.0, "M")
    } else if tokens >= 1_000 {
        (tokens as f64 / 1_000.0, "k")
    } else {
        return tokens.to_string();
    };
    if (value.fract()).abs() < 0.05 {
        format!("{value:.0}{suffix}")
    } else {
        format!("{value:.1}{suffix}")
    }
}

pub fn format_file_size(size: u64) -> String {
    if size >= 1024 * 1024 {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    } else if size >= 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{size} B")
    }
}

pub fn shorten_cwd_with_home(cwd: &str, home: Option<&str>) -> String {
    let cwd = cwd.trim();
    if let Some(home) = home
        .map(|h| h.trim_end_matches(['/', '\\']))
        .filter(|h| !h.is_empty())
    {
        if cwd == home {
            return "~".into();
        }
        if let Some(rest) = cwd.strip_prefix(&format!("{home}/")) {
            return format!("~/{rest}");
        }
        if let Some(rest) = cwd.strip_prefix(&format!("{home}\\")) {
            return format!("~/{}", rest.replace('\\', "/"));
        }
    }
    cwd.to_string()
}

pub fn display_cwd(cwd: &str) -> String {
    let home_dir = dipi_core::config::home_dir();
    let home = home_dir.to_string_lossy();
    shorten_cwd_with_home(cwd, Some(home.as_ref()))
}

pub fn session_display_title(name: Option<&str>, first_message: &str, created: &str) -> String {
    if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
        return name.to_string();
    }
    let first = first_message.trim();
    if !first.is_empty() && first != "(no messages)" {
        return first.chars().take(40).collect();
    }
    dipi_core::session::default_session_title(created)
}

pub fn session_choice_key(id: &str, path: &std::path::Path) -> String {
    if !id.is_empty() {
        format!("id:{id}")
    } else {
        format!("path:{}", path.to_string_lossy())
    }
}

/// Normalize a tool-reported file path for unique-counting and previews.
pub fn normalize_modified_path(raw: &str) -> Option<String> {
    let unified = raw.trim().replace('\\', "/");
    if unified.is_empty() {
        return None;
    }
    let absolute = unified.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in unified.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last()
                    && *last != ".."
                {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Some(if absolute { "/".into() } else { ".".into() });
    }
    let joined = parts.join("/");
    Some(if absolute {
        format!("/{joined}")
    } else {
        joined
    })
}
