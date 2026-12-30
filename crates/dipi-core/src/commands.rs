//! Single source of truth for built-in slash commands and the /help text.
//!
//! Keeping the catalog in `dipi-core` lets the server expose it over RPC while
//! the TUI and other clients share the same data without a `dipi-core` ->
//! `dipi-client` dependency cycle.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinCommand {
    /// Command name without the leading slash (e.g. "help").
    pub name: &'static str,
    pub description: &'static str,
    /// Usage shown in /help output (e.g. "/new [dir]").
    pub usage: &'static str,
    /// Alternate names accepted by the dispatcher (without slash).
    pub aliases: &'static [&'static str],
    /// Appears in `/` autocomplete.
    pub completable: bool,
    /// Appears in the `/help` Commands: line.
    pub help_visible: bool,
}

pub const HINTS_TEXT: &str = "Enter send/steer · Ctrl+E queue · Ctrl+J newline · Ctrl+B sidebar · Ctrl+U next unread/streaming · Ctrl+F find · Ctrl+T select · Ctrl+N new session · Ctrl+R rename session · Ctrl+Z undo · Ctrl+Y redo · Ctrl+P cycle model · Shift+Tab cycle thinking · PgUp/PgDn scroll · Up/Down history · Esc abort · Ctrl+O toggle visible folds · Ctrl+Q quit";

/// Usage text for the dynamic MCP prompt command; inserted into /help after /mcp.
pub const MCP_PROMPT_USAGE: &str = "/mcp:<server>:<prompt> [key=value ...]";

pub const BUILTIN_COMMANDS: &[BuiltinCommand] = &[
    BuiltinCommand {
        name: "help",
        description: "Show available slash commands and hints",
        usage: "/help",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "clear",
        description: "Clear transcript and pending attachments",
        usage: "/clear",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "new",
        description: "Start a new session, optionally in a directory",
        usage: "/new [dir]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "cd",
        description: "Show cwd or start a new session in a directory",
        usage: "/cd [dir]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "cwd",
        description: "Show or change the working directory",
        usage: "/cwd",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "sessions",
        description: "List saved sessions",
        usage: "/sessions",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "resume",
        description: "Resume a session by number, id, or path",
        usage: "/resume [n|id|path]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "delete",
        description: "Delete current (with confirmation) or saved session",
        usage: "/delete [n|id|path]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "model",
        description: "Switch model by query or cycle",
        usage: "/model [pattern]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "models",
        description: "List available models",
        usage: "/models",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "thinking",
        description: "Set or cycle thinking level",
        usage: "/thinking [level]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "compact",
        description: "Compact conversation context",
        usage: "/compact [instructions]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "context",
        description: "Show context window usage",
        usage: "/context",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "name",
        description: "Set session display name",
        usage: "/name <name>",
        aliases: &["rename"],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "workspace-name",
        description: "Set a workspace label for this session",
        usage: "/workspace-name [name|-]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "attach",
        description: "Attach an image or text file from a path",
        usage: "/attach <path>",
        aliases: &["file"],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "detach",
        description: "Remove pending attachments",
        usage: "/detach [n]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "session",
        description: "Show current session info",
        usage: "/session",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "skills",
        description: "List loaded skills",
        usage: "/skills",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "mcp",
        description: "Show MCP servers, prompts, and usage",
        usage: "/mcp [prompts]",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "copy",
        description: "Copy a message or selection to the clipboard",
        usage: "/copy",
        aliases: &[],
        completable: false,
        help_visible: true,
    },
    BuiltinCommand {
        name: "reload",
        description: "Reload config, skills, and MCP resources",
        usage: "/reload",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "reconnect",
        description: "Reconnect to the serve daemon and reload state",
        usage: "/reconnect",
        aliases: &[],
        completable: true,
        help_visible: true,
    },
    BuiltinCommand {
        name: "quit",
        description: "Quit dipi",
        usage: "/quit",
        aliases: &["exit"],
        completable: true,
        help_visible: true,
    },
    // Dispatch-only local commands (not shown in /help or autocomplete,
    // matching the existing TUI behavior).
    BuiltinCommand {
        name: "find",
        description: "Search the transcript",
        usage: "/find",
        aliases: &[],
        completable: false,
        help_visible: false,
    },
    BuiltinCommand {
        name: "find-next",
        description: "Jump to the next search match",
        usage: "/find-next",
        aliases: &[],
        completable: false,
        help_visible: false,
    },
    BuiltinCommand {
        name: "find-prev",
        description: "Jump to the previous search match",
        usage: "/find-prev",
        aliases: &[],
        completable: false,
        help_visible: false,
    },
];

pub fn builtin_commands() -> &'static [BuiltinCommand] {
    BUILTIN_COMMANDS
}

/// Builds the exact `/help` text:
///   Commands: /help /clear ... /mcp [prompts] /mcp:<server>:<prompt> [key=value ...] /copy /reload /reconnect /quit
///   Hints: <HINTS_TEXT>
pub fn help_text() -> String {
    let mut parts: Vec<&str> = Vec::new();
    for cmd in BUILTIN_COMMANDS.iter().filter(|c| c.help_visible) {
        parts.push(cmd.usage);
        if cmd.name == "mcp" {
            parts.push(MCP_PROMPT_USAGE);
        }
    }
    format!("Commands: {}\nHints: {}", parts.join(" "), HINTS_TEXT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_matches_expected_completion_entries() {
        let names: Vec<&str> = BUILTIN_COMMANDS
            .iter()
            .filter(|c| c.completable)
            .map(|c| c.name)
            .collect();
        assert_eq!(names.len(), 23);
        assert!(names.contains(&"help"));
        assert!(names.contains(&"reconnect"));
        assert!(!names.contains(&"copy"));
        assert!(!names.contains(&"find"));
        assert!(BUILTIN_COMMANDS.iter().all(|c| !c.description.is_empty()));
        assert!(BUILTIN_COMMANDS.iter().all(|c| c.usage.starts_with('/')));
    }

    #[test]
    fn help_text_is_byte_identical_to_previous_tui_string() {
        let expected = "Commands: /help /clear /new [dir] /cd [dir] /cwd /sessions /resume [n|id|path] /delete [n|id|path] /model [pattern] /models /thinking [level] /compact [instructions] /context /name <name> /workspace-name [name|-] /attach <path> /detach [n] /session /skills /mcp [prompts] /mcp:<server>:<prompt> [key=value ...] /copy /reload /reconnect /quit\nHints: Enter send/steer · Ctrl+E queue · Ctrl+J newline · Ctrl+B sidebar · Ctrl+U next unread/streaming · Ctrl+F find · Ctrl+T select · Ctrl+N new session · Ctrl+R rename session · Ctrl+Z undo · Ctrl+Y redo · Ctrl+P cycle model · Shift+Tab cycle thinking · PgUp/PgDn scroll · Up/Down history · Esc abort · Ctrl+O toggle visible folds · Ctrl+Q quit";
        assert_eq!(help_text(), expected);
    }

    #[test]
    fn aliases_do_not_collide_with_primary_names() {
        for cmd in BUILTIN_COMMANDS {
            for alias in cmd.aliases {
                assert!(
                    !BUILTIN_COMMANDS.iter().any(|c| c.name == *alias),
                    "alias {alias} collides with a command name"
                );
            }
        }
    }
}
