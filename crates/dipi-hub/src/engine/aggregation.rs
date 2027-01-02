use super::*;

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
    let cancelled = reqs
        .iter()
        .filter(|r| r.is_terminal() && r.status == "cancelled")
        .count();
    let failed = reqs
        .iter()
        .filter(|r| r.is_terminal() && r.status != "completed" && r.status != "cancelled")
        .count();
    let unsuccessful = failed + cancelled;
    let active_or_queued = reqs.len().saturating_sub(terminal);
    let any_failure = reqs
        .iter()
        .find(|r| r.is_terminal() && !matches!(r.status.as_str(), "completed" | "cancelled"));

    let mode = AggregateMode::parse(Some(&group.mode)).unwrap_or_default();
    let quorum = group.quorum.unwrap_or(1);
    let all_cancelled = terminal == reqs.len() && cancelled == reqs.len();
    let mut terminal_status: Option<&'static str> = None;
    let mut cancel_rest = false;
    if all_cancelled {
        terminal_status = Some("cancelled");
    } else if on_error == OnTargetError::FailFast && reqs.len() > 1 && any_failure.is_some() {
        terminal_status = Some("failed");
        cancel_rest = true;
    } else {
        match mode {
            AggregateMode::All => {
                if terminal == reqs.len() {
                    terminal_status = Some(if unsuccessful == 0 {
                        "completed"
                    } else if completed == 0 && failed == 0 {
                        "cancelled"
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
                    terminal_status = Some(if unsuccessful == 0 {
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
        if status == "cancelled" {
            g.cancelled = true;
            g.notified = true;
        }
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
