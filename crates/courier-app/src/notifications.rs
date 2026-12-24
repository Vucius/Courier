use courier_proto::{DesktopNotification, NotificationKind, NotificationPolicyState};

#[derive(Default)]
pub(crate) struct NotificationPolicy {
    recent: Vec<NotificationRecord>,
    quiet: bool,
    quiet_until: Option<i64>,
    suppressed_count: u32,
    last_suppressed_at: Option<i64>,
}

struct NotificationRecord {
    key: String,
    created_at: i64,
}

impl NotificationPolicy {
    const DEDUPE_WINDOW_SECONDS: i64 = 30;
    const MAX_RECENT: usize = 64;

    pub(crate) fn should_publish(&mut self, notification: &DesktopNotification) -> bool {
        let now = notification.created_at;
        self.expire_quiet(now);
        if self.is_quiet(now) && notification.kind != NotificationKind::Error {
            self.suppressed_count = self.suppressed_count.saturating_add(1);
            self.last_suppressed_at = Some(now);
            return false;
        }

        self.recent
            .retain(|record| now.saturating_sub(record.created_at) <= Self::DEDUPE_WINDOW_SECONDS);

        let key = notification_key(notification);
        if self.recent.iter().any(|record| record.key == key) {
            return false;
        }

        self.recent.push(NotificationRecord {
            key,
            created_at: now,
        });
        if self.recent.len() > Self::MAX_RECENT {
            let overflow = self.recent.len() - Self::MAX_RECENT;
            self.recent.drain(0..overflow);
        }

        true
    }

    pub(crate) fn set_quiet(&mut self, quiet: bool) {
        self.quiet = quiet;
        self.quiet_until = None;
        if !quiet {
            self.suppressed_count = 0;
            self.last_suppressed_at = None;
        }
    }

    pub(crate) fn set_quiet_for(&mut self, seconds: i64, now: i64) {
        self.quiet = false;
        self.quiet_until = Some(now.saturating_add(seconds.max(0)));
    }

    pub(crate) fn expire_quiet(&mut self, now: i64) {
        if self.quiet_until.is_some_and(|until| until <= now) {
            self.quiet_until = None;
            self.suppressed_count = 0;
            self.last_suppressed_at = None;
        }
    }

    pub(crate) fn is_quiet(&self, now: i64) -> bool {
        self.quiet || self.quiet_until.is_some_and(|until| until > now)
    }

    pub(crate) fn state(&self) -> NotificationPolicyState {
        let now = crate::unix_timestamp();
        let quiet = self.is_quiet(now);
        NotificationPolicyState {
            quiet,
            quiet_until: self.quiet_until.filter(|until| *until > now),
            suppressed_count: self.suppressed_count,
            last_suppressed_at: self.last_suppressed_at,
            reason: if quiet {
                if self.suppressed_count == 0 {
                    match self.quiet_until.filter(|until| *until > now) {
                        Some(until) => format!(
                            "Quiet notifications enabled for remaining {}s",
                            until.saturating_sub(now)
                        ),
                        None => "Quiet notifications enabled".to_string(),
                    }
                } else {
                    format!(
                        "Quiet notifications enabled; {} update(s) suppressed",
                        self.suppressed_count
                    )
                }
            } else {
                "Notifications active".to_string(),
            },
        }
    }
}

pub(crate) fn notification_key(notification: &DesktopNotification) -> String {
    format!(
        "{}:{}:{}",
        notification.id,
        notification.title,
        notification.message_ids.join(",")
    )
}
