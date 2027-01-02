//! Opt-in structured debug logging (JSONL, redacted by default).
//!
//! Disabled unless `DIPI_DEBUG_LOG` is set (or CLI `--verbose` enables the
//! default file under `<agent_dir>/logs/debug.jsonl`). `DIPI_DEBUG_LOG` accepts
//! `1`/`true`/`on` (default file), `stderr`, `0`/`false`/`off` (disabled), or an
//! explicit file path. Every serialized event passes through
//! `dipi_ai::redact::redact_sensitive` before writing.

use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
enum DebugLogTarget {
    Stderr,
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugLogSink {
    target: Option<DebugLogTarget>,
}

impl DebugLogSink {
    pub fn disabled() -> Self {
        Self { target: None }
    }

    pub fn from_env(agent_dir: Option<&Path>, verbose: bool) -> Self {
        Self::from_lookup(|name| std::env::var(name).ok(), agent_dir, verbose)
    }

    pub fn from_lookup<F>(get: F, agent_dir: Option<&Path>, verbose: bool) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let default_target = || match agent_dir {
            Some(dir) => DebugLogTarget::File(dir.join("logs").join("debug.jsonl")),
            None => DebugLogTarget::Stderr,
        };
        let raw = get("DIPI_DEBUG_LOG");
        let target = match raw.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => {
                if verbose {
                    Some(default_target())
                } else {
                    None
                }
            }
            Some(value) => match value.to_ascii_lowercase().as_str() {
                "0" | "false" | "off" | "no" => None,
                "1" | "true" | "on" | "yes" => Some(default_target()),
                "stderr" => Some(DebugLogTarget::Stderr),
                _ => {
                    let expanded = expand_tilde(value, get("HOME").as_deref());
                    Some(DebugLogTarget::File(expanded))
                }
            },
        };
        Self { target }
    }

    pub fn is_enabled(&self) -> bool {
        self.target.is_some()
    }

    pub fn target_description(&self) -> Option<String> {
        match &self.target {
            None => None,
            Some(DebugLogTarget::Stderr) => Some("stderr".into()),
            Some(DebugLogTarget::File(path)) => Some(path.display().to_string()),
        }
    }

    pub fn write_event(&self, component: &str, event: &str, fields: Value) {
        let Some(target) = &self.target else {
            return;
        };
        let mut object = Map::new();
        object.insert(
            "ts".into(),
            json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
        object.insert("level".into(), json!("debug"));
        object.insert("component".into(), json!(component));
        object.insert("event".into(), json!(event));
        if let Value::Object(extra) = fields {
            for (key, value) in extra {
                object.entry(key).or_insert(value);
            }
        }
        let raw = serde_json::to_string(&Value::Object(object)).unwrap_or_else(|_| "{}".into());
        let line = dipi_ai::redact::redact_sensitive(&raw);
        match target {
            DebugLogTarget::Stderr => {
                eprintln!("{line}");
            }
            DebugLogTarget::File(path) => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(file, "{line}");
                }
            }
        }
    }
}

fn expand_tilde(raw: &str, home: Option<&str>) -> PathBuf {
    if raw == "~"
        && let Some(home) = home
    {
        return PathBuf::from(home);
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = home
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

static GLOBAL_SINK: OnceLock<DebugLogSink> = OnceLock::new();

/// Initialize the process-wide debug sink. Subsequent calls are ignored.
pub fn init_global(agent_dir: Option<&Path>, verbose: bool) {
    let _ = GLOBAL_SINK.set(DebugLogSink::from_env(agent_dir, verbose));
}

pub fn log_event(component: &str, event: &str, fields: Value) {
    if let Some(sink) = GLOBAL_SINK.get() {
        sink.write_event(component, event, fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default_and_enabled_via_env_or_verbose() {
        let dir = tempfile::tempdir().unwrap();
        let sink = DebugLogSink::from_lookup(|_| None, Some(dir.path()), false);
        assert!(!sink.is_enabled());
        assert!(sink.target_description().is_none());

        let sink = DebugLogSink::from_lookup(|_| None, Some(dir.path()), true);
        assert!(sink.is_enabled());
        let expected = dir.path().join("logs").join("debug.jsonl");
        assert_eq!(
            sink.target_description().as_deref(),
            Some(expected.to_string_lossy().as_ref())
        );

        let sink = DebugLogSink::from_lookup(
            |key| (key == "DIPI_DEBUG_LOG").then(|| "stderr".to_string()),
            Some(dir.path()),
            false,
        );
        assert_eq!(sink.target_description().as_deref(), Some("stderr"));
        let sink = DebugLogSink::from_lookup(
            |key| (key == "DIPI_DEBUG_LOG").then(|| "0".to_string()),
            Some(dir.path()),
            false,
        );
        assert!(!sink.is_enabled());
    }

    #[test]
    fn file_sink_writes_redacted_jsonl_and_expands_tilde() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let sink = DebugLogSink::from_lookup(
            |key| match key {
                "DIPI_DEBUG_LOG" => Some("~/logs/debug.jsonl".into()),
                "HOME" => Some(home.to_string_lossy().into_owned()),
                _ => None,
            },
            None,
            false,
        );
        assert!(sink.is_enabled());
        let expected_path = home.join("logs").join("debug.jsonl");
        assert_eq!(
            sink.target_description().as_deref(),
            Some(expected_path.to_string_lossy().as_ref())
        );
        sink.write_event(
            "serve",
            "started",
            json!({
                "socket": "/tmp/serve.sock",
                "authorization": "Bearer secret-token-123",
                "apiKey": "sk-1234567890abcdef",
                "note": "plain message",
                "escaped": "line1\n\"quoted\" \\ path"
            }),
        );
        let raw = std::fs::read_to_string(&expected_path).unwrap();
        let line = raw.lines().last().unwrap();
        let parsed: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid json: {e}: {line}"));
        assert_eq!(parsed["component"], "serve");
        assert_eq!(parsed["event"], "started");
        assert_eq!(parsed["level"], "debug");
        assert_eq!(parsed["note"], "plain message");
        assert_eq!(parsed["escaped"], "line1\n\"quoted\" \\ path");
        assert!(parsed["ts"].as_str().unwrap().contains('T'));
        assert!(!raw.contains("secret-token-123"), "{raw}");
        assert!(!raw.contains("sk-1234567890abcdef"), "{raw}");
        assert!(raw.contains("<redacted>"), "{raw}");
    }
}
