use super::*;

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_inbox_record(
    state: &mut StoreState,
    policy: &SessionControlPolicy,
    owner_session_id: Option<&str>,
    kind: &str,
    from_session_id: Option<String>,
    request_id: Option<String>,
    group_id: Option<String>,
    watch_id: Option<String>,
    status: &str,
    result_text: &str,
    result: Option<Value>,
    notify: NotifyMode,
    callback_hops: u32,
) -> Option<String> {
    let owner = owner_session_id?.to_string();
    let inbox_id = uuid::Uuid::new_v4().to_string();
    let message_id = uuid::Uuid::new_v4().to_string();
    let now = now_ms();
    let max_inline = policy.max_inline_result_bytes();
    let max_stored = policy.max_stored_result_bytes();
    let result_serialized_len = result
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok())
        .map(|s| s.len())
        .unwrap_or(0);
    let result_too_large = result_serialized_len > max_stored;
    let bounded_result = if result_too_large {
        result
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok())
            .map(|raw| Value::String(crate::hub::truncate_text(&raw, max_stored)))
    } else {
        result
    };
    let truncated = result_text.len() > max_inline || result_too_large;
    let preview = crate::hub::truncate_text(result_text, max_inline);
    let result_text_stored = crate::hub::truncate_text(result_text, max_stored);
    let delivery_status = if notify == NotifyMode::None {
        "none"
    } else {
        "pending"
    };
    let record = InboxRecord {
        inbox_id: inbox_id.clone(),
        message_id,
        owner_session_id: Some(owner.clone()),
        kind: kind.to_string(),
        from_session_id,
        request_id,
        group_id,
        watch_id,
        status: status.to_string(),
        preview,
        result_text: result_text_stored,
        result: bounded_result,
        truncated,
        full_ref: if truncated {
            Some(format!("inbox:{inbox_id}"))
        } else {
            None
        },
        unread: true,
        acked: false,
        delivered: false,
        delivery_status: delivery_status.to_string(),
        delivery_attempts: 0,
        notify,
        callback_hops,
        deferred_offline: false,
        created_at: now,
        expires_at: now + policy.inbox_retention_ms() as i64,
    };
    let limit = policy.max_inbox_messages_per_session();
    let owner_count = state
        .inbox
        .iter()
        .filter(|m| m.owner_session_id.as_deref() == Some(owner.as_str()))
        .count();
    if owner_count >= limit {
        if let Some(pos) = state.inbox.iter().position(|m| {
            m.owner_session_id.as_deref() == Some(owner.as_str()) && (m.acked || m.delivered)
        }) {
            state.inbox.remove(pos);
        } else if let Some(pos) = state
            .inbox
            .iter()
            .position(|m| m.owner_session_id.as_deref() == Some(owner.as_str()))
        {
            state.inbox.remove(pos);
        }
    }
    state.inbox.push(record);
    Some(inbox_id)
}

fn mark_inbox_delivered(state: &mut crate::store::StoreState, inbox_id: &str) -> bool {
    let Some(m) = state.inbox.iter_mut().find(|m| m.inbox_id == inbox_id) else {
        return false;
    };
    if m.acked || !matches!(m.delivery_status.as_str(), "pending" | "pending_delivery") {
        return false;
    }
    m.delivered = true;
    m.delivery_status = "delivered".into();
    m.delivery_attempts = m.delivery_attempts.saturating_add(1);
    true
}

