use crate::store::SessionManager;
use dipi_ai::types::{AgentMessage, ContentBlock};
use std::path::{Path, PathBuf};

/// Export a session to HTML (basic compatible viewer).
pub fn export_session_html(
    session: &SessionManager,
    output_path: Option<&Path>,
) -> Result<PathBuf, String> {
    let path = match output_path {
        Some(path) => path.to_path_buf(),
        None => {
            crate::paths::assert_valid_session_id(&session.session_id).map_err(|e| {
                format!(
                    "Cannot export session with invalid id {:?}: {e}",
                    session.session_id
                )
            })?;
            let dir = session
                .session_file
                .as_ref()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| session.cwd.clone());
            dir.join(format!("{}.html", session.session_id))
        }
    };
    if let Some(current) = &session.session_file {
        let absolute = |p: &Path| {
            if p.is_absolute() {
                crate::paths::normalize_path(p, Path::new("."))
            } else {
                let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                crate::paths::normalize_path(p, &base)
            }
        };
        let same_path = absolute(&path) == absolute(current)
            || match (std::fs::canonicalize(&path), std::fs::canonicalize(current)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
        if same_path {
            return Err(format!(
                "Refusing to overwrite session file with HTML export: {}",
                path.display()
            ));
        }
    }
    let mut body = String::new();
    let entries = session
        .get_leaf_id()
        .map(|leaf| session.get_branch(leaf))
        .unwrap_or_default();
    let messages: Vec<AgentMessage> = if entries.is_empty() {
        session.build_session_context(None).messages
    } else {
        entries
            .iter()
            .flat_map(SessionManager::entry_to_context_messages)
            .collect()
    };
    for msg in &messages {
        match msg {
            AgentMessage::User(u) => body.push_str(&format!(
                "<div class=\"user\"><pre>{}</pre></div>\n",
                html_escape(&u.content.text())
            )),
            AgentMessage::Assistant(a) => {
                for block in &a.content {
                    match block {
                        ContentBlock::Text { text, .. } => body.push_str(&format!(
                            "<div class=\"assistant\"><pre>{}</pre></div>\n",
                            html_escape(text)
                        )),
                        ContentBlock::ToolCall {
                            name, arguments, ..
                        } => body.push_str(&format!(
                            "<div class=\"tool-call\"><pre>{} {}</pre></div>\n",
                            html_escape(name),
                            html_escape(&arguments.to_string())
                        )),
                        ContentBlock::Thinking { thinking, .. } => body.push_str(&format!(
                            "<details><summary>Thinking</summary><pre>{}</pre></details>\n",
                            html_escape(thinking)
                        )),
                        ContentBlock::Image { .. } => {
                            body.push_str("<div class=\"image\">[image]</div>\n")
                        }
                    }
                }
            }
            AgentMessage::ToolResult(r) => body.push_str(&format!(
                "<div class=\"tool-result\"><pre>{}</pre></div>\n",
                html_escape(&r.content_text())
            )),
            AgentMessage::CompactionSummary(c) => body.push_str(&format!(
                "<div class=\"compaction\"><pre>{}</pre></div>\n",
                html_escape(&c.summary)
            )),
            _ => {}
        }
    }
    let html = format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>dipi Session {}</title><style>body{{font-family:sans-serif;max-width:960px;margin:2rem auto;padding:0 1rem}}pre{{white-space:pre-wrap;word-wrap:break-word}}.user{{background:#eef}}.assistant{{background:#f8f8f8}}.tool-call,.tool-result{{background:#fafafa;border-left:3px solid #ccc;padding-left:8px}}</style></head><body><h1>Session {}</h1>{}</body></html>",
        html_escape(&session.session_id),
        html_escape(&session.session_id),
        body
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, html).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod eleventh_export_tests {
    use super::*;
    use crate::store::SessionManager;
    use crate::types::SessionEntry;
    use dipi_ai::types::AgentMessage;
    use serde_json::json;

    #[test]
    fn export_refuses_to_overwrite_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        let cwd = dir.path().join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let mut manager = SessionManager::create(&cwd, &agent, None, true, None, None).unwrap();
        manager
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text("hi")))
            .unwrap();
        let session_file = manager.session_file.clone().unwrap();
        let before = std::fs::read_to_string(&session_file).unwrap();
        let err = export_session_html(&manager, Some(&session_file)).unwrap_err();
        assert!(err.contains("Refusing to overwrite"), "{err}");
        assert_eq!(std::fs::read_to_string(&session_file).unwrap(), before);
    }

    #[test]
    fn export_includes_pre_compaction_history() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        let cwd = dir.path().join("cwd");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let mut manager = SessionManager::create(&cwd, &agent, None, true, None, None).unwrap();
        manager
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "old question",
            )))
            .unwrap();
        manager
            .append_compaction_retain_none("checkpoint summary", 100, None, None, None)
            .unwrap();
        manager
            .append_message(&AgentMessage::User(dipi_ai::types::UserMessage::text(
                "new question",
            )))
            .unwrap();
        let out = dir.path().join("export.html");
        export_session_html(&manager, Some(&out)).unwrap();
        let html = std::fs::read_to_string(out).unwrap();
        assert!(html.contains("old question"), "{html}");
        assert!(html.contains("checkpoint summary"), "{html}");
        assert!(html.contains("new question"), "{html}");
        let _ = SessionEntry::from_value(&json!({"type":"session"}));
    }
}
