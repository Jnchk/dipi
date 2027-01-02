use super::records::*;
use super::*;

impl Hub {
    pub(crate) async fn control_request(
        &self,
        req: &Requester,
        spec: RequestSpec,
    ) -> Result<RequestReceipt, ControlError> {
        self.policy_action_allowed(req, "request")?;
        if spec.requests.is_empty() {
            return Err(ControlError::invalid_argument(
                "session_request requires at least one target",
            ));
        }
        let max_targets = self.inner.policy.max_request_group_targets();
        if spec.requests.len() > max_targets {
            return Err(ControlError::new(
                "too_many_targets",
                format!("Too many request targets (max {max_targets})"),
            ));
        }
        let mut seen = HashSet::new();
        for target in &spec.requests {
            if !seen.insert(target.session_id.clone()) {
                return Err(ControlError::invalid_argument(format!(
                    "Duplicate request target: {}",
                    target.session_id
                )));
            }
            if target.message.trim().is_empty() {
                return Err(ControlError::invalid_argument(
                    "Request message cannot be empty",
                ));
            }
            if target.message.len() > self.inner.policy.max_message_bytes() {
                return Err(ControlError::new(
                    "payload_too_large",
                    format!(
                        "Request message exceeds maximum size of {} bytes",
                        self.inner.policy.max_message_bytes()
                    ),
                ));
            }
        }
        let (_, quorum) = parse_aggregate_targets(
            &spec
                .requests
                .iter()
                .map(|r| make_target_spec(&r.session_id))
                .collect::<Vec<_>>(),
            spec.mode,
            spec.quorum,
            spec.requests.len(),
        )?;
        let timeout_ms = parse_timeout(
            spec.timeout_ms,
            300_000,
            self.inner.policy.max_request_ms(),
            "timeoutMs",
        )?;
        let timeout_ms = timeout_ms.min(self.inner.policy.max_request_ms());
        let _ = quorum;
        let owner = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = spec.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden(
                        "Agent cannot specify a different ownerSessionId",
                    ));
                }
                Some(session_id.clone())
            }
            Requester::User => {
                if let Some(owner) = spec.owner_session_id.as_deref() {
                    let Some((_, state)) = self.resolve_live(owner).await else {
                        return Err(ControlError::new(
                            "session_not_live",
                            format!("Owner session is not live: {owner}"),
                        ));
                    };
                    let cwd = state.get("cwd").and_then(Value::as_str).unwrap_or("");
                    if !self.policy_target_allowed(req, owner, cwd) {
                        return Err(ControlError::forbidden("Owner session is not allowed"));
                    }
                }
                spec.owner_session_id.clone()
            }
        };
        let mut target_info = HashMap::new();
        let mut chain = Vec::new();
        let mut depth = 0u32;
        let mut base_hops = 0u32;
        for (idx, target) in spec.requests.iter().enumerate() {
            let (entry, state) = self
                .check_target(req, "request", &target.session_id, true)
                .await?;
            if idx == 0 && req.is_agent() {
                let (c, d, h) = self
                    .check_sync_chain(req, &target.session_id, "request")
                    .await?;
                chain = c;
                depth = d;
                base_hops = h;
            } else if req.is_agent() {
                // Target-specific cycle check while keeping the same root chain.
                let _ = self
                    .check_sync_chain(req, &target.session_id, "request")
                    .await?;
            }
            let file = state
                .get("sessionFile")
                .and_then(Value::as_str)
                .map(str::to_string);
            let cwd = state
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            target_info.insert(target.session_id.clone(), (file, cwd));
            let _ = entry;
        }
        let idempotency_key = spec.idempotency_key.as_ref().map(|key| match req {
            Requester::Agent { session_id, .. } => format!("agent:{session_id}:{key}"),
            Requester::User => format!("user:{key}"),
        });
        if let Some(key) = &idempotency_key {
            let snapshot = self.inner.store.snapshot();
            if let Some(group_id) = snapshot.dedup_idempotency.get(key)
                && let Some(group) = snapshot.groups.get(group_id)
            {
                let requests: Vec<dipi_session_api::RequestItemReceipt> = group
                    .request_ids
                    .iter()
                    .filter_map(|id| snapshot.requests.get(id))
                    .map(|r| dipi_session_api::RequestItemReceipt {
                        session_id: r.target_session_id.clone(),
                        request_id: r.request_id.clone(),
                        status: r.status.clone(),
                    })
                    .collect();
                return Ok(RequestReceipt {
                    group_id: group.group_id.clone(),
                    mode: spec.mode,
                    status: "accepted".into(),
                    requests,
                    created_at: group.created_at,
                    deadline: group.deadline,
                    revision: 0,
                });
            }
        }
        let header_body = match req {
            Requester::User => "user".to_string(),
            Requester::Agent { session_id, .. } => {
                let name = self
                    .resolve_live(session_id)
                    .await
                    .and_then(|(_, st)| {
                        st.get("sessionName")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "session".into());
                format!("session {name} ({session_id})")
            }
        };
        let source = RequestSource {
            header_body,
            target_info,
        };
        let source_header = self.source_header(req).await;
        let deadline = now_ms() + timeout_ms as i64;
        let created_at = now_ms();
        let receipt = self.inner.store.mutate(|state| {
            if let Some(key) = &idempotency_key
                && let Some(group_id) = state.dedup_idempotency.get(key).cloned()
                && let Some(group) = state.groups.get(&group_id)
            {
                let requests: Vec<dipi_session_api::RequestItemReceipt> = group
                    .request_ids
                    .iter()
                    .filter_map(|id| state.requests.get(id))
                    .map(|r| dipi_session_api::RequestItemReceipt {
                        session_id: r.target_session_id.clone(),
                        request_id: r.request_id.clone(),
                        status: r.status.clone(),
                    })
                    .collect();
                return Ok(RequestReceipt {
                    group_id: group.group_id.clone(),
                    mode: spec.mode,
                    status: "accepted".into(),
                    requests,
                    created_at: group.created_at,
                    deadline: group.deadline,
                    revision: 0,
                });
            }
            if let Requester::Agent { session_id, .. } = req {
                let pending = state
                    .requests
                    .values()
                    .filter(|r| {
                        r.requester_session_id.as_deref() == Some(session_id.as_str())
                            && !r.is_terminal()
                    })
                    .count();
                if pending >= self.inner.policy.max_pending_requests_per_session() {
                    return Err(ControlError::new(
                        "request_limit",
                        format!(
                            "Pending request limit reached (max {})",
                            self.inner.policy.max_pending_requests_per_session()
                        ),
                    ));
                }
            }
            let (group, requests) = self.make_request_records(
                state,
                req,
                &spec,
                owner.clone(),
                chain.clone(),
                depth,
                base_hops.saturating_add(1),
                deadline,
                &source_header,
                &source,
            )?;
            // Store caller callback_hops base separately for prompt propagation:
            // request prompt sees caller's hops; reply notification adds +1.
            for mut r in requests {
                r.callback_hops = base_hops;
                state.requests.insert(r.request_id.clone(), r);
            }
            let mut group = group;
            group.deadline = deadline;
            group.created_at = created_at;
            if let Some(key) = &idempotency_key {
                state
                    .dedup_idempotency
                    .insert(key.clone(), group.group_id.clone());
                state.dedup_created_at.insert(key.clone(), created_at);
            }
            let receipt = RequestReceipt {
                group_id: group.group_id.clone(),
                mode: spec.mode,
                status: "accepted".into(),
                requests: group
                    .request_ids
                    .iter()
                    .filter_map(|id| state.requests.get(id))
                    .map(|r| dipi_session_api::RequestItemReceipt {
                        session_id: r.target_session_id.clone(),
                        request_id: r.request_id.clone(),
                        status: "queued".into(),
                    })
                    .collect(),
                created_at: group.created_at,
                deadline: group.deadline,
                revision: 0,
            };
            state.groups.insert(group.group_id.clone(), group);
            Ok(receipt)
        })?;
        self.notify_control();
        self.sync_leases().await;
        Ok(receipt)
    }

    pub(crate) async fn control_request_status(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<Value, ControlError> {
        let snapshot = self.inner.store.snapshot();
        if let Some(id) = query.request_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(request) = snapshot.requests.get(id) else {
                return Err(ControlError::new("request_not_found", "Request not found"));
            };
            if let Requester::Agent { session_id, .. } = req
                && request.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request belongs to another session",
                ));
            }
            return Ok(request_json(request, &snapshot));
        }
        if let Some(id) = query.group_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(group) = snapshot.groups.get(id) else {
                return Err(ControlError::new(
                    "request_not_found",
                    "Request group not found",
                ));
            };
            if let Requester::Agent { session_id, .. } = req
                && group.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request group belongs to another session",
                ));
            }
            return Ok(group_json(group, &snapshot));
        }
        Err(ControlError::invalid_argument(
            "session_request_status requires requestId or groupId",
        ))
    }

    pub(crate) async fn control_request_cancel(
        &self,
        req: &Requester,
        query: RequestStatusQuery,
    ) -> Result<RequestCancelReceipt, ControlError> {
        let snapshot = self.inner.store.snapshot();
        if let Some(request_id) = query.request_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(request) = snapshot.requests.get(request_id) else {
                return Err(ControlError::new("request_not_found", "Request not found"));
            };
            if let Requester::Agent { session_id, .. } = req
                && request.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request belongs to another session",
                ));
            }
            let cancelled = self.inner.store.mutate(|state| {
                let Some(r) = state.requests.get_mut(request_id) else {
                    return Ok(false);
                };
                if r.is_terminal() {
                    return Ok(r.status == "cancelled");
                }
                r.status = "cancelled".into();
                r.failure_reason = Some("cancelled".into());
                r.finished_at = Some(now_ms());
                let gid = r.group_id.clone();
                let mut aggregate = false;
                if let Some(g) = state.groups.get_mut(&gid) {
                    let all_cancelled = g.request_ids.iter().all(|id| {
                        state
                            .requests
                            .get(id)
                            .is_some_and(|rr| rr.status == "cancelled")
                    });
                    if g.status == "pending" && all_cancelled {
                        g.status = "cancelled".into();
                        g.finished_at = Some(now_ms());
                        g.cancelled = true;
                        g.notified = true;
                    } else if g.status == "pending" {
                        aggregate = true;
                    }
                }
                if aggregate {
                    crate::engine::aggregate_group_in_state(state, &self.inner.policy, &gid);
                }
                Ok(true)
            })?;
            self.notify_control();
            return Ok(RequestCancelReceipt {
                request_id: Some(request_id.to_string()),
                group_id: None,
                cancelled,
                affected: if cancelled {
                    vec![request_id.to_string()]
                } else {
                    Vec::new()
                },
            });
        }
        if let Some(group_id) = query.group_id.as_deref().filter(|s| !s.is_empty()) {
            let Some(group) = snapshot.groups.get(group_id) else {
                return Err(ControlError::new(
                    "request_not_found",
                    "Request group not found",
                ));
            };
            if let Requester::Agent { session_id, .. } = req
                && group.requester_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Request group belongs to another session",
                ));
            }
            let affected = self.inner.store.mutate(|state| {
                let mut affected = Vec::new();
                let ids = state
                    .groups
                    .get(group_id)
                    .map(|g| g.request_ids.clone())
                    .unwrap_or_default();
                for id in ids {
                    if let Some(r) = state.requests.get_mut(&id)
                        && !r.is_terminal()
                    {
                        r.status = "cancelled".into();
                        r.failure_reason = Some("cancelled".into());
                        r.finished_at = Some(now_ms());
                        affected.push(id);
                    }
                }
                if let Some(g) = state.groups.get_mut(group_id)
                    && g.status == "pending"
                {
                    g.status = "cancelled".into();
                    g.finished_at = Some(now_ms());
                    g.cancelled = true;
                    g.notified = true;
                }
                Ok(affected)
            })?;
            self.notify_control();
            return Ok(RequestCancelReceipt {
                request_id: None,
                group_id: Some(group_id.to_string()),
                cancelled: true,
                affected,
            });
        }
        Err(ControlError::invalid_argument(
            "session_request_cancel requires requestId or groupId",
        ))
    }

    pub(crate) async fn cancel_internal_request(&self, request_id: &str) {
        let _ = self.inner.store.mutate(|state| {
            if let Some(r) = state.requests.get_mut(request_id)
                && !r.is_terminal()
            {
                r.status = "cancelled".into();
                r.failure_reason = Some("ask_cancelled".into());
                r.finished_at = Some(now_ms());
                let gid = r.group_id.clone();
                if let Some(g) = state.groups.get_mut(&gid)
                    && g.status == "pending"
                {
                    g.status = "cancelled".into();
                    g.finished_at = Some(now_ms());
                    g.cancelled = true;
                    g.notified = true;
                }
            }
            Ok(())
        });
        self.notify_control();
    }
}
