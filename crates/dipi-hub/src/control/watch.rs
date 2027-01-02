use super::records::*;
use super::*;

impl Hub {
    pub(crate) async fn control_watch(
        &self,
        req: &Requester,
        request: WatchRequest,
    ) -> Result<WatchResult, ControlError> {
        self.policy_action_allowed(req, "watch")?;
        if request.targets.is_empty() {
            return Err(ControlError::invalid_argument(
                "session_watch requires at least one target",
            ));
        }
        let max_targets = self.inner.policy.max_watch_targets_per_watch();
        if request.targets.len() > max_targets {
            return Err(ControlError::new(
                "too_many_targets",
                format!("Too many watch targets (max {max_targets})"),
            ));
        }
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for target in &request.targets {
            if !seen.insert(target.session_id.clone()) {
                continue;
            }
            unique.push(target.clone());
        }
        let (_, quorum) =
            parse_aggregate_targets(&unique, request.mode, request.quorum, unique.len())?;
        let timeout_ms = parse_timeout(
            request.timeout_ms,
            300_000,
            self.inner.policy.max_watch_ms(),
            "timeoutMs",
        )?;
        let on_error = OnTargetError::parse(
            request.on_target_error.map(|v| match v {
                OnTargetError::FailFast => "fail_fast",
                OnTargetError::Continue => "continue",
            }),
            unique.len(),
        )?;
        let owner = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = request.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden(
                        "Agent cannot specify a different notifySessionId",
                    ));
                }
                Some(session_id.clone())
            }
            Requester::User => request.owner_session_id.clone(),
        };
        if let Some(owner_id) = owner.as_deref() {
            if let Some((_, st)) = self.resolve_live(owner_id).await {
                let cwd = st.get("cwd").and_then(Value::as_str).unwrap_or("");
                // An Agent's implicit notify owner is its own session; the
                // allowedTargets policy applies to watched targets (checked
                // below), not to self-notification.
                if !req.is_agent() && !self.policy_target_allowed(req, owner_id, cwd) {
                    return Err(ControlError::forbidden("Notify session is not allowed"));
                }
            } else if request.owner_session_id.is_some() {
                return Err(ControlError::new(
                    "session_not_live",
                    format!("Notify session is not live: {owner_id}"),
                ));
            }
        }
        let (_, _, caller_hops) = self.caller_origin(req).await;
        if req.is_agent() && caller_hops >= self.inner.policy.max_callback_hops() {
            return Err(ControlError::new(
                "max_callback_hops_exceeded",
                format!(
                    "Callback hops exceed maximum {}",
                    self.inner.policy.max_callback_hops()
                ),
            ));
        }
        let mut targets = Vec::new();
        for target in &unique {
            let (entry, state) = self
                .check_target(req, "watch", &target.session_id, true)
                .await?;
            let summary = self.live_summary(&entry).await;
            let baseline_revision = entry.session.revision();
            let baseline_message_count = summary
                .get("messageCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let condition = target_condition(
                request.until,
                target,
                &summary,
                entry.session.is_streaming(),
                entry
                    .session
                    .is_compacting
                    .load(std::sync::atomic::Ordering::SeqCst),
                entry.session.pending_count().await,
                baseline_revision,
                baseline_revision,
                baseline_message_count,
            );
            targets.push(WatchTargetRecord {
                session_id: target.session_id.clone(),
                session_file: state
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                session_cwd: state
                    .get("cwd")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                baseline_revision,
                baseline_message_count,
                baseline_error_seq: entry.session.error_seq(),
                baseline_abort_seq: entry.session.abort_seq(),
                since_revision: target.since_revision,
                since_message_count: target.since_message_count,
                status: if condition {
                    "satisfied".into()
                } else {
                    "active".into()
                },
                revision: baseline_revision,
                state: summary.clone(),
                last_assistant_text_preview: summary
                    .get("lastAssistantTextPreview")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                error: None,
                aborted: false,
                abnormal_notified: false,
            });
        }
        let satisfied = targets.iter().filter(|t| t.status == "satisfied").count();
        let active = targets.len().saturating_sub(satisfied);
        let immediate = match request.mode {
            AggregateMode::All => satisfied == targets.len(),
            AggregateMode::Any => satisfied > 0,
            AggregateMode::Quorum => satisfied >= quorum.unwrap_or(unique.len()),
        };
        let watch_id = uuid::Uuid::new_v4().to_string();
        if immediate {
            let result = WatchResult {
                status: "satisfied".into(),
                watch_id: None,
                mode: request.mode,
                satisfied_count: satisfied,
                targets: targets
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
                    .collect(),
                failed_targets: Vec::new(),
                revision: targets.iter().map(|t| t.revision).max().unwrap_or(0),
            };
            return Ok(result);
        }
        let now = now_ms();
        let timeout_norm = timeout_ms as i64;
        let record = WatchRecord {
            watch_id: watch_id.clone(),
            owner_session_id: owner,
            targets,
            mode: mode_str(request.mode).to_string(),
            quorum,
            until: match request.until {
                dipi_session_api::WaitUntil::Idle => "idle",
                dipi_session_api::WaitUntil::Settled => "settled",
                dipi_session_api::WaitUntil::CompactionDone => "compaction_done",
                dipi_session_api::WaitUntil::RevisionChanged => "revision_changed",
                dipi_session_api::WaitUntil::QuestionPending => "question_pending",
            }
            .to_string(),
            timeout_ms,
            notify: request.notify,
            on_target_error: Some(match on_error {
                OnTargetError::FailFast => "fail_fast".into(),
                OnTargetError::Continue => "continue".into(),
            }),
            callback_hops: caller_hops.saturating_add(1),
            status: "pending".into(),
            created_at: now,
            deadline: now + timeout_norm,
            completed_at: None,
            expires_at: now + timeout_norm + 5 * 60 * 1000,
            result: None,
            inbox_id: None,
            final_notified: false,
        };
        let result_for_return = WatchResult {
            status: "pending".into(),
            watch_id: Some(watch_id.clone()),
            mode: request.mode,
            satisfied_count: satisfied,
            targets: record
                .targets
                .iter()
                .map(|t| WatchTargetResult {
                    session_id: t.session_id.clone(),
                    status: t.status.clone(),
                    state: t.state.clone(),
                    revision: t.revision,
                    last_assistant_text_preview: t.last_assistant_text_preview.clone(),
                    error: None,
                    aborted: false,
                })
                .collect(),
            failed_targets: Vec::new(),
            revision: record.targets.iter().map(|t| t.revision).max().unwrap_or(0),
        };
        let _ = active;
        self.inner.store.mutate(|state| {
            let owner_id = record.owner_session_id.as_deref();
            let owner_pending = state
                .watches
                .values()
                .filter(|w| {
                    w.is_pending()
                        && owner_id.is_some_and(|o| w.owner_session_id.as_deref() == Some(o))
                })
                .count();
            if owner_id.is_some() && owner_pending >= self.inner.policy.max_watches_per_session() {
                return Err(ControlError::new(
                    "watch_limit",
                    format!(
                        "Active watch limit reached for session (max {})",
                        self.inner.policy.max_watches_per_session()
                    ),
                ));
            }
            let global_pending = state.watches.values().filter(|w| w.is_pending()).count();
            if global_pending >= self.inner.policy.max_watches_global() {
                return Err(ControlError::new(
                    "watch_limit",
                    format!(
                        "Global active watch limit reached (max {})",
                        self.inner.policy.max_watches_global()
                    ),
                ));
            }
            state.watches.insert(watch_id.clone(), record);
            Ok(())
        })?;
        self.notify_control();
        self.sync_leases().await;
        Ok(result_for_return)
    }

    pub(crate) async fn control_watch_cancel(
        &self,
        req: &Requester,
        watch_id: &str,
    ) -> Result<CancelWatchReceipt, ControlError> {
        self.policy_action_allowed(req, "watch_cancel")?;
        let snapshot = self.inner.store.snapshot();
        let Some(watch) = snapshot.watches.get(watch_id) else {
            return Err(ControlError::new("watch_not_found", "Watch not found"));
        };
        if let Requester::Agent { session_id, .. } = req
            && watch.owner_session_id.as_deref() != Some(session_id.as_str())
        {
            return Err(ControlError::forbidden("Watch belongs to another session"));
        }
        let cancelled = self.inner.store.mutate(|state| {
            let Some(w) = state.watches.get_mut(watch_id) else {
                return Ok(false);
            };
            if !w.is_pending() {
                return Ok(true);
            }
            let result = watch_result(w, &w.targets, "cancelled");
            w.status = "cancelled".into();
            w.completed_at = Some(now_ms());
            w.expires_at = now_ms() + 5 * 60 * 1000;
            w.result = Some(result);
            w.final_notified = true;
            Ok(true)
        })?;
        self.notify_control();
        Ok(CancelWatchReceipt {
            watch_id: watch_id.to_string(),
            cancelled,
        })
    }

    pub(crate) async fn control_watch_list(
        &self,
        req: &Requester,
        filter: WatchFilter,
    ) -> Result<Value, ControlError> {
        self.policy_action_allowed(req, "watch_list")?;
        let owner_filter = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = filter.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden("Watch belongs to another session"));
                }
                Some(session_id.clone())
            }
            Requester::User => filter.owner_session_id.clone(),
        };
        let snapshot = self.inner.store.snapshot();
        let mut watches: Vec<&WatchRecord> = snapshot
            .watches
            .values()
            .filter(|w| {
                if let Some(owner) = &owner_filter {
                    w.owner_session_id.as_deref() == Some(owner.as_str())
                } else {
                    true
                }
            })
            .collect();
        watches.sort_by_key(|w| std::cmp::Reverse(w.created_at));
        let limit = filter.limit.unwrap_or(50).min(200);
        let total = watches.len();
        let list: Vec<WatchSummary> = watches
            .into_iter()
            .take(limit)
            .map(|w| WatchSummary {
                watch_id: w.watch_id.clone(),
                owner_session_id: w.owner_session_id.clone(),
                targets: w.targets.iter().map(|t| t.session_id.clone()).collect(),
                mode: AggregateMode::parse(Some(&w.mode)).unwrap_or_default(),
                until: dipi_session_api::WaitUntil::parse(Some(&w.until))
                    .unwrap_or(dipi_session_api::WaitUntil::Idle),
                status: w.status.clone(),
                created_at: w.created_at,
                expires_at: w.expires_at,
                result_summary: w
                    .result
                    .as_ref()
                    .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null),
            })
            .collect();
        Ok(json!({ "watches": list, "total": total }))
    }
}
