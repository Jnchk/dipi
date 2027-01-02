use crate::state::{TuiSessionState, TuiState};
use crate::theme::{BOLD, CYAN, DIM, SIDEBAR_SESSION_ITEM_HEIGHT};
use dipi_client::presentation::session_text::display_cwd;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct SessionChoice {
    pub(crate) path: std::path::PathBuf,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) cwd: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default, alias = "workspaceName")]
    pub(crate) workspace_name: Option<String>,
    #[serde(default, alias = "messageCount")]
    pub(crate) message_count: usize,
    #[serde(default, alias = "firstMessage")]
    pub(crate) first_message: String,
    #[serde(default, alias = "createdAt")]
    pub(crate) created: String,
    #[serde(default, alias = "isStreaming")]
    pub(crate) streaming: bool,
}

pub(crate) fn session_display_title(session: &SessionChoice) -> String {
    dipi_client::presentation::session_text::session_display_title(
        session.name.as_deref(),
        &session.first_message,
        &session.created,
    )
}

pub(crate) fn sidebar_session_hit_rows(title_line_idx: usize, body_h: usize) -> Vec<usize> {
    (0..SIDEBAR_SESSION_ITEM_HEIGHT)
        .map(|offset| title_line_idx + offset)
        .filter(|line_idx| *line_idx < body_h)
        .map(|line_idx| line_idx + 2)
        .collect()
}

pub(crate) fn unattached_center_lines(workspace_cwd: &str) -> Vec<(String, &'static str)> {
    let cwd = if workspace_cwd.is_empty() {
        String::new()
    } else {
        format!("cwd {}", display_cwd(workspace_cwd))
    };
    let new_line = if cwd.is_empty() {
        "Ctrl+N  New session".to_string()
    } else {
        format!("Ctrl+N  New session ({cwd})")
    };
    vec![
        (format!("dipi {}", env!("CARGO_PKG_VERSION")), CYAN),
        ("No session selected".to_string(), BOLD),
        (String::new(), ""),
        (new_line, CYAN),
        ("Ctrl+R  Resume latest session".to_string(), CYAN),
        ("Click a session in the sidebar to open it".to_string(), DIM),
    ]
}

pub(crate) fn session_choice_key(session: &SessionChoice) -> String {
    dipi_client::presentation::session_text::session_choice_key(&session.id, &session.path)
}

pub(crate) fn session_matches_filter(session: &SessionChoice, query: &str) -> bool {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();
    if terms.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {} {} {} {}",
        session_display_title(session),
        session.name.as_deref().unwrap_or(""),
        session.workspace_name.as_deref().unwrap_or(""),
        session.cwd,
        session.path.display(),
        session.id,
    )
    .to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

pub(crate) fn observe_session_unread(
    sessions: &[SessionChoice],
    current_id: &str,
    current_file: &str,
    unread: &mut HashSet<String>,
    seen_counts: &mut HashMap<String, usize>,
    seen_streaming: &mut HashMap<String, bool>,
) -> bool {
    let mut changed = false;
    let mut present = HashSet::new();
    for session in sessions {
        let key = session_choice_key(session);
        present.insert(key.clone());
        let is_current = (!current_id.is_empty() && session.id == current_id)
            || (!current_file.is_empty() && session.path.to_string_lossy() == current_file);
        let previous = seen_counts.get(&key).copied();
        let was_streaming = seen_streaming.get(&key).copied().unwrap_or(false);
        // Only mark unread when the non-current session is no longer streaming
        // and either just finished a streaming turn or gained messages while idle.
        // Message-count growth during streaming is internal turn progress and
        // must not show the unread dot prematurely.
        if let Some(previous) = previous
            && !is_current
            && !session.streaming
            && (was_streaming || session.message_count > previous)
            && unread.insert(key.clone())
        {
            changed = true;
        }
        // Rebaseline downward when a session is compacted/rewritten so the
        // in-memory cursor matches the persisted seenMessages rebaseline in
        // `sync_tui_state_with_sessions`.
        seen_counts.insert(key.clone(), session.message_count);
        seen_streaming.insert(key.clone(), session.streaming);
        if is_current && unread.remove(&key) {
            changed = true;
        }
    }
    let before_unread = unread.len();
    unread.retain(|key| present.contains(key));
    if unread.len() != before_unread {
        changed = true;
    }
    seen_counts.retain(|key, _| present.contains(key));
    seen_streaming.retain(|key, _| present.contains(key));
    changed
}

