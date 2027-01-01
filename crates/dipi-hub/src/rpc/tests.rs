use super::params::*;
use super::*;

use dipi_client::cli::CliArgs;
use dipi_session::SessionManager;

#[tokio::test]
async fn session_delete_rejects_arbitrary_files_and_deletes_saved_sessions() {
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-delete-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let agent_dir = root.join("agent");
    let cwd = root.join("cwd");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(agent_dir.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext {
        options: Some(CliArgs {
            agent_dir: Some(agent_dir.clone()),
            ..Default::default()
        }),
        cwd: Some(cwd.clone()),
    };
    let victim = root.join("victim.txt");
    std::fs::write(&victim, "keep me").unwrap();
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionPath": victim.to_string_lossy(), "id": 1}),
    )
    .await;
    assert_eq!(response["success"], false, "{response}");
    assert!(victim.exists(), "arbitrary file must not be deleted");
    let session = SessionManager::create(&cwd, &agent_dir, None, true, None, None).unwrap();
    let path = session.session_file.clone().unwrap();
    drop(session);
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({"type": "session_delete", "sessionPath": path.to_string_lossy(), "id": 2}),
    )
    .await;
    assert_eq!(response["success"], true, "{response}");
    assert!(!path.exists(), "saved session file should be deleted");
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
#[tokio::test]
async fn session_ask_rejects_oversized_images_like_session_send() {
    let max_b64 = dipi_client::presentation::attachments::max_image_base64_len();
    let root = std::env::temp_dir().join(format!(
        "dipi-hub-rpc-ask-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let hub = Hub::new(crate::HubConfig {
        default_agent_dir: Some(root.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let launch = RpcLaunchContext::default();
    let response = dispatch_rpc(
        &hub,
        &Requester::User,
        &launch,
        json!({
            "type": "session_ask",
            "id": 3,
            "sessionId": "missing-session",
            "message": "question",
            "images": [{"data": "A".repeat(max_b64 + 1), "mimeType": "image/png"}]
        }),
    )
    .await;
    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["errorCode"], "payload_too_large", "{response}");
    hub.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
