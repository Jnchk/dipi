use crate::naming::normalize_server_name;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    // stdio
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
    // http
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    // shared
    #[serde(default)]
    pub timeout: Option<f64>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub exposure: Option<String>,
    #[serde(rename = "toolExposure", default)]
    pub tool_exposure: BTreeMap<String, String>,
    #[serde(flatten, default)]
    pub extra: BTreeMap<String, Value>,
}

fn default_true() -> bool {
    true
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: None,
            command: None,
            args: vec![],
            env: BTreeMap::new(),
            cwd: None,
            url: None,
            headers: BTreeMap::new(),
            timeout: None,
            description: None,
            exposure: None,
            tool_exposure: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ResolvedTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<PathBuf>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone)]
pub struct ResolvedServer {
    pub name: String,
    pub config: McpServerConfig,
    pub transport: ResolvedTransport,
    pub timeout_ms: u64,
    pub exposure: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedMcpConfig {
    pub servers: BTreeMap<String, McpServerConfig>,
    pub diagnostics: Vec<String>,
}

pub const VALID_EXPOSURES: [&str; 4] = ["codemode", "deferred", "direct", "hidden"];
fn normalize_exposure(value: &str) -> Option<String> {
    let normalized = if value == "codemode-deferred" {
        "codemode".to_string()
    } else {
        value.to_string()
    };
    VALID_EXPOSURES
        .contains(&normalized.as_str())
        .then_some(normalized)
}

fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn is_override_entry(raw: &Value) -> bool {
    raw.get("command").is_none() && raw.get("url").is_none() && raw.get("type").is_none()
}

/// Validate and normalize one server entry. Returns error message on invalid config.
pub fn validate_server(name: &str, raw: &Value) -> Result<McpServerConfig, String> {
    if !valid_server_name(name) {
        return Err(format!(
            "invalid server name \"{name}\" (use letters, digits, \"_\" and \"-\")"
        ));
    }
    let obj = raw
        .as_object()
        .ok_or_else(|| format!("server \"{name}\" must be an object"))?;
    if let Some(kind) = obj.get("type").and_then(|v| v.as_str()) {
        if kind == "sse" {
            return Err(format!(
                "server \"{name}\": legacy SSE transport is not supported; use the streamable HTTP URL"
            ));
        }
        if !matches!(kind, "stdio" | "http" | "streamable-http") {
            return Err(format!("server \"{name}\": invalid type \"{kind}\""));
        }
    }
    if let Some(enabled) = obj.get("enabled")
        && !enabled.is_boolean()
    {
        return Err(format!("server \"{name}\": enabled must be a boolean"));
    }
    if let Some(timeout) = obj.get("timeout")
        && !timeout
            .as_f64()
            .is_some_and(|t| t > 0.0 && t.is_finite() && t * 1000.0 <= u64::MAX as f64)
    {
        return Err(format!(
            "server \"{name}\": timeout must be a positive finite number of seconds"
        ));
    }
    let has_url = obj.get("url").and_then(|v| v.as_str()).is_some();
    let has_command = obj.get("command").and_then(|v| v.as_str()).is_some();
    if has_url && has_command {
        return Err(format!(
            "server \"{name}\": specify either \"command\" (stdio) or \"url\" (streamable HTTP), not both"
        ));
    }
    if has_url {
        let url = obj.get("url").and_then(|v| v.as_str()).unwrap_or("");
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(format!(
                "server \"{name}\": url must be an http or https URL"
            ));
        }
        if let Some(headers) = obj.get("headers")
            && !headers
                .as_object()
                .is_some_and(|m| m.values().all(|v| v.is_string()))
        {
            return Err(format!(
                "server \"{name}\": headers must map names to strings"
            ));
        }
        if let Some(kind) = obj.get("type").and_then(|v| v.as_str())
            && !matches!(kind, "http" | "streamable-http")
        {
            return Err(format!(
                "server \"{name}\": type must be http or streamable-http for a URL entry"
            ));
        }
    } else if has_command {
        if let Some(args) = obj.get("args")
            && !args
                .as_array()
                .is_some_and(|a| a.iter().all(|v| v.is_string()))
        {
            return Err(format!(
                "server \"{name}\": args must be an array of strings"
            ));
        }
        if let Some(env) = obj.get("env")
            && !env
                .as_object()
                .is_some_and(|m| m.values().all(|v| v.is_string()))
        {
            return Err(format!("server \"{name}\": env must map names to strings"));
        }
        if let Some(cwd) = obj.get("cwd")
            && !cwd.is_string()
        {
            return Err(format!("server \"{name}\": cwd must be a string"));
        }
        if let Some(kind) = obj.get("type").and_then(|v| v.as_str())
            && kind != "stdio"
        {
            return Err(format!(
                "server \"{name}\": type must be stdio for a command entry"
            ));
        }
    } else {
        return Err(format!(
            "server \"{name}\": needs either \"command\" (stdio) or \"url\" (streamable HTTP)"
        ));
    }
    let mut config: McpServerConfig =
        serde_json::from_value(raw.clone()).map_err(|e| format!("server \"{name}\": {e}"))?;
    if let Some(exp) = config.exposure.clone() {
        let Some(exp) = normalize_exposure(&exp) else {
            return Err(format!(
                "server \"{name}\": exposure must be one of \"codemode\", \"deferred\", \"direct\", \"hidden\""
            ));
        };
        config.exposure = Some(exp);
    }
    for (tool, exp) in config.tool_exposure.clone() {
        let Some(exp) = normalize_exposure(&exp) else {
            return Err(format!(
                "server \"{name}\": toolExposure \"{tool}\" must be one of \"codemode\", \"deferred\", \"direct\", \"hidden\""
            ));
        };
        config.tool_exposure.insert(tool, exp);
    }
    Ok(config)
}

