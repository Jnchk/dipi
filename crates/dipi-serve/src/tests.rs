use super::*;
use crate::lifecycle::*;

#[test]
fn outbound_queue_enforces_byte_budgets_and_notifies_drain() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let cancel = CancelToken::new();
        let (out, _high_rx, mut bulk_rx) = OutQueue::with_budgets(cancel.clone(), 4096, 300);
        let small = json!({"type": "response", "success": true, "data": "x"});
        assert!(out.try_send_bulk(small.clone()));
        assert_eq!(out.pending.load(Ordering::SeqCst), 1);
        let too_big = json!({"type": "response", "success": true, "data": "x".repeat(1000)});
        assert!(!out.try_send_bulk(too_big));
        let frame = bulk_rx.recv().await.expect("queued bulk frame");
        out.frame_done();
        assert_eq!(out.pending.load(Ordering::SeqCst), 0);
        out.wait_drained(Duration::from_millis(50)).await;
        drop(frame);
        assert!(out.send_high(small).await);
        out.close();
        assert!(cancel.is_cancelled());
        assert!(out.is_closed());
    });
}

async fn spawn_test_http(token: &str) -> (std::net::SocketAddr, Arc<AuthState>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dir = std::env::temp_dir().join(format!(
        "dipi-server-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let hub = HubBuilder::new()
        .agent_dir(Some(dir))
        .build()
        .await
        .unwrap();
    let auth = Arc::new(AuthState::new());
    let token = token.to_string();
    let auth_loop = auth.clone();
    let limiter = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let Ok(permit) = limiter.clone().try_acquire_owned() else {
                drop(stream);
                continue;
            };
            let hub = hub.clone();
            let token = token.clone();
            let auth = auth_loop.clone();
            tokio::spawn(async move {
                let _permit = permit;
                handle_http_connection(stream, hub, token, auth).await;
            });
        }
    });
    (addr, auth)
}

