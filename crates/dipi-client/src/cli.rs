use dipi_ai::ThinkingLevel;
use std::path::PathBuf;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CliArgs {
    pub help: bool,
    pub version: bool,
    pub print: bool,
    pub mode: Option<String>, // text, json, rpc
    pub provider: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub thinking: Option<ThinkingLevel>,
    pub models: Option<Vec<String>>,
    pub list_models: Option<Option<String>>,
    pub continue_session: bool,
    pub resume: bool,
    pub session: Option<String>,
    pub session_id: Option<String>,
    pub fork: Option<String>,
    pub session_dir: Option<PathBuf>,
    pub agent_dir: Option<PathBuf>,
    pub no_session: bool,
    pub name: Option<String>,
    pub tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub no_builtin_tools: bool,
    pub no_tools: bool,
    pub no_mcp: bool,
    pub skills: Vec<PathBuf>,
    pub no_skills: bool,
    pub prompt_templates: Vec<PathBuf>,
    pub no_prompt_templates: bool,
    pub no_context_files: bool,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Vec<String>,
    pub approve: bool,
    pub no_approve: bool,
    pub offline: bool,
    pub verbose: bool,
    pub export: Option<String>,
    #[serde(skip)]
    pub host: Option<String>,
    #[serde(skip)]
    pub token: Option<String>,
    pub messages: Vec<String>,
    pub file_args: Vec<String>,
    pub diagnostics: Vec<(String, String)>, // (level, message)
}