pub(crate) async fn process_inbox_delivery(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let pending: Vec<InboxRecord> = inner.store.with_state(|state| {
        state
            .inbox
            .iter()
            .filter(|m| {
                !m.delivered
                    && matches!(m.delivery_status.as_str(), "pending" | "pending_delivery")
                    && m.delivery_attempts < 5_000
            })
            .cloned()
            .collect()
    });
    for msg in pending {
        // Re-check the current store record before delivering: a concurrent ack
        // must suppress injection even if this record was in the pending snapshot.
        let still_pending = inner.store.with_state(|state| {
            state.inbox.iter().any(|current| {
                current.inbox_id == msg.inbox_id
                    && !current.acked
                    && matches!(
                        current.delivery_status.as_str(),
                        "pending" | "pending_delivery"
                    )
            })
        });
        if !still_pending {
            continue;
        }
        let Some(owner_id) = msg.owner_session_id.clone() else {
            continue;
        };
        let Some((entry, _)) = inner_hub(inner).resolve_live(&owner_id).await else {
            if !msg.deferred_offline {
                inner.store.mutate(|state| {
                    if let Some(m) = state.inbox.iter_mut().find(|m| m.inbox_id == msg.inbox_id) {
                        m.deferred_offline = true;
                    }
                    Ok(())
                })?;
            }
            continue;
        };
        if msg.deferred_offline && !inner.policy.wake_on_resume() {
            inner.store.mutate(|state| {
                if let Some(m) = state.inbox.iter_mut().find(|m| m.inbox_id == msg.inbox_id)
                    && !m.acked
                    && matches!(m.delivery_status.as_str(), "pending" | "pending_delivery")
                {
                    m.delivery_status = "held".into();
                }
                Ok(())
            })?;
            continue;
        }
        if entry.session.has_inbox_marker(&msg.inbox_id).await {
            inner.store.mutate(|state| {
                mark_inbox_delivered(state, &msg.inbox_id);
                Ok(())
            })?;
            continue;
        }
        // Re-check immediately before enqueueing: an ack may have arrived
        // while awaiting target lookup/marker inspection above.
        let still_pending = inner.store.with_state(|state| {
            state.inbox.iter().any(|current| {
                current.inbox_id == msg.inbox_id
                    && !current.acked
                    && matches!(
                        current.delivery_status.as_str(),
                        "pending" | "pending_delivery"
                    )
            })
        });
        if !still_pending {
            continue;
        }
        let streaming = entry.session.is_streaming();
        let compacting = entry
            .session
            .is_compacting
            .load(std::sync::atomic::Ordering::SeqCst);
        let prompt = inbox_prompt(&msg);
        let result: Result<(), String> = if streaming {
            match msg.notify {
                NotifyMode::Steer => entry.session.try_push_steering(prompt).await,
                _ => entry.session.try_push_follow_up(prompt).await,
            }
        } else if compacting {
            if msg.notify == NotifyMode::Steer {
                Err("busy_compacting".into())
            } else {
                entry
                    .session
                    .send_with_mode(prompt, dipi_core::agent::PromptSendMode::Auto)
                    .await
                    .map(|_| ())
            }
        } else {
            match entry.session.try_start_if_idle(prompt).await {
                Ok(()) => Ok(()),
                Err(e) => Err(e),
            }
        };
        match result {
            Ok(()) => {
                inner.store.mutate(|state| {
                    mark_inbox_delivered(state, &msg.inbox_id);
                    Ok(())
                })?;
            }
            Err(err) => {
                let retryable = inbox_delivery_retryable(&err);
                inner.store.mutate(|state| {
                    if let Some(m) = state.inbox.iter_mut().find(|m| m.inbox_id == msg.inbox_id)
                        && !m.acked
                        && matches!(m.delivery_status.as_str(), "pending" | "pending_delivery")
                    {
                        m.delivery_attempts = m.delivery_attempts.saturating_add(1);
                        m.delivery_status = if !retryable || m.delivery_attempts >= 5000 {
                            "delivery_failed".into()
                        } else {
                            "pending_delivery".into()
                        };
                    }
                    Ok(())
                })?;
            }
        }
    }
    Ok(())
}

/// Busy/queue-full failures are transient delivery contention and should be
/// retried instead of marking the inbox record permanently failed.
pub(crate) fn inbox_delivery_retryable(err: &str) -> bool {
    matches!(
        err,
        "queue_full" | "busy_compacting" | "busy_streaming" | "already_streaming" | "not_streaming"
    )
}

pub(crate) fn inbox_prompt(msg: &InboxRecord) -> QueuedPrompt {
    let header = match msg.kind.as_str() {
        "reply" | "group_reply" => format!(
            "[dipi inbox {}] Reply for request/group {} from session {}",
            msg.inbox_id,
            msg.group_id
                .clone()
                .or_else(|| msg.request_id.clone())
                .unwrap_or_default(),
            msg.from_session_id.as_deref().unwrap_or("unknown")
        ),
        "watch_notice" => format!(
            "[dipi inbox {}] Watch notification for {}",
            msg.inbox_id,
            msg.watch_id.clone().unwrap_or_default()
        ),
        _ => format!("[dipi inbox {}] Session notification", msg.inbox_id),
    };
    let body = if msg.truncated {
        format!(
            "{}\n\n[Message truncated; use session_inbox_read with inboxId \"{}\" to view the stored result]",
            msg.preview, msg.inbox_id
        )
    } else {
        msg.preview.clone()
    };
    let text = format!("{header}\n\n{body}");
    let mut origin =
        PromptOrigin::new(msg.from_session_id.clone().unwrap_or_else(|| "dipi".into()));
    origin.callback_hops = msg.callback_hops;
    origin.request_id = msg.request_id.clone();
    origin.group_id = msg.group_id.clone();
    origin.watch_id = msg.watch_id.clone();
    origin.inbox_id = Some(msg.inbox_id.clone());
    origin.kind = Some(msg.kind.clone());
    QueuedPrompt::new(text, Vec::new()).with_origin(origin)
}

#[cfg(test)]
mod eleventh_delivery_race_tests {
    use super::*;
    use crate::store::{InboxRecord, StoreState};
    use dipi_session_api::NotifyMode;

    fn inbox_record(id: &str, acked: bool, delivery_status: &str) -> InboxRecord {
        InboxRecord {
            inbox_id: id.into(),
            owner_session_id: Some("owner".into()),
            kind: "reply".into(),
            status: "completed".into(),
            acked,
            unread: !acked,
            delivery_status: delivery_status.into(),
            notify: NotifyMode::Auto,
            ..Default::default()
        }
    }

    #[test]
    fn delivered_marker_never_overwrites_ack_or_non_pending_state() {
        let mut state = StoreState::default();
        state.inbox.push(inbox_record("m1", true, "acked"));
        assert!(!mark_inbox_delivered(&mut state, "m1"));
        assert!(!state.inbox[0].delivered);
        assert_eq!(state.inbox[0].delivery_status, "acked");

        state.inbox.push(inbox_record("m2", false, "pending"));
        assert!(mark_inbox_delivered(&mut state, "m2"));
        assert!(state.inbox[1].delivered);
        assert_eq!(state.inbox[1].delivery_status, "delivered");
    }
}
