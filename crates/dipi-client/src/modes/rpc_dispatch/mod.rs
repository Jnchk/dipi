use super::response::*;
use super::workspace::*;
use super::*;

mod messages;
mod prompt;
mod session;
mod state;
mod tools;
mod workspace;

pub async fn dispatch_command(session: &Arc<AgentSession>, value: Value) -> Result<Value, Value> {
    let id = value.get("id").cloned();
    let command = match value.get("type").and_then(|v| v.as_str()) {
        Some(c) => c.to_string(),
        None => return Err(response_error(id, "parse", "Missing command type")),
    };
    match command.as_str() {
        "prompt" | "steer" | "follow_up" | "abort" | "clear_queue" | "cancel_queue_item"
        | "compact" | "answer_question" => prompt::handle(session, id, command, value).await,
        "get_state"
        | "set_model"
        | "cycle_model"
        | "get_available_models"
        | "cycle_thinking_level"
        | "get_available_thinking_levels"
        | "set_steering_mode"
        | "set_follow_up_mode"
        | "set_auto_compaction"
        | "set_auto_retry"
        | "abort_retry"
        | "set_thinking_level"
        | "list_live_sessions" => state::handle(session, id, command, value).await,
        "new_session" | "export_html" | "switch_session" | "fork" | "clone"
        | "get_fork_messages" | "set_workspace_name" | "set_session_name" | "get_skills"
        | "get_mcp" | "reload_resources" | "list_sessions" | "resolve_session" | "set_cwd"
        | "get_commands" => session::handle(session, id, command, value).await,
        "bash" | "abort_bash" | "get_mcp_prompt" => {
            tools::handle(session, id, command, value).await
        }
        "get_messages"
        | "get_session_stats"
        | "get_entries"
        | "get_tree"
        | "get_last_assistant_text" => messages::handle(session, id, command, value).await,
        "list_files" | "search_files" | "read_file" | "read_attachment" | "delete_session"
        | "rename_session" => workspace::handle(session, id, command, value).await,
        other => Err(response_error(
            id,
            &command,
            format!("Unknown command: {other}"),
        )),
    }
}
