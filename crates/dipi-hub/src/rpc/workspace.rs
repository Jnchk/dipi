use super::params::*;
use super::*;

pub(crate) async fn handle(
    hub: &Arc<Hub>,
    requester: &Requester,
    launch: &RpcLaunchContext,
    id: Option<Value>,
    command: String,
    value: Value,
) -> Value {
    let err = |code: &str, message: String| -> Value {
        response_error(id.clone(), &command, Some(code), message)
    };
    let err_control = |e: ControlError| -> Value {
        response_error(id.clone(), &command, Some(&e.code), e.message)
    };
    let _ = (
        hub,
        requester,
        launch,
        &id,
        &command,
        &value,
        &err,
        &err_control,
    );
    match command.as_str() {
        "session_list_files" => {
            per_session_local(hub, launch, &value, "list_files", &command, id).await
        }
        "session_search_files" => {
            per_session_local(hub, launch, &value, "search_files", &command, id).await
        }
        "session_read_file" => {
            per_session_local(hub, launch, &value, "read_file", &command, id).await
        }
        "session_read_attachment" => {
            per_session_local(hub, launch, &value, "read_attachment", &command, id).await
        }
        other => err("invalid_argument", format!("Unknown command: {other}")),
    }
}
