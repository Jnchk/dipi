use super::*;

pub(crate) async fn process_watches(inner: &Arc<HubInner>) -> Result<(), ControlError> {
    let pending: Vec<WatchRecord> = inner.store.with_state(|state| {
        state
            .watches
            .values()
            .filter(|w| w.is_pending())
            .cloned()
            .collect()
    });
    for watch in pending {
        evaluate_watch(inner, &watch.watch_id).await?;
    }
    Ok(())
}

pub(crate) async fn evaluate_watch(
    inner: &Arc<HubInner>,
    watch_id: &str,
) -> Result<(), ControlError> {
    let Some(watch) = inner
        .store
        .with_state(|state| state.watches.get(watch_id).cloned())
    else {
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

pub(crate) fn on_target_error_for(raw: &Option<String>, target_count: usize) -> OnTargetError {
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

pub(crate) fn watch_notice_text(watch_id: &str, result: &WatchResult) -> String {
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
pub(crate) fn create_watch_inbox(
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
