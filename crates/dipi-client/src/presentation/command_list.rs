//! Built-in slash command list and fuzzy command/file completion filtering.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutocompleteKind {
    Slash,
    File,
}

#[derive(Debug, Clone)]
pub struct AutocompleteItem {
    pub value: String,
    pub label: String,
    pub description: String,
    pub is_dir: bool,
}

pub fn builtin_commands() -> Vec<AutocompleteItem> {
    let entries = [
        ("help", "Show available slash commands and hints"),
        ("clear", "Clear transcript and pending attachments"),
        ("new", "Start a new session, optionally in a directory"),
        ("cd", "Show cwd or start a new session in a directory"),
        ("cwd", "Show or change the working directory"),
        ("sessions", "List saved sessions"),
        ("resume", "Resume a session by number, id, or path"),
        (
            "delete",
            "Delete current (with confirmation) or saved session",
        ),
        ("model", "Switch model by query or cycle"),
        ("models", "List available models"),
        ("thinking", "Set or cycle thinking level"),
        ("compact", "Compact conversation context"),
        ("context", "Show context window usage"),
        ("name", "Set session display name"),
        ("workspace-name", "Set a workspace label for this session"),
        ("attach", "Attach an image or text file from a path"),
        ("detach", "Remove pending attachments"),
        ("session", "Show current session info"),
        ("skills", "List loaded skills"),
        ("mcp", "Show MCP servers, prompts, and usage"),
        ("reload", "Reload config, skills, and MCP resources"),
        (
            "reconnect",
            "Reconnect to the serve daemon and reload state",
        ),
        ("quit", "Quit dipi"),
    ];
    entries
        .into_iter()
        .map(|(name, description)| AutocompleteItem {
            value: name.to_string(),
            label: name.to_string(),
            description: description.to_string(),
            is_dir: false,
        })
        .collect()
}

pub fn fuzzy_score(haystack: &str, query: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let haystack = haystack.to_lowercase();
    let query = query.to_lowercase();
    if haystack == query {
        return Some(100);
    }
    if haystack.starts_with(&query) {
        return Some(80);
    }
    if haystack.contains(&query) {
        return Some(50);
    }
    let mut chars = haystack.chars();
    for wanted in query.chars() {
        if !chars.any(|c| c == wanted) {
            return None;
        }
    }
    Some(20)
}

pub fn filter_command_items(items: &[AutocompleteItem], prefix: &str) -> Vec<AutocompleteItem> {
    let query = prefix.trim_start_matches('/');
    let mut scored: Vec<(i32, usize, AutocompleteItem)> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let score = fuzzy_score(&item.value, query).or_else(|| {
            item.value
                .strip_prefix("skill:")
                .and_then(|bare| fuzzy_score(bare, query))
        });
        if let Some(score) = score {
            scored.push((score, idx, item.clone()));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(50)
        .map(|(_, _, item)| item)
        .collect()
}

pub fn filter_file_items(
    dirs: &[String],
    files: &[String],
    query: &str,
    fuzzy: bool,
) -> Vec<AutocompleteItem> {
    let query = query.trim_start_matches('@');
    let mut scored: Vec<(i32, usize, String, AutocompleteItem)> = Vec::new();
    for (is_dir, path) in dirs
        .iter()
        .map(|p| (true, p))
        .chain(files.iter().map(|p| (false, p)))
    {
        if !fuzzy && !query.is_empty() && !path.starts_with(query) {
            continue;
        }
        let basename = path.rsplit('/').next().unwrap_or(path);
        let score = if query.is_empty() {
            0
        } else {
            let base_score = fuzzy_score(basename, query).unwrap_or(-100);
            let path_score = fuzzy_score(path, query).map(|s| s - 10).unwrap_or(-100);
            let score = base_score.max(path_score);
            if score < 0 {
                continue;
            }
            score
        };
        let score = score + if is_dir { 10 } else { 0 };
        let depth = path.matches('/').count();
        let value = if is_dir {
            format!("{path}/")
        } else {
            path.clone()
        };
        let label = if is_dir {
            format!("{basename}/")
        } else {
            basename.to_string()
        };
        scored.push((
            score,
            depth,
            path.clone(),
            AutocompleteItem {
                value,
                label,
                description: path.clone(),
                is_dir,
            },
        ));
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.len().cmp(&b.2.len()))
            .then(a.2.cmp(&b.2))
    });
    scored
        .into_iter()
        .take(50)
        .map(|(_, _, _, item)| item)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_commands_include_expected_core_entries() {
        let items = builtin_commands();
        assert!(items.iter().any(|i| i.value == "attach"));
        assert!(items.iter().any(|i| i.value == "compact"));
        assert!(items.iter().any(|i| i.value == "help"));
    }

    #[test]
    fn command_filter_prefers_prefix_then_fuzzy() {
        let items = builtin_commands();
        let filtered = filter_command_items(&items, "/mod");
        assert_eq!(filtered[0].value, "model");
        let empty = filter_command_items(&items, "/zzzz");
        assert!(empty.is_empty());
    }

    #[test]
    fn file_filter_prefix_and_fuzzy() {
        let dirs = vec!["src".to_string()];
        let files = vec!["src/main.rs".to_string(), "README.md".to_string()];
        let prefix = filter_file_items(&dirs, &files, "@src/m", false);
        assert_eq!(prefix[0].value, "src/main.rs");
        let fuzzy = filter_file_items(&dirs, &files, "@rm", true);
        assert!(fuzzy.iter().any(|i| i.value == "README.md"));
        let fuzzy = filter_file_items(&dirs, &files, "@sr", true);
        assert!(fuzzy.iter().any(|i| i.value == "src/"));
    }
}
