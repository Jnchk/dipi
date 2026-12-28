use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const CONFIG_DIR_NAME: &str = ".pi";

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub agent_dir: PathBuf,
    pub cwd: PathBuf,
    pub session_dir: Option<PathBuf>,
    pub no_session: bool,
}

impl AppPaths {
    pub fn resolve(
        agent_dir_arg: Option<&Path>,
        cwd: PathBuf,
        session_dir_cli: Option<&Path>,
    ) -> Self {
        let agent_dir = if let Some(dir) = agent_dir_arg {
            dir.to_path_buf()
        } else if let Some(env) = std::env::var_os("PI_CODING_AGENT_DIR") {
            PathBuf::from(env)
        } else {
            default_agent_dir()
        };
        let session_dir_env = std::env::var_os("PI_CODING_AGENT_SESSION_DIR").map(PathBuf::from);
        let session_dir_cli = session_dir_cli.map(|p| p.to_path_buf());
        Self {
            agent_dir: normalize_path(&agent_dir, &cwd),
            cwd: normalize_path(&cwd, &cwd),
            session_dir: session_dir_cli.or(session_dir_env),
            no_session: false,
        }
    }
}

pub fn default_agent_dir() -> PathBuf {
    default_agent_dir_for_home(&home_dir())
}

/// Default server agent/config directory for a given server home directory.
pub fn default_agent_dir_for_home(home: &Path) -> PathBuf {
    home.join(".dipi")
}

pub fn home_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home);
    }
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE")
            && !profile.is_empty()
        {
            return PathBuf::from(profile);
        }
        let drive = std::env::var_os("HOMEDRIVE");
        let path = std::env::var_os("HOMEPATH");
        if let (Some(drive), Some(path)) = (drive, path) {
            let mut joined = PathBuf::from(drive);
            joined.push(path);
            return joined;
        }
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/tmp")
    }
    #[cfg(windows)]
    {
        std::env::temp_dir()
    }
}

pub fn expand_tilde(path: &Path) -> PathBuf {
    expand_tilde_with_home(path, &home_dir())
}

/// Expand leading `~`, `~/`, or `~\` against an explicit home directory.
pub fn expand_tilde_with_home(path: &Path, home: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        return home.join(rest);
    }
    path.to_path_buf()
}

pub fn normalize_path(path: &Path, base: &Path) -> PathBuf {
    let expanded = expand_tilde(path);
    if expanded.is_absolute() {
        normalize_components(&expanded)
    } else {
        normalize_components(&base.join(expanded))
    }
}

