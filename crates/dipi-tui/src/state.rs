use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TuiLayoutPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sidebar_width: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) right_width: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) input_rows: Option<usize>,
}

pub(crate) fn tui_state_version() -> u32 {
    1
}

/// Client-local TUI state persisted by the TUI (never by the serve daemon or
/// session JSONL). Currently holds per-session seen message counts and unread
/// flags; future client-local state can be added to this top-level object.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TuiSessionState {
    #[serde(default)]
    pub(crate) seen_messages: usize,
    #[serde(default)]
    pub(crate) unread: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TuiState {
    #[serde(default = "tui_state_version")]
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) sessions: BTreeMap<String, TuiSessionState>,
    #[serde(default)]
    pub(crate) layout: TuiLayoutPrefs,
}

impl Default for TuiState {
    fn default() -> Self {
        Self {
            version: tui_state_version(),
            sessions: BTreeMap::new(),
            layout: TuiLayoutPrefs::default(),
        }
    }
}

pub(crate) fn tui_state_path_in(agent_dir: &Path) -> PathBuf {
    agent_dir.join("tui-state.json")
}

pub(crate) fn load_tui_state_from(path: &Path) -> TuiState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub(crate) fn save_tui_state_to(path: &Path, state: &TuiState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let raw = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, raw).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Windows may refuse rename-over-existing in some filesystems;
            // fall back to replacing the file non-atomically.
            if path.exists() {
                let _ = std::fs::remove_file(path);
                if std::fs::rename(&tmp, path).is_ok() {
                    return Ok(());
                }
            }
            Err(format!("rename {}: {e}", path.display()))
        }
    }
}

pub(crate) fn load_tui_state_in(agent_dir: &Path) -> TuiState {
    load_tui_state_from(&tui_state_path_in(agent_dir))
}

pub(crate) fn save_tui_state_in(agent_dir: &Path, state: &TuiState) -> Result<(), String> {
    save_tui_state_to(&tui_state_path_in(agent_dir), state)
}
