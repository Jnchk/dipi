use super::*;

pub(crate) async fn handle(
    session: &Arc<AgentSession>,
    id: Option<Value>,
    command: String,
    value: Value,
) -> Result<Value, Value> {
    let err = |msg: String| response_error(id.clone(), &command, msg);
    let _ = (&session, &id, &command, &value, &err);
    match command.as_str() {
        "list_files" => {
            let cwd = session.cwd().await;
            let requested = as_string(&value, "path").unwrap_or_default();
            match list_workspace_dir(&cwd, &requested) {
                Ok(data) => Ok(response_success(id, "list_files", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "search_files" => {
            let cwd = session.cwd().await;
            Ok(response_success(
                id,
                "search_files",
                Some(search_workspace_files(&cwd)),
            ))
        }
        "read_file" => {
            let Some(path) = as_string(&value, "path") else {
                return Err(err("read_file requires path".into()));
            };
            let cwd = session.cwd().await;
            match read_workspace_file(&cwd, &path) {
                Ok(data) => Ok(response_success(id, "read_file", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "read_attachment" => {
            let Some(path) = as_string(&value, "path") else {
                return Err(err("read_attachment requires path".into()));
            };
            let cwd = session.cwd().await;
            match read_attachment_payload(&cwd, &path) {
                Ok(data) => Ok(response_success(id, "read_attachment", Some(data))),
                Err(e) => Err(err(e)),
            }
        }
        "delete_session" => {
            let Some(path) = as_string(&value, "sessionPath").or_else(|| as_string(&value, "path"))
            else {
                return Err(err("delete_session requires sessionPath".into()));
            };
            match delete_session_file(session, &path).await {
                Ok(removed) => Ok(response_success(
                    id,
                    "delete_session",
                    Some(json!({"path": removed})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        "rename_session" => {
            let Some(path) = as_string(&value, "sessionPath") else {
                return Err(err("rename_session requires sessionPath".into()));
            };
            let Some(name) = as_string(&value, "name") else {
                return Err(err("rename_session requires name".into()));
            };
            match rename_session_file(session, &path, &name).await {
                Ok(path) => Ok(response_success(
                    id,
                    "rename_session",
                    Some(json!({"path": path, "name": name.trim()})),
                )),
                Err(e) => Err(err(e)),
            }
        }
        other => Err(err(format!("Unknown command: {other}"))),
    }
}