/// Parse and merge an mcp.json file into a loaded config (project overrides user).
pub fn merge_mcp_file(loaded: &mut LoadedMcpConfig, path: &Path) -> Result<(), String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: Value =
        serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
    let Some(servers) = value.get("mcpServers").and_then(|v| v.as_object()) else {
        return Err(format!("{}: missing mcpServers object", path.display()));
    };
    let mut normalized_names: BTreeMap<String, String> = BTreeMap::new();
    for (name, entry) in servers {
        let norm = normalize_server_name(name);
        if let Some(existing) = normalized_names.get(&norm)
            && existing != name
        {
            loaded.diagnostics.push(format!(
                "server \"{name}\" conflicts with server \"{existing}\" (names differing only in '-' and '_')"
            ));
            continue;
        }
        if name.is_empty() || !valid_server_name(name) {
            loaded.diagnostics.push(format!(
                "invalid server name \"{name}\" (use letters, digits, \"_\" and \"-\")"
            ));
            continue;
        }
        if is_override_entry(entry) {
            if let Some(existing) = loaded.servers.get_mut(name) {
                if let Some(enabled) = entry.get("enabled").and_then(|v| v.as_bool()) {
                    existing.enabled = enabled;
                }
                if let Some(raw) = entry.get("exposure") {
                    if let Some(exp) = raw.as_str() {
                        match normalize_exposure(exp) {
                            Some(exp) => existing.exposure = Some(exp),
                            None => loaded.diagnostics.push(format!(
                                "server \"{name}\": exposure \"{exp}\" must be one of \"codemode\", \"deferred\", \"direct\", \"hidden\""
                            )),
                        }
                    } else {
                        loaded
                            .diagnostics
                            .push(format!("server \"{name}\": exposure must be a string"));
                    }
                }
                if let Some(te) = entry.get("toolExposure") {
                    if let Some(te) = te.as_object() {
                        for (k, v) in te {
                            if let Some(raw) = v.as_str() {
                                match normalize_exposure(raw) {
                                    Some(exp) => {
                                        existing.tool_exposure.insert(k.clone(), exp);
                                    }
                                    None => loaded.diagnostics.push(format!(
                                        "server \"{name}\": toolExposure \"{k}\" value \"{raw}\" must be one of \"codemode\", \"deferred\", \"direct\", \"hidden\""
                                    )),
                                }
                            } else {
                                loaded.diagnostics.push(format!(
                                    "server \"{name}\": toolExposure \"{k}\" must be a string"
                                ));
                            }
                        }
                    } else {
                        loaded
                            .diagnostics
                            .push(format!("server \"{name}\": toolExposure must be an object"));
                    }
                }
            } else {
                loaded.diagnostics.push(format!(
                    "server \"{name}\": override entry has no user-level server to override"
                ));
            }
            continue;
        }
        match validate_server(name, entry) {
            Ok(cfg) => {
                loaded.servers.insert(name.clone(), cfg);
                normalized_names.insert(norm, name.clone());
            }
            Err(err) => loaded.diagnostics.push(err),
        }
    }
    Ok(())
}