fn normalize_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        use std::path::Component;
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSettings {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub reserve_tokens: Option<u64>,
    #[serde(default)]
    pub keep_recent_tokens: Option<u64>,
    /// Auto-compaction trigger as a percentage of the model context window.
    /// Manual `/compact` ignores this setting and always runs when requested.
    #[serde(default)]
    pub threshold_percent: Option<f64>,
    #[serde(default)]
    pub model_overrides: BTreeMap<String, CompactionModelOverride>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompactionModelOverride {
    #[serde(default)]
    pub reserve_tokens: Option<u64>,
    #[serde(default)]
    pub keep_recent_tokens: Option<u64>,
    #[serde(default)]
    pub threshold_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RetryProviderSettings {
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub max_retries: Option<u32>,
    #[serde(default)]
    pub max_retry_delay_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RetrySettings {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub max_retries: Option<u32>,
    #[serde(default)]
    pub base_delay_ms: Option<u64>,
    #[serde(default)]
    pub max_agent_delay_ms: Option<u64>,
    #[serde(default)]
    pub provider: Option<RetryProviderSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub default_provider: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_thinking_level: Option<String>,
    #[serde(default)]
    pub model_thinking_levels: BTreeMap<String, String>,
    #[serde(default)]
    pub thinking_budgets: BTreeMap<String, u64>,
    #[serde(default)]
    pub enabled_models: Option<Vec<String>>,
    #[serde(default)]
    pub default_tools: Option<Vec<String>>,
    #[serde(default)]
    pub session_dir: Option<String>,
    #[serde(default)]
    pub compaction: Option<CompactionSettings>,
    #[serde(default)]
    pub retry: Option<RetrySettings>,
    #[serde(rename = "httpIdleTimeoutMs", default)]
    pub http_idle_timeout_ms: Option<Value>,
    #[serde(default)]
    pub shell_path: Option<String>,
    #[serde(default)]
    pub shell_command_prefix: Option<String>,
    #[serde(default)]
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub prompts: Option<Vec<String>>,
    #[serde(default)]
    pub extensions: Option<Vec<String>>,
    #[serde(default)]
    pub default_project_trust: Option<String>,
    #[serde(default)]
    pub quiet_startup: Option<Value>,
    #[serde(default)]
    pub hide_thinking_block: Option<bool>,
    #[serde(default)]
    pub max_turns: Option<u32>,
    #[serde(default)]
    pub steering_mode: Option<String>,
    #[serde(default)]
    pub follow_up_mode: Option<String>,
    #[serde(flatten, default)]
    pub extra: BTreeMap<String, Value>,
}

pub fn deep_merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if let Some(existing) = b.get_mut(k) {
                    deep_merge(existing, v);
                } else {
                    b.insert(k.clone(), v.clone());
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

pub fn load_settings(
    agent_dir: &Path,
    cwd: &Path,
    include_project: bool,
) -> (Settings, Vec<String>) {
    let mut diagnostics = Vec::new();
    let mut merged = Value::Object(Default::default());
    let user_path = agent_dir.join("settings.json");
    load_json_into(&user_path, &mut merged, &mut diagnostics);
    if include_project {
        let project_path = cwd.join(CONFIG_DIR_NAME).join("settings.json");
        load_json_into(&project_path, &mut merged, &mut diagnostics);
    }
    let settings: Settings = match serde_json::from_value(merged) {
        Ok(s) => s,
        Err(e) => {
            diagnostics.push(format!("Failed to parse settings.json: {e}"));
            Settings::default()
        }
    };
    for (field, value) in [
        ("steeringMode", settings.steering_mode.as_deref()),
        ("followUpMode", settings.follow_up_mode.as_deref()),
    ] {
        if let Some(value) = value
            && !matches!(value, "one-at-a-time" | "all")
        {
            diagnostics.push(format!(
                "Invalid {field} {value:?}: expected \"one-at-a-time\" or \"all\"; using default"
            ));
        }
    }
    (settings, diagnostics)
}

fn load_json_into(path: &Path, target: &mut Value, diagnostics: &mut Vec<String>) {
    if !path.exists() {
        return;
    }
    match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(value) => deep_merge(target, &value),
            Err(e) => diagnostics.push(format!("{}: {e}", path.display())),
        },
        Err(e) => diagnostics.push(format!("{}: {e}", path.display())),
    }
}

impl Settings {
    pub fn default_tools_selection(&self) -> Vec<String> {
        apply_default_tools(
            vec![
                "read".into(),
                "bash".into(),
                "edit".into(),
                "write".into(),
                "cd".into(),
                "ask_user".into(),
            ],
            self.default_tools.as_deref(),
        )
    }

    pub fn compaction_enabled(&self) -> bool {
        self.compaction
            .as_ref()
            .and_then(|c| c.enabled)
            .unwrap_or(true)
    }

    pub fn compaction_reserve(&self, provider: &str, model: &str) -> u64 {
        let key = format!("{provider}/{model}");
        if let Some(settings) = &self.compaction {
            if let Some(over) = settings.model_overrides.get(&key)
                && let Some(v) = over.reserve_tokens
            {
                return v;
            }
            if let Some(v) = settings.reserve_tokens {
                return v;
            }
        }
        16_384
    }

    pub fn compaction_threshold_percent(&self, provider: &str, model: &str) -> Option<f64> {
        let key = format!("{provider}/{model}");
        if let Some(settings) = &self.compaction {
            if let Some(over) = settings.model_overrides.get(&key)
                && let Some(v) = over.threshold_percent
            {
                return Some(v);
            }
            if let Some(v) = settings.threshold_percent {
                return Some(v);
            }
        }
        Some(90.0)
    }

    pub fn compaction_keep_recent(&self, provider: &str, model: &str) -> u64 {
        let key = format!("{provider}/{model}");
        if let Some(settings) = &self.compaction {
            if let Some(over) = settings.model_overrides.get(&key)
                && let Some(v) = over.keep_recent_tokens
            {
                return v;
            }
            if let Some(v) = settings.keep_recent_tokens {
                return v;
            }
        }
        20_000
    }

    pub fn retry_enabled(&self) -> bool {
        self.retry.as_ref().and_then(|r| r.enabled).unwrap_or(true)
    }
    pub fn retry_max_retries(&self) -> u32 {
        self.retry.as_ref().and_then(|r| r.max_retries).unwrap_or(3)
    }
    pub fn retry_base_delay_ms(&self) -> u64 {
        self.retry
            .as_ref()
            .and_then(|r| r.base_delay_ms)
            .unwrap_or(2000)
    }
    pub fn retry_max_agent_delay_ms(&self) -> u64 {
        self.retry
            .as_ref()
            .and_then(|r| r.max_agent_delay_ms)
            .unwrap_or(60_000)
    }
    pub fn http_idle_timeout_ms(&self) -> Option<u64> {
        match &self.http_idle_timeout_ms {
            Some(Value::Number(n)) => n.as_u64(),
            Some(Value::String(s)) if s == "disabled" => None,
            _ => Some(300_000),
        }
    }
    pub fn provider_timeout_ms(&self) -> Option<u64> {
        if let Some(p) = self.retry.as_ref().and_then(|r| r.provider.as_ref())
            && let Some(t) = p.timeout_ms
        {
            return Some(t);
        }
        self.http_idle_timeout_ms()
    }
    pub fn thinking_budgets(&self) -> BTreeMap<String, u64> {
        let mut out = BTreeMap::new();
        out.insert("minimal".into(), 1024);
        out.insert("low".into(), 2048);
        out.insert("medium".into(), 8192);
        out.insert("high".into(), 16_384);
        for (k, v) in &self.thinking_budgets {
            out.insert(k.clone(), *v);
        }
        out
    }
    /// Optional explicit turn cap. `None` (default) lets conversations end naturally.
    pub fn max_turns(&self) -> Option<u32> {
        self.max_turns
    }

    /// Global steering queue delivery mode: `"one-at-a-time"` (default) or `"all"`.
    pub fn steering_mode(&self) -> &'static str {
        queue_mode_value(self.steering_mode.as_deref())
    }

    /// Global follow-up queue delivery mode: `"one-at-a-time"` (default) or `"all"`.
    pub fn follow_up_mode(&self) -> &'static str {
        queue_mode_value(self.follow_up_mode.as_deref())
    }
}