async fn send_raw(addr: std::net::SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

async fn read_head(addr: std::net::SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn cookie_from(response: &str) -> String {
    response
        .lines()
        .find_map(|line| {
            line.strip_prefix("Set-Cookie: ")
                .and_then(|v| v.split(';').next())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

#[test]
fn http_auth_login_session_logout_and_cookie_hooks() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (addr, auth) = spawn_test_http("s3cret").await;

        let health = send_raw(
            addr,
            "GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(health.starts_with("HTTP/1.1 200 OK"), "{health}");
        assert!(health.contains(r#"{"ok":true,"service":"dipi-serve"}"#));

        let wrong = send_raw(
            addr,
            "POST /auth/login HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"token\":\"nope\"}",
        )
        .await;
        assert!(wrong.starts_with("HTTP/1.1 401 Unauthorized"), "{wrong}");
        assert!(!wrong.contains("Set-Cookie"));
        assert!(auth.is_empty());

        let body = r#"{"token":"s3cret"}"#;
        let login_req = format!(
            "POST /auth/login HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let login = send_raw(addr, &login_req).await;
        assert!(login.starts_with("HTTP/1.1 200 OK"), "{login}");
        assert!(login.contains("HttpOnly"), "{login}");
        assert!(login.contains("Secure"), "{login}");
        assert!(login.contains("SameSite=Strict"), "{login}");
        assert!(login.contains("Path=/"), "{login}");
        assert!(login.contains("Max-Age=43200"), "{login}");
        let cookie = cookie_from(&login);
        assert!(cookie.starts_with("dipi_session="), "{login}");
        assert_eq!(auth.len(), 1);

        let session_req = format!(
            "GET /auth/session HTTP/1.1\r\nHost: x\r\nCookie: theme=dark; {cookie}\r\nConnection: close\r\n\r\n"
        );
        let session = send_raw(addr, &session_req).await;
        assert!(session.starts_with("HTTP/1.1 200 OK"), "{session}");
        assert!(session.contains("Max-Age=43200"), "{session}");
        assert!(
            session.contains(&format!("dipi_session={}", cookie.split('=').nth(1).unwrap())),
            "{session}"
        );

        let no_cookie = send_raw(
            addr,
            "GET /auth/session HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(no_cookie.starts_with("HTTP/1.1 401 Unauthorized"), "{no_cookie}");

        let bad_cookie = send_raw(
            addr,
            "GET /auth/session HTTP/1.1\r\nHost: x\r\nCookie: dipi_session=bogus\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(bad_cookie.starts_with("HTTP/1.1 401 Unauthorized"), "{bad_cookie}");

        let logout_req = format!(
            "POST /auth/logout HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let logout = send_raw(addr, &logout_req).await;
        assert!(logout.starts_with("HTTP/1.1 200 OK"), "{logout}");
        assert!(logout.contains("Max-Age=0"), "{logout}");
        assert!(auth.is_empty());

        let after_logout = send_raw(addr, &session_req).await;
        assert!(
            after_logout.starts_with("HTTP/1.1 401 Unauthorized"),
            "{after_logout}"
        );

        let unknown = send_raw(
            addr,
            "GET /nope HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(unknown.starts_with("HTTP/1.1 404 Not Found"), "{unknown}");
        let wrong_method = send_raw(
            addr,
            "GET /auth/login HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(
            wrong_method.starts_with("HTTP/1.1 405 Method Not Allowed"),
            "{wrong_method}"
        );
    });
}

#[test]
fn ws_accepts_cookie_bearer_and_query_token() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (addr, _auth) = spawn_test_http("s3cret").await;
        let login = send_raw(
            addr,
            "POST /auth/login HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"token\":\"s3cret\"}",
        )
        .await;
        let cookie = cookie_from(&login);
        assert!(cookie.starts_with("dipi_session="), "{login}");

        let handshake = |extra: &str| {
            format!(
                "GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
            )
        };

        let none = send_raw(addr, &handshake("")).await;
        assert!(none.starts_with("HTTP/1.1 401 Unauthorized"), "{none}");

        let forged = send_raw(addr, &handshake("Cookie: dipi_session=forged\r\n")).await;
        assert!(forged.starts_with("HTTP/1.1 401 Unauthorized"), "{forged}");

        let with_cookie = read_head(
            addr,
            &handshake(&format!("Cookie: theme=dark; {cookie}\r\n")),
        )
        .await;
        assert!(
            with_cookie.starts_with("HTTP/1.1 101 Switching Protocols"),
            "{with_cookie}"
        );
        assert!(with_cookie.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));

        for header in [
            "Authorization: Bearer s3cret\r\n",
            "Authorization: bearer s3cret\r\n",
            "Authorization: BEARER   s3cret\r\n",
        ] {
            let with_bearer = read_head(addr, &handshake(header)).await;
            assert!(
                with_bearer.starts_with("HTTP/1.1 101 Switching Protocols"),
                "{header}: {with_bearer}"
            );
        }

        let with_query = read_head(addr, &handshake("")).await;
        assert!(with_query.starts_with("HTTP/1.1 401 Unauthorized"));
        let mut query_handshake = "GET /ws?token=s3cret HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n".to_string();
        let with_query = read_head(addr, &query_handshake).await;
        assert!(
            with_query.starts_with("HTTP/1.1 101 Switching Protocols"),
            "{with_query}"
        );
        query_handshake.clear();

        // A revoked ticket no longer authorizes /ws.
        let logout = send_raw(
            addr,
            &format!(
                "POST /auth/logout HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(logout.starts_with("HTTP/1.1 200 OK"), "{logout}");
        let after = send_raw(addr, &handshake(&format!("Cookie: {cookie}\r\n"))).await;
        assert!(after.starts_with("HTTP/1.1 401 Unauthorized"), "{after}");
    });
}

#[test]
fn sha1_and_websocket_accept_match_rfc_examples() {
    let digest = dipi_client::ws::sha1(b"abc");
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(
        dipi_client::ws::ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}
#[test]
fn stalled_http_request_is_closed_by_timeout() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (addr, _auth) = spawn_test_http("s3cret").await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: x\r\n")
            .await
            .unwrap();
        let mut buf = vec![0u8; 64];
        let n = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut buf))
            .await
            .expect("server should close stalled request")
            .unwrap();
        assert_eq!(n, 0, "stalled request must be closed, not answered");
    });
}
#[cfg(unix)]
#[test]
fn generated_http_token_file_and_parent_are_owner_private() {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("DIPI_SERVE_TOKEN").is_some() {
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "dipi-token-perm-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dir = root.join("run");
    let socket = dir.join("serve.sock");
    let token_path = local_ipc::token_path_for_socket(&socket);
    let token = resolve_http_token(None, &socket).unwrap();
    assert!(!token.is_empty());
    assert_eq!(
        std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn local_connection_slots_are_bounded() {
    let limiter = Arc::new(Semaphore::new(2));
    let first = try_acquire_local_connection(&limiter).expect("first slot");
    let second = try_acquire_local_connection(&limiter).expect("second slot");
    assert!(
        try_acquire_local_connection(&limiter).is_none(),
        "extra connection must be rejected at limit"
    );
    drop(first);
    assert!(try_acquire_local_connection(&limiter).is_some());
    drop(second);
}

#[test]
fn http_token_resolution_reports_persistence_failure() {
    if std::env::var_os("DIPI_SERVE_TOKEN").is_some() {
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "dipi-token-failure-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let blocker = root.join("not-a-directory");
    std::fs::write(&blocker, "blocker").unwrap();
    let socket = blocker.join("serve.sock");
    let err = resolve_http_token(None, &socket).unwrap_err();
    assert!(err.contains("HTTP token"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn websocket_upgrade_enforces_version_headers_and_masking() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (addr, _auth) = spawn_test_http("s3cret").await;
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let bad_version = send_raw(
            addr,
            &format!(
                "GET /ws?token=s3cret HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 12\r\n\r\n"
            ),
        )
        .await;
        assert!(
            bad_version.starts_with("HTTP/1.1 426 Upgrade Required"),
            "{bad_version}"
        );
        assert!(bad_version.contains("Sec-WebSocket-Version: 13"));
        let missing_upgrade = send_raw(
            addr,
            &format!(
                "GET /ws?token=s3cret HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert!(
            missing_upgrade.starts_with("HTTP/1.1 400 Bad Request"),
            "{missing_upgrade}"
        );
        let missing_connection = send_raw(
            addr,
            &format!(
                "GET /ws?token=s3cret HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert!(
            missing_connection.starts_with("HTTP/1.1 400 Bad Request"),
            "{missing_connection}"
        );

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let handshake = format!(
            "GET /ws?token=s3cret HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(handshake.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut byte))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0, "handshake closed early");
            head.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101"));
        // Client-to-server frames must be masked; reject with a protocol close.
        let unmasked = dipi_client::ws::ws_frame(0x1, br#"{"type":"ping","id":1}"#);
        stream.write_all(&unmasked).await.unwrap();
        let mut reply = [0u8; 8];
        let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut reply))
            .await
            .unwrap()
            .unwrap_or(0);
        assert!(
            n >= 4 && reply[0] == 0x88 && reply[1] == 0x02 && reply[2] == 0x03 && reply[3] == 0xEA,
            "expected protocol close, got {:?}",
            &reply[..n]
        );
    });
}

#[test]
fn shutdown_helper_cancels_hub_and_releases_cleanly() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let dir = std::env::temp_dir().join(format!(
            "dipi-shutdown-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let hub = HubBuilder::new()
            .agent_dir(Some(dir.clone()))
            .build()
            .await
            .unwrap();
        shutdown_hub_sessions(&hub).await;
        assert!(hub.inner.shutdown.is_cancelled());
        hub.release_store_lock();
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn serve_options_parse_known_flags_and_reject_unknown() {
    let opts = parse_serve_options(&[
        "--socket".into(),
        "/tmp/dipi-test.sock".into(),
        "--http".into(),
        "127.0.0.1:18765".into(),
        "--token".into(),
        "secret-token".into(),
        "--verbose".into(),
    ])
    .expect("valid options");
    assert_eq!(opts.socket, PathBuf::from("/tmp/dipi-test.sock"));
    assert_eq!(opts.http.as_deref(), Some("127.0.0.1:18765"));
    assert_eq!(opts.token.as_deref(), Some("secret-token"));
    assert!(opts.verbose);
    assert!(!opts.help);
    assert!(serve_help().contains("dipi serve"));
    assert!(parse_serve_options(&["--bogus".into()]).is_err());
    assert!(parse_serve_options(&["--http".into()]).is_err());
}

#[test]
fn failed_serve_startup_does_not_remove_existing_socket_before_acquiring_store() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let root = std::env::temp_dir().join(format!(
            "dipi-serve-lock-socket-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let agent = root.join("agent");
        let socket = root.join("serve.sock");
        std::fs::create_dir_all(&agent).unwrap();
        let holder = HubBuilder::new()
            .agent_dir(Some(agent.clone()))
            .build()
            .await
            .unwrap();
        std::fs::write(&socket, b"sentinel").unwrap();
        let code = run_serve(&[
            "--socket".into(),
            socket.to_string_lossy().into_owned(),
            "--agent-dir".into(),
            agent.to_string_lossy().into_owned(),
        ])
        .await;
        assert_eq!(code, 1);
        assert_eq!(std::fs::read(&socket).unwrap(), b"sentinel");
        holder.shutdown();
        holder.release_store_lock();
        let _ = std::fs::remove_dir_all(&root);
    });
}

#[test]
fn oversized_bulk_view_frame_is_not_counted_as_delivered() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let cancel = CancelToken::new();
        let (out, _high_rx, mut bulk_rx) = OutQueue::new(cancel);
        let oversized = json!({
            "type": "patch",
            "sessionId": "s",
            "revision": 1,
            "patch": {"data": "x".repeat(MAX_WIRE_FRAME_BYTES + 1)}
        });
        assert!(!out.try_send_bulk(oversized));
        assert!(
            bulk_rx.try_recv().is_err(),
            "oversized bulk frame must not enqueue"
        );
        assert_eq!(out.pending.load(Ordering::SeqCst), 0);
    });
}

#[cfg(unix)]
#[test]
fn existing_socket_parent_directory_permissions_are_not_changed() {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("DIPI_SERVE_TOKEN").is_some() {
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "dipi-parent-perm-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let socket = root.join("serve.sock");
    let token = resolve_http_token(None, &socket).unwrap();
    assert!(!token.is_empty());
    assert_eq!(
        std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o755,
        "existing shared parent must keep its permissions"
    );
    assert_eq!(
        std::fs::metadata(root.join("serve.token"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let missing = root.join("new-run");
    ensure_private_parent_dir(&missing).unwrap();
    assert_eq!(
        std::fs::metadata(&missing).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn failed_http_startup_cleans_bound_socket_and_store_lock() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let root = std::env::temp_dir().join(format!(
            "dipi-serve-http-cleanup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let agent = root.join("agent");
        let socket = root.join("serve.sock");
        std::fs::create_dir_all(&agent).unwrap();
        let code = run_serve(&[
            "--socket".into(),
            socket.to_string_lossy().into_owned(),
            "--agent-dir".into(),
            agent.to_string_lossy().into_owned(),
            "--http".into(),
            "999.999.999.999:99999".into(),
            "--token".into(),
            "test-token".into(),
        ])
        .await;
        assert_eq!(code, 1);
        assert!(
            !socket.exists(),
            "failed HTTP bind must remove the bound local socket"
        );
        let hub = HubBuilder::new()
            .agent_dir(Some(agent.clone()))
            .build()
            .await
            .expect("store lock must be released after failed startup");
        hub.shutdown();
        hub.release_store_lock();
        drop(hub);

        if std::env::var_os("DIPI_SERVE_TOKEN").is_none() {
            let token_path = local_ipc::token_path_for_socket(&socket);
            std::fs::create_dir_all(&token_path).unwrap();
            let code = run_serve(&[
                "--socket".into(),
                socket.to_string_lossy().into_owned(),
                "--agent-dir".into(),
                agent.to_string_lossy().into_owned(),
                "--http".into(),
                "127.0.0.1:0".into(),
            ])
            .await;
            assert_eq!(code, 1);
            assert!(
                !socket.exists(),
                "token resolution failure must remove the bound local socket"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    });
}
