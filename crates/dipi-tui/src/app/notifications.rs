use crate::app::TuiApp;
use crate::notifications::{
    Notification, NotificationKey, NotificationLevel, classify_status_notification,
    notification_level_for_info, prune_notification_items, upsert_notification_item,
};
use crate::transcript::Entry;
use dipi_client::presentation::session_text::sanitize_control_chars;

impl TuiApp {
    pub(crate) fn info(&mut self, text: impl Into<String>, level: &'static str) {
        self.entries.push(Entry::Info {
            text: dipi_ai::redact::redact_sensitive(&text.into()),
            level,
        });
        self.transcript_dirty = true;
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn notify_keyed(
        &mut self,
        key: NotificationKey,
        text: impl Into<String>,
        level: &'static str,
    ) {
        let (level, ttl) = notification_level_for_info(level);
        self.push_notification(key, text, level, Some(ttl));
    }
}

impl TuiApp {
    pub(crate) fn notify_action(&mut self, text: impl Into<String>, level: &'static str) {
        self.notify_keyed(NotificationKey::Action, text, level);
    }
}

impl TuiApp {
    pub(crate) fn push_notification(
        &mut self,
        key: NotificationKey,
        text: impl Into<String>,
        level: NotificationLevel,
        ttl: Option<std::time::Duration>,
    ) {
        let expires_at = ttl.map(|ttl| std::time::Instant::now() + ttl);
        upsert_notification_item(
            &mut self.notifications,
            Notification {
                key,
                text: sanitize_control_chars(&dipi_ai::redact::redact_sensitive(&text.into()))
                    .replace('\n', " "),
                level,
                expires_at,
            },
        );
        self.dirty = true;
    }
}

impl TuiApp {
    pub(crate) fn prune_expired_notifications(&mut self) {
        let removed = prune_notification_items(&mut self.notifications, std::time::Instant::now());
        if removed.contains(&NotificationKey::Status) {
            self.status_message.clear();
        }
        if !removed.is_empty() {
            self.dirty = true;
        }
    }
}

impl TuiApp {
    pub(crate) fn next_notification_expiry(&self) -> Option<std::time::Instant> {
        self.notifications
            .iter()
            .filter_map(|notification| notification.expires_at)
            .min()
    }
}

impl TuiApp {
    pub(crate) fn sync_notifications(&mut self) {
        self.prune_expired_notifications();
        // Hover/drag events still update hover_divider/hover_scrollbar and drive
        // divider glyphs and scrollbar highlighting, but no Hover notification
        // hint is emitted for these affordances.
        if self.status_message.is_empty() {
            if let Some(pos) = self
                .notifications
                .iter()
                .position(|notification| notification.key == NotificationKey::Status)
            {
                self.notifications.remove(pos);
                self.dirty = true;
            }
        } else {
            let current = self
                .notifications
                .iter()
                .find(|notification| notification.key == NotificationKey::Status)
                .map(|notification| notification.text.as_str());
            if current != Some(self.status_message.as_str()) {
                let (level, ttl) = classify_status_notification(&self.status_message);
                upsert_notification_item(
                    &mut self.notifications,
                    Notification {
                        key: NotificationKey::Status,
                        text: sanitize_control_chars(&dipi_ai::redact::redact_sensitive(
                            &self.status_message,
                        ))
                        .replace('\n', " "),
                        level,
                        expires_at: Some(std::time::Instant::now() + ttl),
                    },
                );
                self.dirty = true;
            }
        }
    }
}