fn queue_mode_value(value: Option<&str>) -> &'static str {
    if value == Some("all") {
        "all"
    } else {
        "one-at-a-time"
    }
}

/// Apply Pi `defaultTools` semantics: plain names replace, `+name` adds, `-name` removes.
pub fn apply_default_tools(inherited: Vec<String>, entries: Option<&[String]>) -> Vec<String> {
    let Some(entries) = entries else {
        return inherited;
    };
    let has_plain = entries
        .iter()
        .any(|e| !e.starts_with('+') && !e.starts_with('-'));
    let mut list = if has_plain {
        entries
            .iter()
            .filter(|e| !e.starts_with('+') && !e.starts_with('-'))
            .cloned()
            .collect::<Vec<_>>()
    } else {
        inherited
    };
    for entry in entries {
        if let Some(name) = entry.strip_prefix('+') {
            if !list.iter().any(|n| n == name) {
                list.push(name.to_string());
            }
        } else if let Some(name) = entry.strip_prefix('-') {
            list.retain(|n| n != name);
        }
    }
    list
}

/// Expand glob-like tool patterns where `*` matches any chars.
pub fn tool_pattern_match(pattern: &str, name: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let src = format!(
        "^{}$",
        pattern
            .split('*')
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join(".*")
    );
    regex::Regex::new(&src)
        .map(|r| r.is_match(name))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_turns_is_unlimited_by_default() {
        let settings = Settings::default();
        assert_eq!(settings.max_turns(), None);
        let settings = Settings {
            max_turns: Some(5),
            ..Default::default()
        };
        assert_eq!(settings.max_turns(), Some(5));
    }

    #[test]
    fn default_agent_dir_uses_server_home_layout() {
        assert_eq!(
            default_agent_dir_for_home(Path::new("/home/xxx")),
            PathBuf::from("/home/xxx/.dipi")
        );
        let windows = default_agent_dir_for_home(Path::new(r"C:\Users\xxx"));
        assert!(windows.to_string_lossy().ends_with(".dipi"));
        assert!(windows.to_string_lossy().starts_with(r"C:\Users\xxx"));
    }

    #[test]
    fn tilde_expands_against_explicit_home() {
        let home = Path::new("/srv/server-home");
        assert_eq!(
            expand_tilde_with_home(Path::new("~"), home),
            PathBuf::from("/srv/server-home")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("~/.dipi/key.cred"), home),
            PathBuf::from("/srv/server-home/.dipi/key.cred")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("~\\dipi\\token"), home),
            PathBuf::from("/srv/server-home/dipi\\token")
        );
        assert_eq!(
            expand_tilde_with_home(Path::new("/abs/path"), home),
            PathBuf::from("/abs/path")
        );
    }

    #[test]
    fn queue_modes_default_and_load_from_global_settings() {
        let settings = Settings::default();
        assert_eq!(settings.steering_mode(), "one-at-a-time");
        assert_eq!(settings.follow_up_mode(), "one-at-a-time");

        let dir = tempfile::tempdir().unwrap();
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("settings.json"),
            r#"{"steeringMode":"all","followUpMode":"one-at-a-time"}"#,
        )
        .unwrap();
        let (settings, diagnostics) = load_settings(&agent_dir, dir.path(), false);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(settings.steering_mode(), "all");
        assert_eq!(settings.follow_up_mode(), "one-at-a-time");

        std::fs::write(
            agent_dir.join("settings.json"),
            r#"{"steeringMode":"bogus","followUpMode":"all"}"#,
        )
        .unwrap();
        let (settings, diagnostics) = load_settings(&agent_dir, dir.path(), false);
        assert_eq!(settings.steering_mode(), "one-at-a-time");
        assert_eq!(settings.follow_up_mode(), "all");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.contains("steeringMode") && d.contains("bogus")),
            "{diagnostics:?}"
        );
    }
}
