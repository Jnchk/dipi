use super::records::*;
use super::*;

impl Hub {
    pub(crate) async fn control_inbox_list(
        &self,
        req: &Requester,
        filter: InboxFilter,
    ) -> Result<InboxPage, ControlError> {
        self.policy_action_allowed(req, "inbox")?;
        let owner_filter = match req {
            Requester::Agent { session_id, .. } => {
                if let Some(owner) = filter.owner_session_id.as_deref()
                    && owner != session_id
                {
                    return Err(ControlError::forbidden("Inbox belongs to another session"));
                }
                Some(session_id.clone())
            }
            // Authenticated User callers may inspect the whole inbox or
            // explicitly filter to one owner; Agent callers are always pinned
            // to their own session above.
            Requester::User => filter.owner_session_id.clone(),
        };
        let snapshot = self.inner.store.snapshot();
        let filtered: Vec<&InboxRecord> = snapshot
            .inbox
            .iter()
            .filter(|m| {
                if let Some(owner) = &owner_filter
                    && m.owner_session_id.as_deref() != Some(owner.as_str())
                {
                    return false;
                }
                if owner_filter.is_none() && m.owner_session_id.is_none() {
                    return false;
                }
                !filter.unread_only || m.unread
            })
            .collect();
        let total = filtered.len();
        let limit = filter.limit.unwrap_or(50).min(200);
        let offset = filter.offset.unwrap_or(0);
        let messages: Vec<InboxSummary> = filtered
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(inbox_summary)
            .collect();
        let has_more = offset.saturating_add(messages.len()) < total;
        Ok(InboxPage {
            messages,
            total,
            has_more,
        })
    }

    pub(crate) async fn control_inbox_read(
        &self,
        req: &Requester,
        inbox_id: &str,
    ) -> Result<InboxMessage, ControlError> {
        self.policy_action_allowed(req, "inbox")?;
        // Read and mark unread=false atomically.
        self.inner.store.mutate(|state| {
            let Some(pos) = state.inbox.iter().position(|m| m.inbox_id == inbox_id) else {
                return Err(ControlError::new(
                    "inbox_not_found",
                    "Inbox message not found",
                ));
            };
            let owner = state.inbox[pos].owner_session_id.clone();
            if let Requester::Agent { session_id, .. } = req
                && owner.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Inbox message belongs to another session",
                ));
            }
            state.inbox[pos].unread = false;
            Ok(inbox_message(&state.inbox[pos]))
        })
    }

    pub(crate) async fn control_inbox_ack(
        &self,
        req: &Requester,
        inbox_id: &str,
    ) -> Result<AckReceipt, ControlError> {
        self.policy_action_allowed(req, "inbox")?;
        self.inner.store.mutate(|state| {
            let Some(msg) = state.inbox.iter_mut().find(|m| m.inbox_id == inbox_id) else {
                return Err(ControlError::new(
                    "inbox_not_found",
                    "Inbox message not found",
                ));
            };
            if let Requester::Agent { session_id, .. } = req
                && msg.owner_session_id.as_deref() != Some(session_id.as_str())
            {
                return Err(ControlError::forbidden(
                    "Inbox message belongs to another session",
                ));
            }
            msg.acked = true;
            msg.unread = false;
            if !msg.delivered {
                // Acking a queued/offline notification archives it permanently;
                // it must not be auto-injected later when the owner becomes live.
                msg.delivery_status = "acked".into();
            }
            Ok(())
        })?;
        self.notify_control();
        Ok(AckReceipt {
            inbox_id: inbox_id.to_string(),
            acked: true,
        })
    }
}