/// Pick the most recently active other session to activate after deleting the
/// current one. `list_sessions` returns sessions newest-first by activity.
pub(crate) fn next_active_session_after_delete(
    sessions: &[SessionChoice],
    current_id: &str,
    current_file: &str,
) -> Option<SessionChoice> {
    sessions
        .iter()
        .find(|session| {
            let is_current = (!current_id.is_empty() && session.id == current_id)
                || (!current_file.is_empty() && session.path.to_string_lossy() == current_file);
            !is_current
        })
        .cloned()
}

pub(crate) fn sidebar_maps_from_state(
    state: &TuiState,
) -> (HashSet<String>, HashMap<String, usize>) {
    let unread = state
        .sessions
        .iter()
        .filter(|(_, state)| state.unread)
        .map(|(key, _)| key.clone())
        .collect();
    let seen_counts = state
        .sessions
        .iter()
        .map(|(key, state)| (key.clone(), state.seen_messages))
        .collect();
    (unread, seen_counts)
}

/// Mirror sidebar sessions into the client-local persisted read state.
/// Current sessions advance their seen cursor; non-current sessions keep their
/// last seen cursor and mirror the in-memory unread flag. Missing entries are
/// baselined as read (matching the first-open behavior).
pub(crate) fn sync_tui_state_with_sessions(
    state: &mut TuiState,
    sessions: &[SessionChoice],
    current_id: &str,
    current_file: &str,
    unread: &HashSet<String>,
) -> bool {
    let mut changed = false;
    let mut present = BTreeSet::new();
    for session in sessions {
        let key = session_choice_key(session);
        present.insert(key.clone());
        let is_current = (!current_id.is_empty() && session.id == current_id)
            || (!current_file.is_empty() && session.path.to_string_lossy() == current_file);
        let key_unread = unread.contains(&key);
        if is_current {
            let entry = state.sessions.entry(key).or_default();
            if entry.seen_messages != session.message_count || entry.unread {
                entry.seen_messages = session.message_count;
                entry.unread = false;
                changed = true;
            }
        } else if let Some(entry) = state.sessions.get_mut(&key) {
            // Rebaseline if a session was compacted/rewritten downward.
            if session.message_count < entry.seen_messages {
                entry.seen_messages = session.message_count;
                changed = true;
            }
            if entry.unread != key_unread {
                entry.unread = key_unread;
                changed = true;
            }
        } else {
            state.sessions.insert(
                key,
                TuiSessionState {
                    seen_messages: session.message_count,
                    unread: key_unread,
                },
            );
            changed = true;
        }
    }
    let before = state.sessions.len();
    state.sessions.retain(|key, _| present.contains(key));
    if state.sessions.len() != before {
        changed = true;
    }
    changed
}

pub(crate) fn toggle_visible_fold_overrides(
    visible_blocks: &HashSet<usize>,
    visible_tools: &HashSet<usize>,
    visible_thinking: &HashSet<usize>,
    default_expanded: bool,
    fold_overrides: &mut HashMap<usize, bool>,
    tool_overrides: &mut HashMap<usize, bool>,
    thinking_overrides: &mut HashMap<usize, bool>,
) -> Option<bool> {
    let mut states = Vec::new();
    for block_id in visible_blocks {
        states.push(
            fold_overrides
                .get(block_id)
                .copied()
                .unwrap_or(default_expanded),
        );
    }
    for key in visible_tools {
        states.push(tool_overrides.get(key).copied().unwrap_or(false));
    }
    for key in visible_thinking {
        states.push(thinking_overrides.get(key).copied().unwrap_or(false));
    }
    if states.is_empty() {
        return None;
    }
    let target = !states.iter().all(|expanded| *expanded);
    for block_id in visible_blocks {
        fold_overrides.insert(*block_id, target);
    }
    for key in visible_tools {
        tool_overrides.insert(*key, target);
    }
    for key in visible_thinking {
        thinking_overrides.insert(*key, target);
    }
    Some(target)
}
