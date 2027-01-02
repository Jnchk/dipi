use super::*;

pub(crate) fn spawn_control_loop(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|_| ControlError::storage("hub requires a tokio runtime"))?;
    let weak = Arc::downgrade(inner);
    let control_notify = inner.control_notify.clone();
    let poll_ms = inner.policy.watch_poll_interval_ms().clamp(10, 60_000);
    handle.spawn(async move {
        let poll_interval = Duration::from_millis(poll_ms);
        let mut tick = tokio::time::interval(Duration::from_millis(poll_ms.min(100)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut next_watch_poll = Instant::now() + poll_interval;
        let mut next_gc = Instant::now() + Duration::from_secs(60);
        loop {
            let (watch_woken, poll_due) = tokio::select! {
                _ = control_notify.notified() => {
                    let now = Instant::now();
                    let due = now >= next_watch_poll;
                    if due {
                        next_watch_poll = now + poll_interval;
                    }
                    (true, due)
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    let due = now >= next_watch_poll;
                    if due {
                        next_watch_poll = now + poll_interval;
                    }
                    (false, due)
                }
            };
            let Some(inner) = weak.upgrade() else {
                break;
            };
            if inner.shutdown.is_cancelled() {
                break;
            }
            let _guard = inner.control_lock.lock().await;
            if let Err(e) = process_all(&inner, watch_woken, poll_due).await {
                crate::debug_log_event(
                    "control_loop_error",
                    json!({"code": e.code, "error": dipi_ai::redact::redact_sensitive(&e.message)}),
                );
            }
            drop(_guard);
            if Instant::now() >= next_gc {
                next_gc = Instant::now() + Duration::from_secs(60);
                let _ = inner.store.gc();
            }
        }
    });
    Ok(())
}

pub(crate) async fn recover_store(inner: &HubInner) {
    let now = now_ms();
    let _ = inner.store.mutate(|state| {
        let mut ids: Vec<String> = state.requests.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let Some(req) = state.requests.get(&id).cloned() else {
                continue;
            };
            if req.ephemeral && !req.is_terminal() {
                // The ephemeral caller (synchronous ask/wait wrapper) cannot
                // survive a restart: cancel instead of re-dispatching.
                if let Some(r) = state.requests.get_mut(&id) {
                    r.status = "cancelled".into();
                    r.slot_active = false;
                    r.failure_reason = Some("server_restarted".into());
                    r.finished_at = Some(now);
                }
                if let Some(g) = state.groups.get_mut(&req.group_id)
                    && g.status == "pending"
                {
                    g.status = "cancelled".into();
                    g.cancelled = true;
                    g.notified = true;
                    g.finished_at = Some(now);
                }
                continue;
            }
            if req.status == "active" {
                if !req.prompt_written {
                    if let Some(r) = state.requests.get_mut(&id) {
                        r.status = "queued".into();
                        r.slot_active = false;
                        r.started_at = None;
                    }
                } else {
                    finalize_request_in_state(
                        state,
                        &inner.policy,
                        &id,
                        "error",
                        None,
                        Some("server_restarted".into()),
                        false,
                        Some("server_restarted".into()),
                        None,
                        true,
                        true,
                    );
                }
            } else if req.is_terminal()
                && req.slot_active
                && let Some(r) = state.requests.get_mut(&id)
            {
                r.slot_active = false;
            }
        }
        // Re-aggregate any groups whose children are all terminal now.
        let group_ids: Vec<String> = state.groups.keys().cloned().collect();
        for gid in group_ids {
            if state
                .groups
                .get(&gid)
                .is_some_and(|g| g.status == "pending")
            {
                aggregate_group_in_state(state, &inner.policy, &gid);
            }
        }
        // Recover watches: mark target statuses active for reevaluation.
        let watch_ids: Vec<String> = state.watches.keys().cloned().collect();
        for wid in watch_ids {
            let Some(w) = state.watches.get(&wid).cloned() else {
                continue;
            };
            if w.is_pending()
                && let Some(w) = state.watches.get_mut(&wid)
            {
                for t in &mut w.targets {
                    if t.status.is_empty() {
                        t.status = "active".into();
                    }
                }
                w.status = "pending".into();
                if w.deadline <= now {
                    // Let the first evaluation deliver the timedOut result.
                }
            }
        }
        Ok(())
    });
    inner.control_notify.notify_waiters();
}
