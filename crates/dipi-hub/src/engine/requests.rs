use super::*;

pub(crate) async fn process_requests(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let now = now_ms();
    // 1. Timeout queued/active requests.
    let expired: Vec<String> = inner.store.with_state(|state| {
        state
            .requests
            .values()
            .filter(|r| !r.is_terminal() && r.deadline <= now)
            .map(|r| r.request_id.clone())
            .collect()
    });
    if !expired.is_empty() {
        inner.store.mutate(|state| {
            for id in &expired {
                let Some(req) = state.requests.get(id).cloned() else {
                    continue;
                };
                if req.is_terminal() {
                    continue;
                }
                // Active requests keep their target slot until the target
                // settles; queued requests have no slot to clear.
                finalize_request_in_state(
                    state,
                    &inner.policy,
                    id,
                    "timed_out",
                    None,
                    Some("timeout".into()),
                    false,
                    Some("timeout".into()),
                    None,
                    false,
                    false,
                );
            }
            Ok(())
        })?;
    }

    // 2. Resolve active slots: capture settled turn results or clear finished
    //    terminal slots.
    let mut slot_requests: Vec<RequestRecord> = inner.store.with_state(|state| {
        state
            .requests
            .values()
            .filter(|r| r.slot_active)
            .cloned()
            .collect()
    });
    slot_requests.sort_by_key(|r| r.seq);
    for req in slot_requests {
        let entry =
            if let Some((entry, _)) = inner_hub(inner).resolve_live(&req.target_session_id).await {
                Some(entry)
            } else {
                inner
                    .hub()
                    .ensure_live_target(
                        &req.target_session_id,
                        req.target_session_file.as_deref(),
                        &req.target_cwd,
                    )
                    .await
            };
        let Some(entry) = entry else {
            inner.store.mutate(|state| {
                let Some(current) = state.requests.get(&req.request_id).cloned() else {
                    return Ok(());
                };
                if current.slot_active {
                    if !current.is_terminal() {
                        finalize_request_in_state(
                            state,
                            &inner.policy,
                            &req.request_id,
                            "closed",
                            None,
                            Some("target_closed".into()),
                            false,
                            Some("target_closed".into()),
                            None,
                            true,
                            true,
                        );
                    } else if let Some(r) = state.requests.get_mut(&req.request_id) {
                        r.slot_active = false;
                    }
                }
                Ok(())
            })?;
            continue;
        };
        let streaming = entry.session.is_streaming();
        let compacting = entry
            .session
            .is_compacting
            .load(std::sync::atomic::Ordering::SeqCst);
        if streaming || compacting {
            continue;
        }
        let current = inner
            .store
            .with_state(|state| state.requests.get(&req.request_id).cloned());
        let Some(current) = current else {
            continue;
        };
        if !current.slot_active {
            continue;
        }
        if current.status == "active" {
            let Some(summary) = entry.session.take_request_summary(&current.request_id) else {
                continue;
            };
            let (status, result, text, error, aborted, reason) = if summary.aborted {
                (
                    "aborted",
                    None,
                    None,
                    Some("target_aborted".into()),
                    true,
                    Some("target_aborted".into()),
                )
            } else if let Some(err) = summary.error_message.clone() {
                (
                    "error",
                    None,
                    None,
                    Some(dipi_ai::redact::redact_sensitive(&err)),
                    false,
                    Some("target_error".into()),
                )
            } else {
                let text = summary.last_assistant_text.clone();
                (
                    "completed",
                    Some(Value::String(text.clone())),
                    Some(text),
                    None,
                    false,
                    None,
                )
            };
            inner.store.mutate(|state| {
                let Some(cur) = state.requests.get(&current.request_id).cloned() else {
                    return Ok(());
                };
                if cur.status != "active" || !cur.slot_active {
                    return Ok(());
                }
                finalize_request_in_state(
                    state,
                    &inner.policy,
                    &current.request_id,
                    status,
                    result,
                    error,
                    aborted,
                    reason,
                    text,
                    true,
                    true,
                );
                Ok(())
            })?;
        } else if current.is_terminal() {
            inner.store.mutate(|state| {
                if let Some(r) = state.requests.get_mut(&current.request_id) {
                    r.slot_active = false;
                }
                Ok(())
            })?;
        }
    }

    // 3. Dispatch queued requests, one active per target, FIFO by seq.
    let (busy_targets, queued_by_target): (
        HashMap<String, bool>,
        BTreeMap<String, Vec<RequestRecord>>,
    ) = inner.store.with_state(|state| {
        let busy_targets: HashMap<String, bool> = state
            .requests
            .values()
            .filter(|r| r.slot_active)
            .map(|r| (r.target_session_id.clone(), true))
            .collect();
        let mut queued_by_target: BTreeMap<String, Vec<RequestRecord>> = BTreeMap::new();
        for req in state
            .requests
            .values()
            .filter(|r| r.status == "queued" && !r.slot_active)
        {
            queued_by_target
                .entry(req.target_session_id.clone())
                .or_default()
                .push(req.clone());
        }
        (busy_targets, queued_by_target)
    });
    for (target_id, mut queued) in queued_by_target {
        if busy_targets.contains_key(&target_id) {
            continue;
        }
        queued.sort_by_key(|r| r.seq);
        let Some(req) = queued.into_iter().next() else {
            continue;
        };
        let entry = if let Some((entry, _)) = inner_hub(inner).resolve_live(&target_id).await {
            Some(entry)
        } else {
            inner
                .hub()
                .ensure_live_target(
                    &target_id,
                    req.target_session_file.as_deref(),
                    &req.target_cwd,
                )
                .await
        };
        let Some(entry) = entry else {
            inner.store.mutate(|state| {
                let Some(cur) = state.requests.get(&req.request_id).cloned() else {
                    return Ok(());
                };
                if cur.status == "queued" {
                    finalize_request_in_state(
                        state,
                        &inner.policy,
                        &req.request_id,
                        "closed",
                        None,
                        Some("target_closed".into()),
                        false,
                        Some("target_closed".into()),
                        None,
                        false,
                        true,
                    );
                }
                Ok(())
            })?;
            continue;
        };
        if entry.session.is_streaming()
            || entry
                .session
                .is_compacting
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            continue;
        }
        let marked = inner.store.mutate(|state| {
            let Some(cur) = state.requests.get(&req.request_id).cloned() else {
                return Ok(false);
            };
            if cur.status != "queued" || cur.slot_active {
                return Ok(false);
            }
            let any_other_slot = state.requests.values().any(|r| {
                r.target_session_id == target_id && r.slot_active && r.request_id != req.request_id
            });
            if any_other_slot {
                return Ok(false);
            }
            if let Some(r) = state.requests.get_mut(&req.request_id) {
                r.status = "active".into();
                r.slot_active = true;
                r.started_at = Some(now_ms());
                r.prompt_written = false;
            }
            Ok(true)
        })?;
        if !marked {
            continue;
        }
        let req = inner
            .store
            .with_state(|state| state.requests.get(&req.request_id).cloned())
            .unwrap_or_else(|| req.clone());
        let prompt = request_prompt(&req);
        match entry.session.try_start_if_idle(prompt).await {
            Ok(()) => {
                inner.store.mutate(|state| {
                    if let Some(r) = state.requests.get_mut(&req.request_id) {
                        r.prompt_written = true;
                    }
                    Ok(())
                })?;
            }
            Err(err) => {
                inner.store.mutate(|state| {
                    if let Some(r) = state.requests.get_mut(&req.request_id)
                        && r.status == "active"
                    {
                        r.status = "queued".into();
                        r.slot_active = false;
                        r.started_at = None;
                        r.prompt_written = false;
                    }
                    Ok(())
                })?;
                crate::debug_log_event(
                    "request_dispatch_deferred",
                    json!({"requestId": req.request_id, "reason": err}),
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn request_prompt(req: &RequestRecord) -> QueuedPrompt {
    let mut origin = PromptOrigin::new(
        req.owner_session_id
            .clone()
            .or_else(|| Some("user".into()))
            .unwrap_or_else(|| "user".into()),
    );
    origin.chain = req.chain.clone();
    origin.depth = req.depth;
    origin.source_tool_call_id = req.source_tool_call_id.clone();
    origin.callback_hops = req.callback_hops;
    origin.request_id = Some(req.request_id.clone());
    origin.group_id = Some(req.group_id.clone());
    origin.kind = Some("session_request".into());
    QueuedPrompt::new(req.envelope.clone(), Vec::new()).with_origin(origin)
}