pub fn parse_args(args: &[String]) -> CliArgs {
    let mut out = CliArgs::default();
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        let mut take_value = |name: &str| -> Option<String> {
            if i + 1 >= args.len() {
                out.diagnostics
                    .push(("error".into(), format!("{name} requires a value")));
                return None;
            }
            i += 1;
            Some(args[i].clone())
        };
        if arg == "--" {
            for positional in &args[i + 1..] {
                if let Some(rest) = positional.strip_prefix('@') {
                    out.file_args.push(rest.to_string());
                } else {
                    out.messages.push(positional.clone());
                }
            }
            break;
        } else if arg == "--help" || arg == "-h" {
            out.help = true;
        } else if arg == "--version" || arg == "-v" {
            out.version = true;
        } else if arg == "--mode" {
            if let Some(value) = take_value("--mode") {
                if value == "text" || value == "json" || value == "rpc" {
                    out.mode = Some(value);
                } else {
                    out.diagnostics.push((
                        "error".into(),
                        format!("Invalid mode \"{value}\". Valid values: text, json, rpc"),
                    ));
                }
            }
        } else if arg == "--print" || arg == "-p" {
            out.print = true;
        } else if arg == "--continue" || arg == "-c" {
            out.continue_session = true;
        } else if arg == "--resume" || arg == "-r" {
            out.resume = true;
        } else if arg == "--provider" {
            out.provider = take_value("--provider");
        } else if arg == "--model" {
            out.model = take_value("--model");
        } else if arg == "--api-key" {
            out.api_key = take_value("--api-key");
        } else if arg == "--thinking" {
            if let Some(value) = take_value("--thinking") {
                if let Some(level) = ThinkingLevel::parse(&value) {
                    out.thinking = Some(level);
                } else {
                    out.diagnostics.push((
                        "warning".into(),
                        format!("Invalid thinking level \"{value}\". Valid values: off, minimal, low, medium, high, xhigh, max"),
                    ));
                }
            }
        } else if arg == "--models" {
            if let Some(value) = take_value("--models") {
                out.models = Some(
                    value
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
            }
        } else if arg == "--list-models" {
            if i + 1 < args.len() && !args[i + 1].starts_with('-') && !args[i + 1].starts_with('@')
            {
                i += 1;
                out.list_models = Some(Some(args[i].clone()));
            } else {
                out.list_models = Some(None);
            }
        } else if arg == "--session" {
            out.session = take_value("--session");
        } else if arg == "--session-id" {
            out.session_id = take_value("--session-id");
        } else if arg == "--fork" {
            out.fork = take_value("--fork");
        } else if arg == "--session-dir" {
            out.session_dir = take_value("--session-dir").map(PathBuf::from);
        } else if arg == "--agent-dir" {
            out.agent_dir = take_value("--agent-dir").map(PathBuf::from);
        } else if arg == "--no-session" {
            out.no_session = true;
        } else if arg == "--name" || arg == "-n" {
            out.name = take_value("--name");
        } else if arg == "--tools" || arg == "-t" {
            if let Some(value) = take_value("--tools") {
                out.tools = Some(split_list(&value));
            }
        } else if arg == "--exclude-tools" || arg == "-xt" {
            if let Some(value) = take_value("--exclude-tools") {
                out.exclude_tools = Some(split_list(&value));
            }
        } else if arg == "--no-tools" || arg == "-nt" {
            out.no_tools = true;
        } else if arg == "--no-builtin-tools" || arg == "-nbt" {
            out.no_builtin_tools = true;
        } else if arg == "--no-mcp" {
            out.no_mcp = true;
        } else if arg == "--skill" {
            if let Some(value) = take_value("--skill") {
                out.skills.push(PathBuf::from(value));
            }
        } else if arg == "--no-skills" || arg == "-ns" {
            out.no_skills = true;
        } else if arg == "--prompt-template" {
            if let Some(value) = take_value("--prompt-template") {
                out.prompt_templates.push(PathBuf::from(value));
            }
        } else if arg == "--no-prompt-templates" || arg == "-np" {
            out.no_prompt_templates = true;
        } else if arg == "--no-context-files" || arg == "-nc" {
            out.no_context_files = true;
        } else if arg == "--system-prompt" {
            out.system_prompt = take_value("--system-prompt");
        } else if arg == "--append-system-prompt" {
            if let Some(value) = take_value("--append-system-prompt") {
                out.append_system_prompt.push(value);
            }
        } else if arg == "--approve" || arg == "-a" {
            out.approve = true;
        } else if arg == "--no-approve" || arg == "-na" {
            out.no_approve = true;
        } else if arg == "--offline" {
            out.offline = true;
        } else if arg == "--verbose" {
            out.verbose = true;
        } else if arg == "--export" {
            out.export = take_value("--export");
        } else if arg == "--host" {
            out.host = take_value("--host");
        } else if arg == "--token" {
            out.token = take_value("--token");
        } else if arg == "--tui-mode" {
            let _ = take_value("--tui-mode");
        } else if arg == "--no-extensions"
            || arg == "-ne"
            || arg == "--no-themes"
            || arg == "--use-theme"
            || arg == "--extension"
            || arg == "-e"
            || arg == "--theme"
        {
            // Out-of-scope extension/theme options: accept and consume value where needed.
            if matches!(
                arg.as_str(),
                "--use-theme" | "--extension" | "-e" | "--theme"
            ) {
                let _ = take_value(arg);
            }
        } else if let Some(rest) = arg.strip_prefix('@') {
            out.file_args.push(rest.to_string());
        } else if arg.starts_with("--") {
            // Unknown long flags are retained by Pi for extensions; ignore them and consume a value if present.
            if let Some(eq) = arg.find('=') {
                let _ = eq;
            } else if i + 1 < args.len()
                && !args[i + 1].starts_with('-')
                && !args[i + 1].starts_with('@')
            {
                // Pi records unknown flag + next arg as value; keep compatibility.
                i += 1;
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            out.diagnostics
                .push(("error".into(), format!("Unknown option: {arg}")));
        } else {
            out.messages.push(arg.clone());
        }
        i += 1;
    }
    out.diagnostics.push(("info".into(), String::new()));
    out.diagnostics.retain(|(_, m)| !m.is_empty());
    out
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn help_text() -> String {
    format!(
        "dipi {VERSION} - AI coding assistant (Rust reimplementation of Pi)

Usage:
  dipi [options] [--] [@files...] [messages...]

Modes:
  -p, --print                    Non-interactive mode: process prompt and exit
  --mode <mode>                  Output mode: text (default), json, or rpc

Models:
  --provider <name>              Restrict model lookup to one provider (requires --model)
  --model <pattern>              Select model by ID, name, provider/id, optional :<thinking>
  --api-key <key>                Non-persistent API key override
  --thinking <level>             off, minimal, low, medium, high, xhigh, max
  --models <patterns>            Comma-separated model scope
  --list-models [search]         List available models and exit

Sessions:
  -c, --continue                 Continue the most recent session (all directories)
  -r, --resume                   Resume the most recent session
  --session <path|id>            Open a session by file path or full/partial ID
  --session-id <id>              Open/create the session with this ID
  --fork <path|id>               Fork a session into a new session in the current directory
  --session-dir <dir>            Override session storage directory
  --agent-dir <dir>              Override config directory (default ~/.dipi)
  --no-session                   Use an in-memory session (not persisted)
  -n, --name <name>              Set the session display name

Tools and resources:
  -t, --tools <list>             Comma-separated tool allowlist or +name/-name modifiers
  -xt, --exclude-tools <list>    Disable tools by name or pattern
  -nt, --no-tools                Disable all tools
  -nbt, --no-builtin-tools       Disable built-in tools
  --no-mcp                       Disable MCP servers for this run
  --skill <path>                 Load a skill file or directory (repeatable)
  --no-skills                    Disable discovered/configured skills
  --prompt-template <path>       Load a prompt template (repeatable)
  --no-prompt-templates          Disable discovered prompt templates
  -nc, --no-context-files        Disable AGENTS.md/CLAUDE.md discovery
  --system-prompt <text|path>    Replace the default system prompt
  --append-system-prompt <text|path>  Append to system prompt (repeatable)
  -a, --approve                  Trust project-local configuration
  -na, --no-approve              Ignore trust-gated project-local configuration

Other:
  serve [options]                Start shared session daemon (Unix socket / Windows
                                 named pipe; optional --http <addr> + --token <token>)
  serve status|stop              Show local daemon/live sessions or stop the daemon
  doctor                         Check config, provider/model credentials, MCP,
                                 local serve/token, terminal capabilities, debug log
  --host <host[:port]>           Connect the TUI to a remote serve HTTP/WebSocket
                                 endpoint (ws://, wss://, http://, https://, or host)
  --token <token>                Auth token for remote --host connections (default:
                                 DIPI_SERVE_TOKEN or tui.json token)
  --export <input> [output]      Export a session file to HTML and exit
  -h, --help                     Show this help
  -v, --version                  Show version
  --offline                      Disable automatic network activity
  --verbose                      Enable structured debug log (<agent_dir>/logs/debug.jsonl;
                                 or set DIPI_DEBUG_LOG=1|stderr|<path>; default off)
"
    )
}