pub fn load_mcp_config(agent_dir: &Path, cwd: &Path, include_project: bool) -> LoadedMcpConfig {
    let mut loaded = LoadedMcpConfig::default();
    let user_path = agent_dir.join("mcp.json");
    if user_path.exists()
        && let Err(e) = merge_mcp_file(&mut loaded, &user_path)
    {
        loaded.diagnostics.push(e);
    }
    if include_project {
        let project_path = cwd.join(".dipi").join("mcp.json");
        if project_path.exists()
            && let Err(e) = merge_mcp_file(&mut loaded, &project_path)
        {
            loaded.diagnostics.push(e);
        }
    }
    loaded
}

/// Resolve `$VAR`, `${VAR}`, `$$`, `$!`, and `!command` config values.
pub fn resolve_config_value(value: &str, env: &BTreeMap<String, String>) -> Option<String> {
    if let Some(command) = value.strip_prefix('!') {
        let mut cmd = dipi_ai::util::shell_command(command);
        for (key, val) in env {
            cmd.env(key, val);
        }
        let output = cmd.output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return if text.is_empty() { None } else { Some(text) };
    }
    let mut out = String::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if i + 1 >= chars.len() {
            out.push('$');
            break;
        }
        let next = chars[i + 1];
        if next == '$' || next == '!' {
            out.push(next);
            i += 2;
            continue;
        }
        if next == '{' {
            if let Some(rel_end) = chars[i + 2..].iter().position(|c| *c == '}') {
                let end = i + 2 + rel_end;
                let name: String = chars[i + 2..end].iter().collect();
                if valid_env_name(&name) {
                    let val = lookup_env(&name, env)?;
                    out.push_str(&val);
                    i = end + 1;
                    continue;
                }
                let literal: String = chars[i..=end].iter().collect();
                out.push_str(&literal);
                i = end + 1;
                continue;
            }
            out.push('$');
            i += 1;
            continue;
        }
        if next.is_ascii_alphabetic() || next == '_' {
            let mut end = i + 2;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let name: String = chars[i + 1..end].iter().collect();
            let val = lookup_env(&name, env)?;
            out.push_str(&val);
            i = end;
            continue;
        }
        out.push('$');
        i += 1;
    }
    Some(out)
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn lookup_env(name: &str, env: &BTreeMap<String, String>) -> Option<String> {
    env.get(name).cloned().or_else(|| std::env::var(name).ok())
}

