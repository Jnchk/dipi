use super::*;

pub(crate) const MAX_WS_FRAGMENTED_BYTES: usize = 32 * 1024 * 1024;

pub(crate) async fn run_ws_connection<R>(
    mut read_half: R,
    write_half: tokio::net::tcp::OwnedWriteHalf,
    hub: Arc<Hub>,
) where
    R: tokio::io::AsyncRead + Unpin,
{
    let write_half = Arc::new(tokio::sync::Mutex::new(write_half));
    let cancel = CancelToken::new();
    let shutdown_bridge = crate::link_shutdown(&hub.inner.shutdown, &cancel);
    let (out, mut high_rx, mut bulk_rx) = OutQueue::new(cancel.clone());
    let writer_out = out.clone();
    let writer_write = write_half.clone();
    let writer_cancel = cancel.clone();
    let writer = tokio::spawn(async move {
        let cancel_fut = writer_cancel.cancelled();
        futures_util::pin_mut!(cancel_fut);
        loop {
            let high_fut = high_rx.recv();
            futures_util::pin_mut!(high_fut);
            let bulk_fut = bulk_rx.recv();
            futures_util::pin_mut!(bulk_fut);
            let frames = futures_util::future::select(high_fut, bulk_fut);
            futures_util::pin_mut!(frames);
            let picked = futures_util::future::select(cancel_fut.as_mut(), frames).await;
            let frame = match picked {
                futures_util::future::Either::Left(_) => break,
                futures_util::future::Either::Right((
                    futures_util::future::Either::Left((Some(frame), _)),
                    _,
                )) => frame,
                futures_util::future::Either::Right((
                    futures_util::future::Either::Right((Some(frame), _)),
                    _,
                )) => frame,
                _ => break,
            };
            let bytes = dipi_client::ws::ws_frame(0x1, frame.line.as_bytes());
            let mut write = writer_write.lock().await;
            let ok = write.write_all(&bytes).await.is_ok() && write.flush().await.is_ok();
            drop(write);
            writer_out.frame_done();
            if !ok {
                writer_out.close();
                break;
            }
        }
    });
    let handler = Arc::new(ConnHandler::new(hub, out, cancel.clone()));
    let (normal_tx, mut normal_rx) = mpsc::channel::<Value>(NORMAL_REQUEST_QUEUE_CAPACITY);
    let dispatcher = {
        let handler = handler.clone();
        tokio::spawn(async move {
            while let Some(value) = normal_rx.recv().await {
                if handler.cancel.is_cancelled() {
                    break;
                }
                handler.dispatch_request(value).await;
            }
        })
    };
    let mut fragmented: Vec<u8> = Vec::new();
    let mut report_oversize = false;
    let read_cancel = cancel.clone();
    let cancel_fut = read_cancel.cancelled();
    futures_util::pin_mut!(cancel_fut);
    loop {
        let read_fut = dipi_client::ws::read_ws_frame_with_mask(&mut read_half, Some(true));
        futures_util::pin_mut!(read_fut);
        let frame = match futures_util::future::select(read_fut, cancel_fut.as_mut()).await {
            futures_util::future::Either::Right(_) => break,
            futures_util::future::Either::Left((Ok(Some(frame)), _)) => frame,
            futures_util::future::Either::Left((
                Ok(None) | Err(dipi_client::ws::WsReadError::Io),
                _,
            )) => break,
            futures_util::future::Either::Left((
                Err(dipi_client::ws::WsReadError::TooLarge),
                _,
            )) => {
                dipi_client::debug_log::log_event(
                    "serve",
                    "frame_too_large",
                    json!({"limit": MAX_WS_FRAGMENTED_BYTES, "transport": "websocket"}),
                );
                report_oversize = true;
                break;
            }
            futures_util::future::Either::Left((
                Err(dipi_client::ws::WsReadError::Protocol),
                _,
            )) => {
                dipi_client::debug_log::log_event(
                    "serve",
                    "websocket_protocol_error",
                    json!({"transport": "websocket"}),
                );
                let mut write = write_half.lock().await;
                let _ = write
                    .write_all(&dipi_client::ws::ws_frame(0x8, &1002u16.to_be_bytes()))
                    .await;
                let _ = write.flush().await;
                break;
            }
        };
        let (fin, opcode, payload) = frame;
        match opcode {
            0x8 => {
                let mut write = write_half.lock().await;
                let _ = write
                    .write_all(&dipi_client::ws::ws_frame(0x8, &payload))
                    .await;
                let _ = write.flush().await;
                break;
            }
            0x9 => {
                let mut write = write_half.lock().await;
                let _ = write
                    .write_all(&dipi_client::ws::ws_frame(0xA, &payload))
                    .await;
                let _ = write.flush().await;
            }
            0xA => {}
            0x1 | 0x2 => {
                if fin && opcode == 0x1 {
                    let Ok(text) = std::str::from_utf8(&payload) else {
                        let mut write = write_half.lock().await;
                        let _ = write
                            .write_all(&dipi_client::ws::ws_frame(0x8, &1007u16.to_be_bytes()))
                            .await;
                        let _ = write.flush().await;
                        break;
                    };
                    if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
                        route_connection_value(&handler, &normal_tx, value).await;
                    } else {
                        let _ = handler
                            .out
                            .send_high(response_error(None, "parse", "Failed to parse request"))
                            .await;
                    }
                } else if fin {
                    if payload.len() > MAX_WS_FRAGMENTED_BYTES {
                        report_oversize = true;
                        break;
                    }
                    fragmented = payload;
                    let text = String::from_utf8_lossy(&fragmented);
                    if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
                        route_connection_value(&handler, &normal_tx, value).await;
                    }
                    fragmented = Vec::new();
                } else {
                    if payload.len() > MAX_WS_FRAGMENTED_BYTES {
                        report_oversize = true;
                        break;
                    }
                    fragmented = payload;
                }
            }
            0x0 => {
                if fragmented.len().saturating_add(payload.len()) > MAX_WS_FRAGMENTED_BYTES {
                    report_oversize = true;
                    break;
                }
                fragmented.extend_from_slice(&payload);
                if fin {
                    let Ok(text) = std::str::from_utf8(&fragmented) else {
                        let mut write = write_half.lock().await;
                        let _ = write
                            .write_all(&dipi_client::ws::ws_frame(0x8, &1007u16.to_be_bytes()))
                            .await;
                        let _ = write.flush().await;
                        break;
                    };
                    if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
                        route_connection_value(&handler, &normal_tx, value).await;
                    }
                    fragmented = Vec::new();
                }
            }
            _ => {}
        }
    }
    if report_oversize {
        let _ = handler
            .out
            .send_high(response_error(
                None,
                "parse",
                format!("Frame too large (limit {MAX_WS_FRAGMENTED_BYTES} bytes)"),
            ))
            .await;
        handler.out.wait_drained(Duration::from_millis(300)).await;
    }
    handler.out.close();
    handler.detach();
    drop(normal_tx);
    dispatcher.abort();
    let mut writer = writer;
    if tokio::time::timeout(Duration::from_millis(500), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
    shutdown_bridge.abort();
}
