use super::*;

impl Hub {
    pub(crate) async fn control_reply(
        &self,
        req: &Requester,
        submission: ReplySubmission,
    ) -> Result<ReplyReceipt, ControlError> {
        let Requester::Agent { session_id, .. } = req else {
            return Err(ControlError::forbidden(
                "Users cannot submit session_reply for a target session",
            ));
        };
        self.policy_action_allowed(req, "reply")?;
        let request_id = submission.request_id.trim();
        if request_id.is_empty() {
            return Err(ControlError::invalid_argument("requestId is required"));
        }
        let raw_result = match &submission.result {
            Value::String(s) => s.clone(),
            other => serde_json::to_string(other).unwrap_or_default(),
        };
        if raw_result.len() > self.inner.policy.max_stored_result_bytes() {
            return Err(ControlError::new(
                "payload_too_large",
                format!(
                    "Reply result exceeds maximum size of {} bytes",
                    self.inner.policy.max_stored_result_bytes()
                ),
            ));
        }
        let mut duplicate = false;
        self.inner.store.mutate(|state| {
            let Some(request) = state.requests.get(request_id).cloned() else {
                return Err(ControlError::new("request_not_found", "Request not found"));
            };
            if request.target_session_id != *session_id {
                return Err(ControlError::forbidden(
                    "Only the active target session may reply to this request",
                ));
            }
            if let Some(existing) = &request.explicit_reply {
                if existing == &submission.result {
                    duplicate = true;
                    return Ok(());
                }
                return Err(ControlError::new(
                    "request_already_finalized",
                    "Request already finalized with a different result",
                ));
            }
            if request.is_terminal() {
                return Err(ControlError::new(
                    "request_already_finalized",
                    "Request already finalized",
                ));
            }
            if !request.slot_active || request.status != "active" {
                return Err(ControlError::new(
                    "request_not_active",
                    "Request is not active on this target",
                ));
            }
            if let Some(r) = state.requests.get_mut(request_id) {
                r.explicit_reply = Some(submission.result.clone());
            }
            finalize_request_in_state(
                state,
                &self.inner.policy,
                request_id,
                "completed",
                Some(submission.result.clone()),
                None,
                false,
                None,
                Some(raw_result.clone()),
                false,
                false,
            );
            Ok(())
        })?;
        self.notify_control();
        Ok(ReplyReceipt {
            request_id: request_id.to_string(),
            accepted: true,
            duplicate,
        })
    }
}
