use super::*;

pub(crate) async fn cleanup_session_control(
    inner: &HubInner,
    session_id: &str,
    file: Option<&str>,
) {
    let target_file = file.filter(|f| !f.is_empty());
    let file_matches = |stored: Option<&str>| -> bool {
        let Some(stored) = stored.filter(|f| !f.is_empty()) else {
            return false;
        };
        let Some(target) = target_file else {
            return false;
        };
        stored == target
            || match (
                std::fs::canonicalize(stored).ok(),
                std::fs::canonicalize(target).ok(),
            ) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
    };
    let _ = inner.store.mutate(|state| {
        // Cancel requests owned by the deleted session.
        if !session_id.is_empty() {
            let owned_group_ids: Vec<String> = state
                .groups
                .values()
                .filter(|g| g.owner_session_id.as_deref() == Some(session_id))
                .map(|g| g.group_id.clone())
                .collect();
            for gid in owned_group_ids {
                if let Some(g) = state.groups.get_mut(&gid)
                    && g.status == "pending"
                {
                    g.status = "cancelled".into();
                    g.finished_at = Some(now_ms());
                    g.cancelled = true;
                }
                let ids = state
                    .groups
                    .get(&gid)
                    .map(|g| g.request_ids.clone())
                    .unwrap_or_default();
                for id in ids {
                    if let Some(r) = state.requests.get_mut(&id)
                        && !r.is_terminal()
                    {
                        r.status = "cancelled".into();
                        r.failure_reason = Some("owner_closed".into());
                        r.finished_at = Some(now_ms());
                    }
                }
            }
        }
        // Requests targeting the deleted session fail closed.
        let target_ids: Vec<String> = state
            .requests
            .values()
            .filter(|r| {
                !r.is_terminal()
                    && ((!session_id.is_empty() && r.target_session_id == session_id)
                        || file_matches(r.target_session_file.as_deref()))
            })
            .map(|r| r.request_id.clone())
            .collect();
        for id in target_ids {
            finalize_request_in_state(
                state,
                &inner.policy,
                &id,
                "closed",
                None,
                Some("target_closed".into()),
                false,
                Some("target_closed".into()),
                None,
                true,
                true,
            );
        }
        // Cancel watches owned by the deleted session; watches that only
        // observe the deleted target stay pending so normal watch evaluation
        // marks that target closed and applies onTargetError/mode semantics.
        let watch_ids: Vec<String> = state.watches.keys().cloned().collect();
        for wid in watch_ids {
            let Some(w) = state.watches.get(&wid).cloned() else {
                continue;
            };
            if !w.is_pending() {
                continue;
            }
            let owned = !session_id.is_empty() && w.owner_session_id.as_deref() == Some(session_id);
            let watching = w.targets.iter().any(|t| {
                (!session_id.is_empty() && t.session_id == session_id)
                    || file_matches(t.session_file.as_deref())
            });
            if owned {
                let result = watch_result(&w, &w.targets, "cancelled");
                if let Some(w) = state.watches.get_mut(&wid) {
                    w.status = "cancelled".into();
                    w.completed_at = Some(now_ms());
                    w.expires_at = now_ms() + WATCH_RETENTION_MS;
                    w.result = Some(result);
                    w.final_notified = true;
                }
            } else if watching {
                // Mark the target closed explicitly so immediate evaluation
                // sees it without attempting to reopen the deleted session.
                if let Some(w) = state.watches.get_mut(&wid) {
                    for target in &mut w.targets {
                        if ((!session_id.is_empty() && target.session_id == session_id)
                            || file_matches(target.session_file.as_deref()))
                            && matches!(target.status.as_str(), "" | "active")
                        {
                            target.status = "targetClosed".into();
                            target.error = Some("target_closed".into());
                            target.aborted = false;
                        }
                    }
                }
            }
        }
        // Delete inbox for owner.
        if !session_id.is_empty() {
            state
                .inbox
                .retain(|m| m.owner_session_id.as_deref() != Some(session_id));
        }
        Ok(())
    });
    inner.control_notify.notify_waiters();
}
