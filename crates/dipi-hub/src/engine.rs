use crate::hub::HubInner;
use crate::store::{
    GroupRecord, InboxRecord, RequestRecord, StoreState, WatchRecord, WatchTargetRecord, now_ms,
};
use dipi_core::agent::{PromptOrigin, QueuedPrompt};
use dipi_session_api::{
    AggregateMode, ControlError, FailedTarget, NotifyMode, OnTargetError, SessionControlPolicy,
    WatchResult, WatchTargetResult,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WATCH_RETENTION_MS: i64 = 5 * 60 * 1000;

pub(crate) fn spawn_control_loop(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|_| ControlError::storage("hub requires a tokio runtime"))?;
    let weak = Arc::downgrade(inner);
    let control_notify = inner.control_notify.clone();
    let poll_ms = inner.policy.watch_poll_interval_ms().clamp(10, 60_000);
    handle.spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(poll_ms.min(100)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut next_gc = Instant::now() + Duration::from_secs(60);
        loop {
            tokio::select! {
                _ = control_notify.notified() => {},
                _ = tick.tick() => {},
            }
            let Some(inner) = weak.upgrade() else {
                break;
            };
            if inner.shutdown.is_cancelled() {
                break;
            }
            let _guard = inner.control_lock.lock().await;
            if let Err(e) = process_all(&inner, true, true).await {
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

pub(crate) async fn process_all(
    inner: &Arc<HubInner>,
    watch_woken: bool,
    poll_due: bool,
) -> Result<(), ControlError> {
    process_requests(inner).await?;
    if watch_woken || poll_due {
        process_watches(inner).await?;
    }
    process_inbox_delivery(inner).await?;
    crate::Hub {
        inner: inner.clone(),
    }
    .sync_leases()
    .await;
    Ok(())
}

async fn process_requests(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let now = now_ms();
    // 1. Timeout queued/active requests.
    let expired: Vec<String> = inner
        .store
        .snapshot()
        .requests
        .values()
        .filter(|r| !r.is_terminal() && r.deadline <= now)
        .map(|r| r.request_id.clone())
        .collect();
    if !expired.is_empty() {
        inner.store.mutate(|state| {
            for id in &expired {
                let Some(req) = state.requests.get(id).cloned() else {
                    continue;
                };
                if req.is_terminal() {
                    continue;
                }
                let keep_slot = req.slot_active;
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
                    keep_slot,
                    false,
                );
            }
            Ok(())
        })?;
    }

    // 2. Resolve active slots: capture settled turn results or clear finished
    //    terminal slots.
    let snapshot = inner.store.snapshot();
    let mut slot_requests: Vec<RequestRecord> = snapshot
        .requests
        .values()
        .filter(|r| r.slot_active)
        .cloned()
        .collect();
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
            .snapshot()
            .requests
            .get(&req.request_id)
            .cloned();
        let Some(current) = current else {
            continue;
        };
        if !current.slot_active {
            continue;
        }
        if current.status == "active" {
            let summary = entry.session.last_run_summary();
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
    let snapshot = inner.store.snapshot();
    let busy_targets: HashMap<String, bool> = snapshot
        .requests
        .values()
        .filter(|r| r.slot_active)
        .map(|r| (r.target_session_id.clone(), true))
        .collect();
    let mut queued_by_target: BTreeMap<String, Vec<RequestRecord>> = BTreeMap::new();
    for req in snapshot
        .requests
        .values()
        .filter(|r| r.status == "queued" && !r.slot_active)
    {
        queued_by_target
            .entry(req.target_session_id.clone())
            .or_default()
            .push(req.clone());
    }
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
            .snapshot()
            .requests
            .get(&req.request_id)
            .cloned()
            .unwrap_or(req);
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

fn request_prompt(req: &RequestRecord) -> QueuedPrompt {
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

async fn process_watches(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let pending: Vec<WatchRecord> = inner
        .store
        .snapshot()
        .watches
        .values()
        .filter(|w| w.is_pending())
        .cloned()
        .collect();
    for watch in pending {
        evaluate_watch(inner, &watch.watch_id).await?;
    }
    Ok(())
}

async fn evaluate_watch(inner: &Arc<HubInner>, watch_id: &str) -> Result<(), ControlError> {
    let Some(watch) = inner.store.snapshot().watches.get(watch_id).cloned() else {
        return Ok(());
    };
    if !watch.is_pending() {
        return Ok(());
    }
    type TargetEvaluation = (String, Value, u64, Option<String>, Option<String>, bool);
    let mut evaluations: HashMap<String, TargetEvaluation> = HashMap::new();
    for target in &watch.targets {
        if !matches!(target.status.as_str(), "" | "active") {
            continue;
        }
        let entry =
            if let Some((entry, _)) = inner_hub(inner).resolve_live(&target.session_id).await {
                Some(entry)
            } else {
                inner
                    .hub()
                    .ensure_live_target(
                        &target.session_id,
                        target.session_file.as_deref(),
                        &target.session_cwd,
                    )
                    .await
            };
        let Some(entry) = entry else {
            evaluations.insert(
                target.session_id.clone(),
                (
                    "targetClosed".into(),
                    target.state.clone(),
                    target.baseline_revision,
                    None,
                    Some("target_not_live".into()),
                    false,
                ),
            );
            continue;
        };
        let summary = inner.hub().live_summary(&entry).await;
        let rev = entry.session.revision();
        let abort_seq = entry.session.abort_seq();
        let error_seq = entry.session.error_seq();
        let streaming = entry.session.is_streaming();
        let compacting = entry
            .session
            .is_compacting
            .load(std::sync::atomic::Ordering::SeqCst);
        let pending_count = entry.session.pending_count().await;
        let last_preview = summary
            .get("lastAssistantTextPreview")
            .and_then(Value::as_str)
            .map(str::to_string);
        let (status, error, aborted) = if abort_seq > target.baseline_abort_seq {
            (
                "targetAborted".to_string(),
                Some("target_aborted".to_string()),
                true,
            )
        } else if error_seq > target.baseline_error_seq {
            (
                "targetError".to_string(),
                Some("target_error".to_string()),
                false,
            )
        } else {
            let condition = match watch.until.as_str() {
                "idle" => !streaming && !compacting,
                "settled" => !streaming && !compacting && pending_count == 0,
                "compaction_done" => {
                    !compacting
                        && summary
                            .get("compaction")
                            .and_then(|c| c.get("status"))
                            .and_then(Value::as_str)
                            .is_none_or(|s| matches!(s, "done" | "cancelled" | "error"))
                }
                "revision_changed" => {
                    let revision_baseline =
                        target.since_revision.unwrap_or(target.baseline_revision);
                    let message_baseline = target
                        .since_message_count
                        .unwrap_or(target.baseline_message_count);
                    let message_count = summary
                        .get("messageCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    rev > revision_baseline || message_count > message_baseline
                }
                "question_pending" => summary
                    .get("questionPending")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                _ => false,
            };
            if condition {
                ("satisfied".to_string(), None, false)
            } else {
                ("active".to_string(), None, false)
            }
        };
        evaluations.insert(
            target.session_id.clone(),
            (status, summary, rev, last_preview, error, aborted),
        );
    }

    inner.store.mutate(|state| {
        let Some(watch) = state.watches.get(watch_id).cloned() else {
            return Ok(());
        };
        if !watch.is_pending() {
            return Ok(());
        }
        let mut targets = watch.targets.clone();
        let mut newly_abnormal: Vec<WatchTargetRecord> = Vec::new();
        for target in &mut targets {
            let Some((status, summary, rev, preview, error, aborted)) =
                evaluations.get(&target.session_id)
            else {
                continue;
            };
            if !matches!(target.status.as_str(), "" | "active") {
                continue;
            }
            target.revision = *rev;
            target.state = summary.clone();
            target.last_assistant_text_preview = preview.clone();
            if status == "satisfied" {
                target.status = "satisfied".into();
            } else if status != "active" {
                target.status = status.clone();
                target.error = error.clone();
                target.aborted = *aborted;
                newly_abnormal.push(target.clone());
            } else {
                target.status = "active".into();
            }
        }
        let on_error = on_target_error_for(&watch.on_target_error, watch.targets.len());
        let owner = watch.owner_session_id.clone();
        let notify = watch.notify;
        let callback_hops = watch.callback_hops;

        if !newly_abnormal.is_empty() {
            if on_error == OnTargetError::FailFast {
                let first = newly_abnormal[0].clone();
                for t in &mut targets {
                    if matches!(t.status.as_str(), "" | "active") {
                        t.status = "cancelled".into();
                    }
                }
                for t in &mut targets {
                    if newly_abnormal.iter().any(|n| n.session_id == t.session_id) {
                        t.abnormal_notified = true;
                    }
                }
                let final_result = watch_result(&watch, &targets, &first.status);
                let text = watch_notice_text(watch_id, &final_result);
                if notify != NotifyMode::None {
                    create_watch_inbox(
                        state,
                        &inner.policy,
                        owner.as_deref(),
                        watch_id,
                        &first.status,
                        &text,
                        Some(serde_json::to_value(&final_result).unwrap_or(Value::Null)),
                        notify,
                        callback_hops,
                        &first.session_id,
                    );
                }
                if let Some(w) = state.watches.get_mut(watch_id) {
                    w.targets = targets;
                    w.status = final_result.status.clone();
                    w.completed_at = Some(now_ms());
                    w.expires_at = now_ms() + WATCH_RETENTION_MS;
                    w.final_notified = true;
                    w.result = Some(final_result);
                }
                return Ok(());
            }
            // continue: send bounded per-target abnormal notices and keep going.
            for abnormal in &newly_abnormal {
                let text = format!(
                    "[dipi watch {}: target {} {}] {}",
                    watch_id,
                    abnormal.session_id,
                    abnormal.status,
                    abnormal.error.clone().unwrap_or_default()
                );
                if notify != NotifyMode::None {
                    create_watch_inbox(
                        state,
                        &inner.policy,
                        owner.as_deref(),
                        watch_id,
                        &abnormal.status,
                        &text,
                        Some(json!({
                            "watchId": watch_id,
                            "sessionId": abnormal.session_id,
                            "status": abnormal.status,
                            "error": abnormal.error,
                            "aborted": abnormal.aborted
                        })),
                        notify,
                        callback_hops,
                        &abnormal.session_id,
                    );
                }
            }
            for t in &mut targets {
                if newly_abnormal.iter().any(|n| n.session_id == t.session_id) {
                    t.abnormal_notified = true;
                }
            }
        }

        let failed: Vec<&WatchTargetRecord> = targets
            .iter()
            .filter(|t| {
                matches!(
                    t.status.as_str(),
                    "targetAborted" | "targetError" | "targetClosed"
                )
            })
            .collect();
        let satisfied = targets.iter().filter(|t| t.status == "satisfied").count();
        let active = targets
            .iter()
            .filter(|t| matches!(t.status.as_str(), "" | "active"))
            .count();
        let total = targets.len();
        let mode = AggregateMode::parse(Some(&watch.mode)).unwrap_or_default();
        let quorum = watch.quorum.unwrap_or(1);
        let aggregate_status: Option<String> = match mode {
            AggregateMode::All => {
                if active == 0 {
                    if failed.is_empty() {
                        Some("satisfied".into())
                    } else if satisfied == 0 {
                        Some("failed".into())
                    } else {
                        Some("partialFailure".into())
                    }
                } else {
                    None
                }
            }
            AggregateMode::Any => {
                if satisfied > 0 {
                    Some("satisfied".into())
                } else if active == 0 {
                    Some("failed".into())
                } else {
                    None
                }
            }
            AggregateMode::Quorum => {
                if satisfied >= quorum {
                    Some(if failed.is_empty() {
                        "satisfied".into()
                    } else {
                        "partialFailure".into()
                    })
                } else if satisfied + active < quorum {
                    Some("failed".into())
                } else {
                    None
                }
            }
        };
        let now = now_ms();
        let terminal_status = aggregate_status.or_else(|| {
            if now >= watch.deadline {
                Some("timedOut".into())
            } else {
                None
            }
        });
        if let Some(status) = terminal_status {
            for t in &mut targets {
                if matches!(t.status.as_str(), "" | "active") {
                    t.status = if status == "satisfied" && watch.mode == "all" {
                        "satisfied".into()
                    } else if status == "timedOut" {
                        "timedOut".into()
                    } else {
                        "cancelled".into()
                    };
                }
            }
            if let Some(w) = state.watches.get_mut(watch_id) {
                w.targets = targets.clone();
            }
            let result = watch_result(&watch, &targets, &status);
            let text = watch_notice_text(watch_id, &result);
            if let Some(owner_id) = owner.as_deref() {
                let inbox_id = create_watch_inbox(
                    state,
                    &inner.policy,
                    Some(owner_id),
                    watch_id,
                    &status,
                    &text,
                    Some(serde_json::to_value(&result).unwrap_or(Value::Null)),
                    notify,
                    callback_hops,
                    "",
                );
                if let Some(w) = state.watches.get_mut(watch_id) {
                    w.inbox_id = inbox_id;
                }
            }
            if let Some(w) = state.watches.get_mut(watch_id) {
                w.targets = targets;
                w.status = status;
                w.completed_at = Some(now);
                w.expires_at = now + WATCH_RETENTION_MS;
                w.final_notified = true;
                w.result = Some(result);
            }
        } else if let Some(w) = state.watches.get_mut(watch_id) {
            w.targets = targets;
            w.status = "pending".into();
        }
        let _ = total;
        Ok(())
    })?;
    Ok(())
}

fn on_target_error_for(raw: &Option<String>, target_count: usize) -> OnTargetError {
    match raw.as_deref() {
        Some("fail_fast") => OnTargetError::FailFast,
        Some("continue") => OnTargetError::Continue,
        _ => {
            if target_count <= 1 {
                OnTargetError::FailFast
            } else {
                OnTargetError::Continue
            }
        }
    }
}

pub(crate) fn watch_result(
    watch: &WatchRecord,
    targets: &[WatchTargetRecord],
    current_status: &str,
) -> WatchResult {
    let failed_targets: Vec<FailedTarget> = targets
        .iter()
        .filter(|t| {
            matches!(
                t.status.as_str(),
                "targetAborted" | "targetError" | "targetClosed"
            )
        })
        .map(|t| FailedTarget {
            session_id: t.session_id.clone(),
            status: t.status.clone(),
            error: t.error.clone(),
            aborted: t.aborted,
        })
        .collect();
    let target_results: Vec<WatchTargetResult> = targets
        .iter()
        .map(|t| WatchTargetResult {
            session_id: t.session_id.clone(),
            status: t.status.clone(),
            state: t.state.clone(),
            revision: t.revision,
            last_assistant_text_preview: t.last_assistant_text_preview.clone(),
            error: t.error.clone(),
            aborted: t.aborted,
        })
        .collect();
    WatchResult {
        status: current_status.to_string(),
        watch_id: Some(watch.watch_id.clone()),
        mode: AggregateMode::parse(Some(&watch.mode)).unwrap_or_default(),
        satisfied_count: target_results
            .iter()
            .filter(|t| t.status == "satisfied")
            .count(),
        targets: target_results,
        failed_targets,
        revision: targets.iter().map(|t| t.revision).max().unwrap_or(0),
    }
}

fn watch_notice_text(watch_id: &str, result: &WatchResult) -> String {
    let mut text = format!(
        "[dipi watch {}: {}] {} satisfied / {} targets, {} failed",
        watch_id,
        result.status,
        result.satisfied_count,
        result.targets.len(),
        result.failed_targets.len()
    );
    for target in &result.targets {
        text.push_str(&format!(
            "\n- {}: {} rev {}",
            target.session_id, target.status, target.revision
        ));
        if let Some(err) = &target.error {
            text.push_str(&format!(" ({err})"));
        }
        if let Some(preview) = &target.last_assistant_text_preview {
            text.push_str(&format!("\n  {}", crate::hub::truncate_text(preview, 512)));
        }
    }
    text
}

#[allow(clippy::too_many_arguments)]
fn create_watch_inbox(
    state: &mut StoreState,
    policy: &SessionControlPolicy,
    owner_session_id: Option<&str>,
    watch_id: &str,
    status: &str,
    text: &str,
    result: Option<Value>,
    notify: NotifyMode,
    callback_hops: u32,
    from_session_id: &str,
) -> Option<String> {
    create_inbox_record(
        state,
        policy,
        owner_session_id,
        "watch_notice",
        if from_session_id.is_empty() {
            None
        } else {
            Some(from_session_id.to_string())
        },
        None,
        None,
        Some(watch_id.to_string()),
        status,
        text,
        result,
        notify,
        callback_hops,
    )
}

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

async fn process_inbox_delivery(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let pending: Vec<InboxRecord> = inner
        .store
        .snapshot()
        .inbox
        .into_iter()
        .filter(|m| {
            !m.delivered
                && matches!(m.delivery_status.as_str(), "pending" | "pending_delivery")
                && m.delivery_attempts < 5_000
        })
        .collect();
    for msg in pending {
        // Re-check the current store record before delivering: a concurrent ack
        // must suppress injection even if this record was in the pending snapshot.
        let still_pending = inner.store.snapshot().inbox.iter().any(|current| {
            current.inbox_id == msg.inbox_id
                && !current.acked
                && matches!(
                    current.delivery_status.as_str(),
                    "pending" | "pending_delivery"
                )
        });
        if !still_pending {
            continue;
        }
        let Some(owner_id) = msg.owner_session_id.clone() else {
            continue;
        };
        let Some((entry, _)) = inner_hub(inner).resolve_live(&owner_id).await else {
            continue;
        };
        if entry.session.has_inbox_marker(&msg.inbox_id).await {
            inner.store.mutate(|state| {
                if let Some(m) = state.inbox.iter_mut().find(|m| m.inbox_id == msg.inbox_id) {
                    m.delivered = true;
                    m.delivery_status = "delivered".into();
                }
                Ok(())
            })?;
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
                    if let Some(m) = state.inbox.iter_mut().find(|m| m.inbox_id == msg.inbox_id) {
                        m.delivered = true;
                        m.delivery_status = "delivered".into();
                        m.delivery_attempts = m.delivery_attempts.saturating_add(1);
                    }
                    Ok(())
                })?;
            }
            Err(err) => {
                let queue_full = err == "queue_full" || err == "busy_compacting";
                inner.store.mutate(|state| {
                    if let Some(m) = state.inbox.iter_mut().find(|m| m.inbox_id == msg.inbox_id) {
                        m.delivery_attempts = m.delivery_attempts.saturating_add(1);
                        m.delivery_status = if !queue_full || m.delivery_attempts >= 5000 {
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

fn inbox_prompt(msg: &InboxRecord) -> QueuedPrompt {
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
    let text = format!("{header}\n\n{}", msg.result_text);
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_request_in_state(
    state: &mut StoreState,
    policy: &SessionControlPolicy,
    request_id: &str,
    status: &str,
    result: Option<Value>,
    error: Option<String>,
    aborted: bool,
    failure_reason: Option<String>,
    result_text: Option<String>,
    clear_slot: bool,
    _from_settle: bool,
) {
    let Some(req) = state.requests.get(request_id).cloned() else {
        return;
    };
    if req.is_terminal() && !clear_slot {
        return;
    }
    let group_id = req.group_id.clone();
    let result_text_value = result_text.or_else(|| {
        result.as_ref().map(|v| match v {
            Value::String(s) => s.clone(),
            other => serde_json::to_string(other).unwrap_or_default(),
        })
    });
    let stored_text = result_text_value
        .as_ref()
        .map(|t| crate::hub::truncate_text(t, policy.max_stored_result_bytes()));
    let stored_result = result.map(|v| {
        let raw = match &v {
            Value::String(s) => s.clone(),
            other => serde_json::to_string(other).unwrap_or_default(),
        };
        if raw.len() > policy.max_stored_result_bytes() {
            Value::String(crate::hub::truncate_text(
                &raw,
                policy.max_stored_result_bytes(),
            ))
        } else {
            v
        }
    });
    if let Some(r) = state.requests.get_mut(request_id) {
        if !r.is_terminal() || status != r.status {
            r.status = status.to_string();
            r.result = stored_result;
            r.result_text = stored_text;
            r.error = error;
            r.aborted = aborted;
            r.failure_reason = failure_reason;
            if r.finished_at.is_none() {
                r.finished_at = Some(now_ms());
            }
        }
        if clear_slot {
            r.slot_active = false;
        }
    }
    aggregate_group_in_state(state, policy, &group_id);
}

pub(crate) fn aggregate_group_in_state(
    state: &mut StoreState,
    policy: &SessionControlPolicy,
    group_id: &str,
) {
    let Some(group) = state.groups.get(group_id).cloned() else {
        return;
    };
    if group.status != "pending" {
        return;
    }
    let reqs: Vec<RequestRecord> = group
        .request_ids
        .iter()
        .filter_map(|id| state.requests.get(id).cloned())
        .collect();
    if reqs.is_empty() {
        return;
    }
    let on_error = group
        .on_target_error
        .as_deref()
        .map(|raw| on_target_error_for(&Some(raw.to_string()), reqs.len()))
        .unwrap_or_else(|| on_target_error_for(&None, reqs.len()));
    let terminal = reqs.iter().filter(|r| r.is_terminal()).count();
    let completed = reqs.iter().filter(|r| r.status == "completed").count();
    let failed = reqs
        .iter()
        .filter(|r| r.is_terminal() && r.status != "completed" && r.status != "cancelled")
        .count();
    let active_or_queued = reqs.len().saturating_sub(terminal);
    let any_failure = reqs
        .iter()
        .find(|r| r.is_terminal() && !matches!(r.status.as_str(), "completed" | "cancelled"));

    let mode = AggregateMode::parse(Some(&group.mode)).unwrap_or_default();
    let quorum = group.quorum.unwrap_or(1);
    let mut terminal_status: Option<&'static str> = None;
    let mut cancel_rest = false;
    if on_error == OnTargetError::FailFast && reqs.len() > 1 && any_failure.is_some() {
        terminal_status = Some("failed");
        cancel_rest = true;
    } else {
        match mode {
            AggregateMode::All => {
                if terminal == reqs.len() {
                    terminal_status = Some(if failed == 0 {
                        "completed"
                    } else if completed == 0 {
                        "failed"
                    } else {
                        "partialFailure"
                    });
                }
            }
            AggregateMode::Any => {
                if completed > 0 {
                    terminal_status = Some("completed");
                    cancel_rest = true;
                } else if terminal == reqs.len() {
                    terminal_status = Some("failed");
                }
            }
            AggregateMode::Quorum => {
                if completed >= quorum {
                    terminal_status = Some(if failed == 0 {
                        "completed"
                    } else {
                        "partialFailure"
                    });
                    cancel_rest = true;
                } else if completed + active_or_queued < quorum {
                    terminal_status = Some("failed");
                    cancel_rest = true;
                } else if terminal == reqs.len() {
                    terminal_status = Some("failed");
                }
            }
        }
    }
    let Some(status) = terminal_status else {
        return;
    };
    if cancel_rest {
        for req_id in &group.request_ids {
            if let Some(r) = state.requests.get(req_id).cloned()
                && !r.is_terminal()
                && let Some(r) = state.requests.get_mut(req_id)
            {
                r.status = "cancelled".into();
                r.failure_reason = Some("group_finished".into());
                r.finished_at = Some(now_ms());
            }
        }
    }
    let final_reqs: Vec<RequestRecord> = group
        .request_ids
        .iter()
        .filter_map(|id| state.requests.get(id).cloned())
        .collect();
    let result_value = group_result_json(&group, status, &final_reqs);
    let mut lines = vec![format!(
        "[dipi request group {}: {}] {}/{} completed",
        group.group_id,
        status,
        final_reqs
            .iter()
            .filter(|r| r.status == "completed")
            .count(),
        final_reqs.len()
    )];
    for r in &final_reqs {
        lines.push(format!(
            "- target {} request {}: {}{}{}",
            r.target_session_id,
            r.request_id,
            r.status,
            r.error
                .as_ref()
                .map(|e| format!(" ({e})"))
                .unwrap_or_default(),
            r.result_text
                .as_ref()
                .map(|t| format!(" — {}", crate::hub::truncate_text(t, 1024)))
                .unwrap_or_default()
        ));
    }
    let result_text = lines.join("\n");
    let mut inbox_id = None;
    if group.owner_session_id.is_some() && group.inbox_id.is_none() {
        let from_session = final_reqs.first().map(|r| r.target_session_id.clone());
        let callback_hops = final_reqs
            .iter()
            .map(|r| r.callback_hops)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        inbox_id = create_inbox_record(
            state,
            policy,
            group.owner_session_id.as_deref(),
            "group_reply",
            from_session,
            final_reqs.first().map(|r| r.request_id.clone()),
            Some(group.group_id.clone()),
            None,
            status,
            &result_text,
            Some(result_value.clone()),
            group.notify,
            callback_hops,
        );
    }
    if let Some(g) = state.groups.get_mut(group_id) {
        g.status = status.to_string();
        g.finished_at = Some(now_ms());
        g.result = Some(result_value);
        g.result_text = Some(result_text);
        if g.inbox_id.is_none() {
            g.inbox_id = inbox_id;
        }
        g.notified = true;
    }
}

pub(crate) fn group_result_json(
    group: &GroupRecord,
    status: &str,
    reqs: &[RequestRecord],
) -> Value {
    json!({
        "groupId": group.group_id,
        "mode": group.mode,
        "status": status,
        "requests": reqs.iter().map(|r| json!({
            "requestId": r.request_id,
            "groupId": r.group_id,
            "sessionId": r.target_session_id,
            "status": r.status,
            "result": r.result,
            "resultText": r.result_text,
            "error": r.error,
            "aborted": r.aborted,
            "failureReason": r.failure_reason,
            "createdAt": r.created_at,
            "deadline": r.deadline,
            "startedAt": r.started_at,
            "finishedAt": r.finished_at,
            "inboxId": r.inbox_id,
        })).collect::<Vec<_>>()
    })
}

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
            let slot = state
                .requests
                .get(&id)
                .map(|r| r.slot_active)
                .unwrap_or(false);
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
                !slot,
                true,
            );
        }
        // Cancel watches owned by or watching the deleted session.
        let watch_ids: Vec<String> = state.watches.keys().cloned().collect();
        for wid in watch_ids {
            let Some(w) = state.watches.get(&wid).cloned() else {
                continue;
            };
            let owned = !session_id.is_empty() && w.owner_session_id.as_deref() == Some(session_id);
            let watching = w.targets.iter().any(|t| {
                (!session_id.is_empty() && t.session_id == session_id)
                    || file_matches(t.session_file.as_deref())
            });
            if owned || watching {
                let result = watch_result(&w, &w.targets, "cancelled");
                if let Some(w) = state.watches.get_mut(&wid) {
                    w.status = "cancelled".into();
                    w.completed_at = Some(now_ms());
                    w.expires_at = now_ms() + WATCH_RETENTION_MS;
                    w.result = Some(result);
                    w.final_notified = true;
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

// Small helper to avoid a circular Hub type in process functions: construct a
// transient Hub wrapper around the existing inner Arc.
pub(crate) trait InnerHubExt {
    fn hub(&self) -> crate::Hub;
}

impl InnerHubExt for Arc<HubInner> {
    fn hub(&self) -> crate::Hub {
        crate::Hub {
            inner: self.clone(),
        }
    }
}

fn inner_hub(inner: &Arc<HubInner>) -> crate::Hub {
    crate::Hub {
        inner: inner.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{GroupRecord, RequestRecord, StoreState};
    use dipi_session_api::{NotifyMode, SessionControlPolicy};

    fn request(id: &str, group: &str, status: &str) -> RequestRecord {
        RequestRecord {
            request_id: id.into(),
            group_id: group.into(),
            owner_session_id: Some("owner".into()),
            target_session_id: format!("target-{id}"),
            status: status.into(),
            slot_active: status == "active",
            seq: 1,
            created_at: now_ms(),
            deadline: now_ms() + 10_000,
            ..Default::default()
        }
    }

    fn group(id: &str, mode: &str, quorum: Option<usize>, ids: &[&str]) -> GroupRecord {
        GroupRecord {
            group_id: id.into(),
            owner_session_id: Some("owner".into()),
            mode: mode.into(),
            quorum,
            notify: NotifyMode::None,
            request_ids: ids.iter().map(|s| s.to_string()).collect(),
            status: "pending".into(),
            created_at: now_ms(),
            deadline: now_ms() + 10_000,
            ..Default::default()
        }
    }

    #[test]
    fn group_aggregation_modes_and_cancellation() {
        let policy = SessionControlPolicy::default();
        // all: one completed + one error -> partialFailure with inbox.
        let mut state = StoreState::default();
        state
            .groups
            .insert("g-all".into(), group("g-all", "all", None, &["r1", "r2"]));
        state
            .requests
            .insert("r1".into(), request("r1", "g-all", "completed"));
        state
            .requests
            .insert("r2".into(), request("r2", "g-all", "error"));
        aggregate_group_in_state(&mut state, &policy, "g-all");
        assert_eq!(state.groups["g-all"].status, "partialFailure");
        assert!(state.groups["g-all"].inbox_id.is_some());
        assert_eq!(state.inbox.len(), 1);

        // any: first completed -> completed and other queued cancelled.
        let mut state = StoreState::default();
        state
            .groups
            .insert("g-any".into(), group("g-any", "any", None, &["r1", "r2"]));
        state
            .requests
            .insert("r1".into(), request("r1", "g-any", "completed"));
        state
            .requests
            .insert("r2".into(), request("r2", "g-any", "queued"));
        aggregate_group_in_state(&mut state, &policy, "g-any");
        assert_eq!(state.groups["g-any"].status, "completed");
        assert_eq!(state.requests["r2"].status, "cancelled");
        assert!(!state.requests["r2"].slot_active);

        // quorum: 2/3 reached with a failed target -> partialFailure.
        let mut state = StoreState::default();
        state.groups.insert(
            "g-q".into(),
            group("g-q", "quorum", Some(2), &["r1", "r2", "r3"]),
        );
        state
            .requests
            .insert("r1".into(), request("r1", "g-q", "completed"));
        state
            .requests
            .insert("r2".into(), request("r2", "g-q", "completed"));
        state
            .requests
            .insert("r3".into(), request("r3", "g-q", "aborted"));
        aggregate_group_in_state(&mut state, &policy, "g-q");
        assert_eq!(state.groups["g-q"].status, "partialFailure");

        // quorum impossible: cancel remaining queued requests.
        let mut state = StoreState::default();
        state.groups.insert(
            "g-qi".into(),
            group("g-qi", "quorum", Some(3), &["r1", "r2", "r3"]),
        );
        state
            .requests
            .insert("r1".into(), request("r1", "g-qi", "completed"));
        state
            .requests
            .insert("r2".into(), request("r2", "g-qi", "error"));
        state
            .requests
            .insert("r3".into(), request("r3", "g-qi", "queued"));
        aggregate_group_in_state(&mut state, &policy, "g-qi");
        assert_eq!(state.groups["g-qi"].status, "failed");
        assert_eq!(state.requests["r3"].status, "cancelled");

        // fail_fast on failure cancels the remaining queued target.
        let mut state = StoreState::default();
        let mut g = group("g-ff", "all", None, &["r1", "r2"]);
        g.on_target_error = Some("fail_fast".into());
        state.groups.insert("g-ff".into(), g);
        state
            .requests
            .insert("r1".into(), request("r1", "g-ff", "error"));
        state
            .requests
            .insert("r2".into(), request("r2", "g-ff", "queued"));
        aggregate_group_in_state(&mut state, &policy, "g-ff");
        assert_eq!(state.groups["g-ff"].status, "failed");
        assert_eq!(state.requests["r2"].status, "cancelled");
    }

    #[tokio::test]
    async fn recovery_cancels_ephemeral_requests_without_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let agent_dir = root.path().join("agent");
        {
            let store = crate::store::ControlStore::open(&agent_dir).unwrap();
            let now = now_ms();
            store
                .mutate(|state| {
                    state.requests.insert(
                        "ask-ephemeral".into(),
                        RequestRecord {
                            request_id: "ask-ephemeral".into(),
                            group_id: "ask-group".into(),
                            target_session_id: "target".into(),
                            status: "active".into(),
                            slot_active: true,
                            ephemeral: true,
                            prompt_written: false,
                            seq: 1,
                            created_at: now,
                            deadline: now + 10_000,
                            ..Default::default()
                        },
                    );
                    state.groups.insert(
                        "ask-group".into(),
                        GroupRecord {
                            group_id: "ask-group".into(),
                            request_ids: vec!["ask-ephemeral".into()],
                            status: "pending".into(),
                            mode: "all".into(),
                            created_at: now,
                            deadline: now + 10_000,
                            ..Default::default()
                        },
                    );
                    state.requests.insert(
                        "durable-queued".into(),
                        RequestRecord {
                            request_id: "durable-queued".into(),
                            group_id: "durable-group".into(),
                            target_session_id: "target".into(),
                            status: "active".into(),
                            slot_active: true,
                            prompt_written: false,
                            seq: 2,
                            created_at: now,
                            deadline: now + 10_000,
                            ..Default::default()
                        },
                    );
                    state.groups.insert(
                        "durable-group".into(),
                        GroupRecord {
                            group_id: "durable-group".into(),
                            request_ids: vec!["durable-queued".into()],
                            status: "pending".into(),
                            mode: "all".into(),
                            created_at: now,
                            deadline: now + 10_000,
                            ..Default::default()
                        },
                    );
                    Ok(())
                })
                .unwrap();
        }
        let hub = crate::Hub::new(crate::HubConfig {
            default_agent_dir: Some(agent_dir),
            ..Default::default()
        })
        .await
        .unwrap();
        let snap = hub.control_store().snapshot();
        let ephemeral = &snap.requests["ask-ephemeral"];
        assert_eq!(ephemeral.status, "cancelled");
        assert!(!ephemeral.slot_active);
        assert_eq!(
            ephemeral.failure_reason.as_deref(),
            Some("server_restarted")
        );
        assert_eq!(snap.groups["ask-group"].status, "cancelled");
        let durable = &snap.requests["durable-queued"];
        assert_eq!(durable.status, "queued");
        assert!(!durable.slot_active);
        assert_eq!(snap.groups["durable-group"].status, "pending");
        hub.shutdown();
    }
}
