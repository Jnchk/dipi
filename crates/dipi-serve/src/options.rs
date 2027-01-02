use super::*;

pub(crate) struct ServeOptions {
    pub(crate) socket: PathBuf,
    pub(crate) http: Option<String>,
    pub(crate) token: Option<String>,
    pub(crate) agent_dir: Option<PathBuf>,
    pub(crate) verbose: bool,
    pub(crate) help: bool,
}

pub(crate) fn serve_help() -> &'static str {
    "dipi serve - shared session daemon for dipi TUI and remote clients

Usage:
  dipi serve [options]
  dipi serve status [--socket <path>]   Show local daemon status and live sessions
  dipi serve stop [--socket <path>]     Ask the local daemon to shut down

Options:
  --socket <path>    Local endpoint path (default: $DIPI_SOCKET or
                     $XDG_RUNTIME_DIR/dipi/serve.sock, else temp dir). Unix uses
                     a Unix domain socket; Windows derives a named pipe from
                     this path.
  --http <addr>      Enable HTTP + WebSocket listener for remote clients (e.g.
                     127.0.0.1:8765); the browser Web UI is not served
  --token <token>    Auth token for HTTP/WebSocket clients (default: env
                     DIPI_SERVE_TOKEN or persisted <socket>.token file)
  --agent-dir <dir>  Default config directory for remote sessions
  --verbose          Enable structured debug log at <agent-dir>/logs/debug.jsonl
  -h, --help         Show this help

  Structured debug logging is off by default; enable it with --verbose or
  DIPI_DEBUG_LOG=1 (default file <agent-dir>/logs/debug.jsonl), `stderr`, or an
  explicit file path. Events are JSONL, timestamped, and redacted before writing.

Notes:
  Local TUI clients connect to the Unix socket (or Windows named pipe) and the
  TUI auto-starts this daemon when tui.json autoStartServe is enabled and no
  daemon is listening. Remote TUI clients use `dipi --host <host:port> --token
  <token>` against the HTTP/WebSocket listener. HTTP/WebSocket is disabled unless
  --http is given. /health reports readiness and /ws speaks the JSON protocol
  with token auth; no browser Web UI page is included. Browser clients can
  exchange the token for an HttpOnly session cookie via POST /auth/login
  (12h sliding), probe/renew it via GET /auth/session, and clear it via
  POST /auth/logout; /ws accepts Bearer, ?token=, or that cookie. Bind to 127.0.0.1 and
  use an SSH tunnel or TLS reverse proxy for remote access."
}

pub(crate) fn parse_serve_options(args: &[String]) -> Result<ServeOptions, String> {
    let mut opts = ServeOptions {
        socket: backend::default_socket_path(),
        http: None,
        token: None,
        agent_dir: None,
        verbose: false,
        help: false,
    };
    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        let mut next_value = |name: &str| -> Result<String, String> {
            if i + 1 >= args.len() {
                return Err(format!("{name} requires a value"));
            }
            i += 1;
            Ok(args[i].clone())
        };
        match arg.as_str() {
            "--socket" => opts.socket = PathBuf::from(next_value("--socket")?),
            "--http" | "--listen" => opts.http = Some(next_value("--http")?),
            "--token" => opts.token = Some(next_value("--token")?),
            "--agent-dir" => {
                let value = next_value("--agent-dir")?;
                if value.trim().is_empty() {
                    return Err("--agent-dir requires a non-empty path".into());
                }
                opts.agent_dir = Some(PathBuf::from(value));
            }
            "--verbose" => opts.verbose = true,
            "--help" | "-h" => opts.help = true,
            other => return Err(format!("Unknown serve option: {other}")),
        }
        i += 1;
    }
    Ok(opts)
}

#[cfg(test)]
mod eleventh_option_tests {
    use super::*;

    #[test]
    fn empty_agent_dir_option_is_rejected() {
        let args = vec!["--agent-dir".to_string(), String::new()];
        let err = parse_serve_options(&args).err().unwrap();
        assert!(err.contains("non-empty"), "{err}");
    }
}
