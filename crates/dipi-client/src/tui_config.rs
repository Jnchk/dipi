//! `<agent_dir>/tui.json` — TUI-side launch/client configuration.
//!
//! Server/agent configuration stays in `settings.json`; dynamic client state
//! (layout, unread cursors) stays in `tui-state.json`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn default_auto_start_serve() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TuiConfig {
    /// Start a local `dipi serve` when no local daemon is listening and no
    /// remote `host` is selected.
    #[serde(default = "default_auto_start_serve")]
    pub auto_start_serve: bool,
    /// Also start a local `dipi serve` when a remote `host` is selected.
    /// Default false: a configured remote endpoint does not spawn a local
    /// daemon unless explicitly requested.
    #[serde(default)]
    pub auto_start_serve_with_host: bool,
    /// Remote serve endpoint (`host:port`, `http://`, `https://`, `ws://`,
    /// `wss://`). Overridden by CLI `--host`.
    #[serde(default)]
    pub host: Option<String>,
    /// Remote serve auth token (supports `$VAR` / `!command` / `@path`).
    /// Prefer `--token` or `DIPI_SERVE_TOKEN`; CLI/env take precedence.
    #[serde(default)]
    pub token: Option<String>,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            auto_start_serve: true,
            auto_start_serve_with_host: false,
            host: None,
            token: None,
        }
    }
}

pub fn tui_config_path(agent_dir: &Path) -> PathBuf {
    agent_dir.join("tui.json")
}

pub fn load_tui_config_from(path: &Path) -> (TuiConfig, Vec<String>) {
    let mut diagnostics = Vec::new();
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (TuiConfig::default(), diagnostics);
        }
        Err(e) => {
            diagnostics.push(format!("Failed to read {}: {e}", path.display()));
            return (TuiConfig::default(), diagnostics);
        }
    };
    match serde_json::from_str::<TuiConfig>(&raw) {
        Ok(config) => (config, diagnostics),
        Err(e) => {
            diagnostics.push(format!("Failed to parse {}: {e}", path.display()));
            (TuiConfig::default(), diagnostics)
        }
    }
}

/// Load `tui.json`, creating a default file when it does not exist so the
/// auto-start switches are discoverable/editable.
pub fn load_or_create_tui_config(agent_dir: &Path) -> (TuiConfig, Vec<String>) {
    let path = tui_config_path(agent_dir);
    if !path.exists() {
        let mut diagnostics = Vec::new();
        let default_config = TuiConfig::default();
        let raw = serde_json::to_string_pretty(&default_config).unwrap_or_else(|_| "{}".into());
        if let Err(e) = std::fs::create_dir_all(agent_dir)
            .and_then(|_| std::fs::write(&path, format!("{raw}\n")))
        {
            diagnostics.push(format!("Failed to create {}: {e}", path.display()));
        }
        return (default_config, diagnostics);
    }
    load_tui_config_from(&path)
}

impl TuiConfig {
    /// Resolve the effective remote host: CLI `--host` overrides `tui.json`.
    pub fn effective_host(&self, cli_host: Option<&str>) -> Option<String> {
        cli_host
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
    }

    /// Whether the TUI should try to start a local serve daemon. When a remote
    /// host is selected, only `autoStartServeWithHost` enables a local daemon.
    pub fn should_auto_start_local(&self, host_selected: bool) -> bool {
        if host_selected {
            self.auto_start_serve_with_host
        } else {
            self.auto_start_serve
        }
    }
}

fn read_token_file(raw: &str) -> Result<String, String> {
    let path = raw.trim_start_matches('@').trim();
    if path.is_empty() {
        return Err("Empty token file path".into());
    }
    let expanded = dipi_ai::util::expand_tilde(std::path::Path::new(path))
        .to_string_lossy()
        .into_owned();
    let content = std::fs::read_to_string(&expanded)
        .map_err(|e| format!("Cannot read token file {expanded}: {e}"))?;
    let token = content.trim();
    if token.is_empty() {
        return Err(format!("Token file {expanded} is empty"));
    }
    if token.contains(['\r', '\n', ' ']) {
        return Err(format!("Token file {expanded} contains whitespace"));
    }
    Ok(token.to_string())
}

