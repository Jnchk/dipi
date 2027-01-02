//! Session title, path, token, and display-width text helpers.

use unicode_width::UnicodeWidthChar;

/// Make terminal control characters safe for display using visible control
/// pictures (ESC -> ␛, BEL -> ␇, DEL -> ␡, C1 -> �) while preserving newlines;
/// tabs expand to four spaces so display widths stay consistent. Copy helpers
/// decode C0 pictures back to the original bytes.
pub fn sanitize_control_chars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\n' {
            out.push('\n');
        } else if c == '\t' {
            out.push_str("    ");
        } else if c.is_control() {
            let code = c as u32;
            if code <= 0x1f
                && let Some(picture) = char::from_u32(0x2400 + code)
            {
                out.push(picture);
            } else if code == 0x7f {
                out.push('\u{2421}');
            } else {
                out.push('\u{FFFD}');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Reverse the visible C0 control-picture escaping for copied text so copies
/// preserve the original content rather than the safe display decoration.
pub fn decode_control_chars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let code = c as u32;
        if (0x2400..=0x241f).contains(&code) {
            if let Some(original) = char::from_u32(code - 0x2400) {
                out.push(original);
            }
        } else if c == '\u{2421}' {
            out.push('\u{7f}');
        } else {
            out.push(c);
        }
    }
    out
}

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
    let text = sanitize_control_chars(text).replace('\n', " ");
    if display_width(&text) <= width {
        return text;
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
    let sanitized = sanitize_control_chars(text);
    let mut lines = Vec::new();
    for raw_line in sanitized.split('\n') {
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
    dipi_session::default_session_title(created)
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
    let bytes = unified.as_bytes();
    let unc = unified.starts_with("//");
    let drive = if !unc && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        Some(unified[..2].to_string())
    } else {
        None
    };
    let absolute = unified.starts_with('/') || unc || drive.is_some();
    let body = if unc || drive.is_some() {
        &unified[2..]
    } else {
        &unified[..]
    };
    let mut parts: Vec<&str> = Vec::new();
    let mut protected_unc_root = 0usize;
    for part in body.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.len() > protected_unc_root {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => {
                parts.push(other);
                if unc && protected_unc_root < 2 {
                    protected_unc_root = parts.len();
                }
            }
        }
    }
    let joined = parts.join("/");
    if let Some(drive) = drive {
        return Some(if joined.is_empty() {
            format!("{drive}/")
        } else {
            format!("{drive}/{joined}")
        });
    }
    if unc {
        return Some(if joined.is_empty() {
            "//".into()
        } else {
            format!("//{joined}")
        });
    }
    if joined.is_empty() {
        return Some(if absolute { "/".into() } else { ".".into() });
    }
    Some(if absolute {
        format!("/{joined}")
    } else {
        joined
    })
}

#[cfg(test)]
mod control_tests {
    use super::*;

    #[test]
    fn control_chars_are_sanitized_for_display_and_decoded_on_copy() {
        let raw = "hi\x1b[2J\x1b]0;evil\x07\x1b]52;c;abc\x07\u{9b}2J\x7f";
        let safe = sanitize_control_chars(raw);
        assert!(!safe.contains('\x1b'));
        assert!(!safe.contains('\x07'));
        assert!(!safe.contains('\u{9b}'));
        assert!(safe.contains("␛[2J"));
        assert!(safe.contains("␛]0;evil␇"));
        assert!(safe.contains('�'));
        assert!(safe.contains('␡'));
        assert!(decode_control_chars(&safe).starts_with("hi\x1b[2J"));
        assert!(decode_control_chars(&safe).contains('\x07'));
        let lines = wrap_text("a\x1b[1Ab", 10);
        assert_eq!(lines, vec!["a␛[1Ab"]);
        assert_eq!(wrap_text("a\tb", 12), vec!["a    b"]);
        assert_eq!(truncate_chars("ab\x1bcd", 10), "ab␛cd");
    }
}

#[cfg(test)]
mod normalize_modified_path_tests {
    use super::normalize_modified_path;

    #[test]
    fn windows_drive_roots_are_preserved() {
        assert_eq!(
            normalize_modified_path("C:\\project\\..\\..\\Windows\\x.txt").as_deref(),
            Some("C:/Windows/x.txt")
        );
        assert_eq!(normalize_modified_path("C:/../x").as_deref(), Some("C:/x"));
        assert_eq!(
            normalize_modified_path("C:/a/../../x").as_deref(),
            Some("C:/x")
        );
        assert_eq!(
            normalize_modified_path("//server/share/../x").as_deref(),
            Some("//server/share/x")
        );
        assert_eq!(
            normalize_modified_path("//server/share/a/../../x").as_deref(),
            Some("//server/share/x")
        );
    }
}