pub fn resolve_servers(
    loaded: &LoadedMcpConfig,
    cwd: &Path,
    extra_env: &BTreeMap<String, String>,
) -> (Vec<ResolvedServer>, Vec<String>) {
    let mut servers = Vec::new();
    let mut diagnostics = loaded.diagnostics.clone();
    let mut seen_normalized: BTreeMap<String, String> = BTreeMap::new();
    for (name, config) in &loaded.servers {
        let norm = normalize_server_name(name);
        if let Some(existing) = seen_normalized.get(&norm)
            && existing != name
        {
            diagnostics.push(format!(
                "server \"{name}\" conflicts with server \"{existing}\" (names differing only in '-' and '_')"
            ));
            continue;
        }
        seen_normalized.insert(norm, name.clone());
        if !config.enabled {
            continue;
        }
        if config.command.is_some() && config.url.is_some() {
            diagnostics.push(format!(
                "server \"{name}\": specify either \"command\" (stdio) or \"url\" (streamable HTTP), not both"
            ));
            continue;
        }
        let mut env = extra_env.clone();
        for (k, v) in &config.env {
            match resolve_config_value(v, &env) {
                Some(resolved) => {
                    env.insert(k.clone(), resolved);
                }
                None => diagnostics.push(format!(
                    "server \"{name}\": failed to resolve env value for {k}"
                )),
            }
        }
        let timeout_ms = (config.timeout.unwrap_or(60.0) * 1000.0).round() as u64;
        let transport = if let Some(command) = &config.command {
            let resolved_command = match resolve_config_value(command, &env) {
                Some(c) => c,
                None => {
                    diagnostics.push(format!("server \"{name}\": failed to resolve command"));
                    continue;
                }
            };
            let mut args = Vec::new();
            let mut failed = false;
            for arg in &config.args {
                match resolve_config_value(arg, &env) {
                    Some(a) => args.push(a),
                    None => {
                        diagnostics.push(format!("server \"{name}\": failed to resolve argument"));
                        failed = true;
                        break;
                    }
                }
            }
            if failed {
                continue;
            }
            let cwd_resolved = if let Some(cwd_raw) = &config.cwd {
                match resolve_config_value(cwd_raw, &env) {
                    Some(resolved) => {
                        let raw = dipi_ai::util::expand_tilde(Path::new(&resolved));
                        Some(if raw.is_absolute() {
                            raw
                        } else {
                            cwd.join(raw)
                        })
                    }
                    None => {
                        diagnostics.push(format!("server \"{name}\": failed to resolve cwd"));
                        continue;
                    }
                }
            } else {
                None
            };
            ResolvedTransport::Stdio {
                command: resolved_command,
                args,
                env,
                cwd: cwd_resolved,
            }
        } else if let Some(url) = &config.url {
            let resolved_url = match resolve_config_value(url, &env) {
                Some(u) => u,
                None => {
                    diagnostics.push(format!("server \"{name}\": failed to resolve url"));
                    continue;
                }
            };
            let mut headers = Vec::new();
            for (k, v) in &config.headers {
                match resolve_config_value(v, &env) {
                    Some(rv) => headers.push((k.clone(), rv)),
                    None => {
                        diagnostics.push(format!("server \"{name}\": failed to resolve header {k}"))
                    }
                }
            }
            ResolvedTransport::Http {
                url: resolved_url,
                headers,
            }
        } else {
            diagnostics.push(format!("server \"{name}\": no transport"));
            continue;
        };
        let exposure = config.exposure.clone().unwrap_or_else(|| "codemode".into());
        servers.push(ResolvedServer {
            name: name.clone(),
            config: config.clone(),
            transport,
            timeout_ms,
            exposure,
            description: config.description.clone(),
        });
    }
    (servers, diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_override_rejects_invalid_exposure_values() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-mcp-config-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let agent_dir = dir.join("agent");
        let project = dir.join("project");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::create_dir_all(project.join(".dipi")).unwrap();
        std::fs::write(
            agent_dir.join("mcp.json"),
            r#"{"mcpServers":{"srv":{"command":"echo","args":["ok"],"exposure":"direct"}}}"#,
        )
        .unwrap();
        std::fs::write(
            project.join(".dipi/mcp.json"),
            r#"{"mcpServers":{"srv":{"exposure":"hidden2","toolExposure":{"tool":"bogus"}}}}"#,
        )
        .unwrap();
        let loaded = load_mcp_config(&agent_dir, &project, true);
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|d| d.contains("exposure") && d.contains("hidden2")),
            "{:?}",
            loaded.diagnostics
        );
        assert!(
            loaded
                .diagnostics
                .iter()
                .any(|d| d.contains("toolExposure") && d.contains("bogus")),
            "{:?}",
            loaded.diagnostics
        );
        assert_eq!(
            loaded
                .servers
                .get("srv")
                .and_then(|s| s.exposure.as_deref()),
            Some("direct")
        );
        assert!(!loaded.servers["srv"].tool_exposure.contains_key("tool"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod resolution_tests {
    use super::*;

    #[test]
    fn invalid_timeouts_are_rejected() {
        for timeout in [
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(1e300),
        ] {
            let raw = serde_json::json!({
                "command": "echo",
                "timeout": timeout
            });
            assert!(validate_server("srv", &raw).is_err(), "accepted {timeout}");
        }
        let raw = serde_json::json!({"command": "echo", "timeout": 5});
        let cfg = validate_server("srv", &raw).unwrap();
        assert_eq!(cfg.timeout, Some(5.0));
    }

    #[test]
    fn unresolved_cwd_skips_server_with_diagnostic() {
        let dir = std::env::temp_dir().join(format!(
            "dipi-mcp-cwd-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let agent_dir = dir.join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "srv": {
                        "command": "echo",
                        "cwd": "$DIPI_MCP_CWD_UNDEFINED_TEST"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let loaded = load_mcp_config(&agent_dir, &dir, false);
        let (servers, diagnostics) = resolve_servers(&loaded, &dir, &BTreeMap::new());
        assert!(servers.is_empty(), "unexpected servers: {servers:?}");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.contains("srv") && d.contains("failed to resolve cwd")),
            "{diagnostics:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod transport_conflict_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dual_command_and_url_config_is_rejected() {
        let raw = json!({
            "command": "echo",
            "url": "https://example.test/mcp"
        });
        let err = validate_server("dual", &raw).unwrap_err();
        assert!(err.contains("not both"), "{err}");
        let mut loaded = LoadedMcpConfig::default();
        loaded.servers.insert(
            "dual".into(),
            McpServerConfig {
                command: Some("echo".into()),
                url: Some("https://example.test/mcp".into()),
                ..Default::default()
            },
        );
        let (servers, diagnostics) = resolve_servers(&loaded, Path::new("."), &BTreeMap::new());
        assert!(servers.is_empty(), "{servers:?}");
        assert!(
            diagnostics.iter().any(|d| d.contains("not both")),
            "{diagnostics:?}"
        );
    }
}
