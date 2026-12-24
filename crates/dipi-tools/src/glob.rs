/// Minimal glob matching for find/grep/ls patterns (`*`, `?`, `**`, character classes).
pub fn glob_to_regex(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::from("^");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    // consume consecutive *
                    while i + 1 < chars.len() && chars[i + 1] == '*' {
                        i += 1;
                    }
                    if i + 1 < chars.len() && chars[i + 1] == '/' {
                        i += 1;
                        out.push_str("(?:.*/)?");
                    } else {
                        out.push_str(".*");
                    }
                } else {
                    out.push_str("[^/]*");
                }
            }
            '?' => out.push_str("[^/]"),
            '[' => {
                // copy character class until ']'
                out.push('[');
                i += 1;
                if i < chars.len() && (chars[i] == '!' || chars[i] == '^') {
                    out.push('^');
                    i += 1;
                }
                while i < chars.len() && chars[i] != ']' {
                    if chars[i] == '\\' {
                        out.push('\\');
                    }
                    out.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() {
                    out.push(']');
                }
            }
            '.' | '+' | '(' | ')' | '|' | '^' | '$' | '{' | '}' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out.push('$');
    out
}

pub fn glob_match(pattern: &str, path: &str, case_insensitive: bool) -> bool {
    let mut pat = pattern.to_string();
    // A trailing '/**' matches the directory itself too, as Pi adjusts for fd.
    if pat.ends_with("/**") {
        // Match either exact prefix or children.
        let prefix = &pat[..pat.len() - 3];
        if glob_match_raw(prefix, path, case_insensitive) {
            return true;
        }
        pat.push_str("/*");
    }
    glob_match_raw(&pat, path, case_insensitive)
}

fn glob_match_raw(pattern: &str, path: &str, case_insensitive: bool) -> bool {
    let regex_str = glob_to_regex(pattern);
    let regex_str = if case_insensitive {
        format!("(?i){regex_str}")
    } else {
        regex_str
    };
    regex::Regex::new(&regex_str)
        .map(|re| re.is_match(path))
        .unwrap_or(false)
}

/// Match as Pi's grep/find glob: with no `/`, matches the basename at any depth; otherwise anchored at root.
pub fn path_glob_match(pattern: &str, relative_path: &str, case_insensitive: bool) -> bool {
    let mut pat = pattern.to_string();
    let negated = pat.starts_with('!');
    if negated {
        pat = pat[1..].to_string();
    }
    while let Some(rest) = pat.strip_prefix("./") {
        pat = rest.to_string();
    }
    let matched = if pat.contains('/') {
        glob_match(&pat, relative_path, case_insensitive)
    } else {
        let basename = relative_path.rsplit('/').next().unwrap_or(relative_path);
        glob_match(&pat, basename, case_insensitive)
    };
    if negated { !matched } else { matched }
}