/// Resolve the remote auth token. Precedence: CLI `--token` > env
/// `DIPI_SERVE_TOKEN` > `tui.json` `token`. Values support `$VAR`,
/// `!command`, and `@path` (read a persisted `<socket>.token` file).
pub fn resolve_remote_token(
    cli_token: Option<&str>,
    env_token: Option<&str>,
    config_token: Option<&str>,
) -> (Option<String>, Vec<String>) {
    let mut diagnostics = Vec::new();
    for (source, candidate) in [
        ("--token", cli_token),
        ("DIPI_SERVE_TOKEN", env_token),
        ("tui.json token", config_token),
    ] {
        if let Some(raw) = candidate.map(str::trim).filter(|s| !s.is_empty()) {
            let resolved = if raw.starts_with('@') {
                read_token_file(raw)
            } else {
                match dipi_mcp::resolve_config_value(raw, &BTreeMap::new()) {
                    Some(resolved) => {
                        let token = resolved.trim();
                        if token.is_empty() {
                            Err("token value resolved to empty".into())
                        } else {
                            Ok(token.to_string())
                        }
                    }
                    None => Err(
                        "token value could not be resolved; set --token or DIPI_SERVE_TOKEN".into(),
                    ),
                }
            };
            match resolved {
                Ok(token) => return (Some(token), diagnostics),
                Err(e) => diagnostics.push(format!("{source}: {e}")),
            }
        }
    }
    (None, diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_auto_start_policy() {
        let config = TuiConfig::default();
        assert!(config.auto_start_serve);
        assert!(!config.auto_start_serve_with_host);
        assert!(config.should_auto_start_local(false));
        assert!(!config.should_auto_start_local(true));
        let config = TuiConfig {
            auto_start_serve_with_host: true,
            ..Default::default()
        };
        assert!(config.should_auto_start_local(true));
    }

    #[test]
    fn load_parse_and_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tui.json");
        std::fs::write(
            &path,
            r#"{"autoStartServe":false,"autoStartServeWithHost":true,"host":"127.0.0.1:9000"}"#,
        )
        .unwrap();
        let (config, diags) = load_tui_config_from(&path);
        assert!(diags.is_empty(), "{diags:?}");
        assert!(!config.auto_start_serve);
        assert!(config.auto_start_serve_with_host);
        assert_eq!(config.host.as_deref(), Some("127.0.0.1:9000"));

        std::fs::write(&path, "{not json").unwrap();
        let (config, diags) = load_tui_config_from(&path);
        assert_eq!(config, TuiConfig::default());
        assert!(diags.iter().any(|d| d.contains("Failed to parse")));
    }

    #[test]
    fn creates_default_file_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        let (config, diags) = load_or_create_tui_config(&agent_dir);
        assert!(diags.is_empty(), "{diags:?}");
        assert!(config.auto_start_serve);
        assert!(!config.auto_start_serve_with_host);
        let raw = std::fs::read_to_string(agent_dir.join("tui.json")).unwrap();
        assert!(raw.contains("\"autoStartServe\": true"), "{raw}");
        assert!(raw.contains("\"autoStartServeWithHost\": false"), "{raw}");
    }

    #[test]
    fn host_and_token_precedence() {
        let config = TuiConfig {
            host: Some("config:8765".into()),
            ..Default::default()
        };
        assert_eq!(
            config.effective_host(Some("cli:9000")).as_deref(),
            Some("cli:9000")
        );
        assert_eq!(
            config.effective_host(Some("  ")).as_deref(),
            Some("config:8765")
        );
        assert_eq!(
            TuiConfig::default()
                .effective_host(Some("cli:1"))
                .as_deref(),
            Some("cli:1")
        );

        let (token, diags) = resolve_remote_token(Some("cli"), Some("env"), Some("cfg"));
        assert_eq!(token.as_deref(), Some("cli"));
        assert!(diags.is_empty());
        let (token, _) = resolve_remote_token(None, Some("env"), Some("cfg"));
        assert_eq!(token.as_deref(), Some("env"));
        let (token, _) = resolve_remote_token(None, None, Some("literal-token"));
        assert_eq!(token.as_deref(), Some("literal-token"));
        let (token, _) = resolve_remote_token(None, None, Some("$DIPI_TEST_TOKEN_NOT_SET"));
        assert!(token.is_none());
        let (token, diags) = resolve_remote_token(None, None, Some("!false"));
        assert!(token.is_none());
        assert!(!diags.is_empty());
        // CLI/env values support the same !command/$VAR resolution as tui.json.
        let (token, diags) = resolve_remote_token(Some("!echo cli-resolved"), None, None);
        assert_eq!(token.as_deref(), Some("cli-resolved"));
        assert!(diags.is_empty(), "{diags:?}");
        let (token, diags) = resolve_remote_token(None, Some("!echo env-resolved"), Some("cfg"));
        assert_eq!(token.as_deref(), Some("env-resolved"));
        assert!(diags.is_empty(), "{diags:?}");
        let (token, diags) = resolve_remote_token(Some("!exit 3"), Some("env-fallback"), None);
        assert_eq!(token.as_deref(), Some("env-fallback"));
        assert!(
            diags
                .iter()
                .any(|d| d.contains("--token") && d.contains("could not be resolved")),
            "{diags:?}"
        );
        let (token, diags) =
            resolve_remote_token(None, Some("$DIPI_TEST_TOKEN_NOT_SET"), Some("cfg-fallback"));
        assert_eq!(token.as_deref(), Some("cfg-fallback"));
        assert!(
            diags
                .iter()
                .any(|d| d.contains("DIPI_SERVE_TOKEN") && d.contains("could not be resolved")),
            "{diags:?}"
        );

        let dir = tempfile::tempdir().unwrap();
        let token_path = dir.path().join("serve.token");
        std::fs::write(&token_path, "file-token-123\n").unwrap();
        let raw = format!("@{}", token_path.display());
        let (token, diags) = resolve_remote_token(None, None, Some(&raw));
        assert_eq!(token.as_deref(), Some("file-token-123"));
        assert!(diags.is_empty(), "{diags:?}");
        let (token, diags) = resolve_remote_token(Some(&raw), None, None);
        assert_eq!(token.as_deref(), Some("file-token-123"));
        assert!(diags.is_empty(), "{diags:?}");
        let missing = format!("@{}", dir.path().join("missing.token").display());
        let (token, diags) = resolve_remote_token(Some(&missing), None, None);
        assert!(token.is_none());
        assert!(
            diags.iter().any(|d| d.contains("Cannot read token file")),
            "{diags:?}"
        );
    }
}
