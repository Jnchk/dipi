use super::*;

impl TuiApp {
    pub(crate) fn compaction_statuses_match(
        a: Option<&CompactionStatus>,
        b: Option<&CompactionStatus>,
    ) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.reason == b.reason
                    && a.status == b.status
                    && a.tokens_before == b.tokens_before
                    && a.tokens_after == b.tokens_after
                    && a.error_message == b.error_message
            }
            _ => false,
        }
    }

    pub(crate) fn set_compaction_status(&mut self, status: Option<CompactionStatus>) {
        if Self::compaction_statuses_match(self.compaction_status.as_ref(), status.as_ref()) {
            return;
        }
        let was_running = self
            .compaction_status
            .as_ref()
            .is_some_and(|status| status.status == "running");
        let was_compacting = self.is_compacting();
        if was_running
            && let Some(new_status) = &status
            && let Some((message, cancelled)) = compaction_failure_text(new_status)
        {
            self.entries
                .push(Entry::CompactionFailure { message, cancelled });
        }
        self.compaction_status = status;
        if was_compacting != self.is_compacting() {
            self.sidebar_dirty = true;
        }
        self.transcript_dirty = true;
        self.dirty = true;
    }

    pub(crate) fn apply_compaction_status(&mut self, status: &CompactionStatus) {
        self.set_compaction_status(Some(status.clone()));
    }
}
