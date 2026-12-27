// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Resident Reminders notification scheduler and periodic cloud sync for `neodesk-shell` (`H269`).
//!
//! Polls `$XDG_CACHE_HOME/neodesk/calendar.db` every 15 seconds for due or snooze-expired reminders
//! (both local on-device reminders and synced Google Tasks / Microsoft To Do / Apple iCloud VTODOs)
//! and posts native frosted-glass desktop notifications with interactive **Mark Done**, **Snooze 15m**,
//! and **Dismiss** actions.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gtk::glib;
use neodesk_services::calendar::{CalendarStore, Provider, Reminder, SecretServiceKeyring, sync as cal_sync};
use neodesk_services::notifications::{Action, IncomingNotification, Urgency};

use crate::notifications::NotificationDaemon;

/// Check interval for due / snooze-expired reminders.
const REMINDER_POLL_SECS: u32 = 15;
/// Background cloud calendar & tasks refresh cadence (15 minutes).
const CLOUD_SYNC_SECS: u32 = 900;
/// Default snooze duration when clicking **Snooze 15m** on a reminder notification.
const SNOOZE_SECONDS: i64 = 15 * 60;
/// Reminder toast visibility duration before retiring to Notification Center (20 s).
const REMINDER_TOAST_MS: i32 = 20_000;

/// Resident scheduler owned by `Surfaces` that checks due reminders and syncs calendars in the background.
pub struct ReminderScheduler {
    notifications: Option<NotificationDaemon>,
    poll_source: Option<glib::SourceId>,
    sync_source: Option<glib::SourceId>,
    _sync_running: Arc<AtomicBool>,
}

impl Drop for ReminderScheduler {
    fn drop(&mut self) {
        if let Some(id) = self.poll_source.take() {
            id.remove();
        }
        if let Some(id) = self.sync_source.take() {
            id.remove();
        }
    }
}

impl ReminderScheduler {
    /// Start the periodic reminder notification poller and background calendar sync timer.
    #[must_use]
    pub fn start(notifications: Option<NotificationDaemon>) -> Self {
        let sync_running = Arc::new(AtomicBool::new(false));
        let poll_source = notifications.as_ref().map(|notif| {
            let notif_boot = notif.clone();
            glib::timeout_add_seconds_local_once(2, move || {
                let _ = check_due_reminders(&notif_boot);
            });
            let notif_tick = notif.clone();
            glib::timeout_add_seconds_local(REMINDER_POLL_SECS, move || {
                let _ = check_due_reminders(&notif_tick);
                glib::ControlFlow::Continue
            })
        });
        let sync_flag = Arc::clone(&sync_running);
        let sync_source = Some(glib::timeout_add_seconds_local(CLOUD_SYNC_SECS, move || {
            spawn_background_sync(&sync_flag);
            glib::ControlFlow::Continue
        }));
        Self { notifications, poll_source, sync_source, _sync_running: sync_running }
    }

    /// Trigger an immediate check for due reminders, returning how many notifications were posted.
    #[must_use]
    pub fn check_now(&self) -> usize {
        self.notifications.as_ref().map_or(0, check_due_reminders)
    }
}

fn spawn_background_sync(sync_running: &Arc<AtomicBool>) {
    if sync_running.swap(true, Ordering::SeqCst) {
        return;
    }
    let flag = Arc::clone(sync_running);
    std::thread::spawn(move || {
        if let Ok(mut store) = CalendarStore::open_default()
            && !store.accounts().unwrap_or_default().is_empty()
        {
            let _ = cal_sync::sync_all(&mut store, &SecretServiceKeyring);
        }
        flag.store(false, Ordering::SeqCst);
    });
}

fn now_local_parts() -> (String, String, i64) {
    let epoch = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let Ok(now) = glib::DateTime::now_local() else {
        return (String::new(), "00:00".to_owned(), epoch);
    };
    let date = now.format("%Y-%m-%d").map_or_default(|s| s.to_string());
    let hhmm = now.format("%H:%M").map_or_else(|_| "00:00".to_owned(), |s| s.to_string());
    (date, hhmm, epoch)
}

fn format_due_body(rem: &Reminder) -> String {
    let mut parts = Vec::new();
    if !rem.due_time.is_empty() {
        parts.push(format!("Due {}", rem.due_time));
    } else if !rem.due_date.is_empty() {
        parts.push(format!("Due {}", rem.due_date));
    } else {
        parts.push("Reminder".to_owned());
    }
    if !rem.list_name.is_empty() {
        parts.push(rem.list_name.clone());
    }
    parts.push(rem.provider.label().to_owned());
    parts.join(" \u{00b7} ")
}

/// Maximum individual actionable reminder toasts posted in one check burst before coalescing.
const MAX_INDIVIDUAL_ALERTS: usize = 3;

/// Query SQLite for any active due or snooze-expired reminders and post native interactive notifications.
#[must_use]
pub fn check_due_reminders(notifications: &NotificationDaemon) -> usize {
    let Ok(path) = CalendarStore::default_path() else { return 0 };
    if !path.is_file() {
        return 0;
    }
    let Ok(store) = CalendarStore::open(&path) else { return 0 };
    let (today, hhmm, now_epoch) = now_local_parts();
    if today.is_empty() {
        return 0;
    }
    let due = store.due_reminders(&today, &hhmm, now_epoch).unwrap_or_default();
    let mut marked = Vec::with_capacity(due.len());
    for rem in due {
        if store.mark_reminder_notified(&rem.account_id, &rem.id, now_epoch).is_ok() {
            marked.push(rem);
        }
    }
    if marked.len() <= MAX_INDIVIDUAL_ALERTS {
        for rem in &marked {
            post_reminder_notification(notifications, rem);
        }
        return marked.len();
    }
    let individual = MAX_INDIVIDUAL_ALERTS - 1;
    for rem in &marked[..individual] {
        post_reminder_notification(notifications, rem);
    }
    let overflow = &marked[individual..];
    let preview: Vec<&str> = overflow.iter().take(3).map(|r| r.title.as_str()).collect();
    let body = if overflow.len() > 3 {
        format!("{} and {} more", preview.join(" \u{00b7} "), overflow.len() - 3)
    } else {
        preview.join(" \u{00b7} ")
    };
    notifications.post_local(
        IncomingNotification {
            app_name: "Reminders".to_owned(),
            replaces_id: 0,
            app_icon: "alarm-symbolic".to_owned(),
            summary: format!("{} more reminders due", overflow.len()),
            body,
            actions: Vec::new(),
            urgency: Urgency::Normal,
            progress: None,
            transient: false,
            resident: false,
            desktop_entry: Some("neodesk-settings".to_owned()),
            image_path: None,
            image_data: None,
            synchronous_tag: Some("neodesk-reminder-summary".to_owned()),
            expire_timeout: REMINDER_TOAST_MS,
        },
        None,
    );
    individual + 1
}

fn post_reminder_notification(notifications: &NotificationDaemon, rem: &Reminder) {
    let incoming = IncomingNotification {
        app_name: "Reminders".to_owned(),
        replaces_id: 0,
        app_icon: "alarm-symbolic".to_owned(),
        summary: rem.title.clone(),
        body: format_due_body(rem),
        actions: vec![
            Action { key: "complete".to_owned(), label: "Mark Done".to_owned() },
            Action { key: "snooze15".to_owned(), label: "Snooze 15m".to_owned() },
            Action { key: "dismiss".to_owned(), label: "Dismiss".to_owned() },
        ],
        urgency: Urgency::Normal,
        progress: None,
        transient: false,
        resident: false,
        desktop_entry: Some("neodesk-settings".to_owned()),
        image_path: None,
        image_data: None,
        synchronous_tag: Some(format!("neodesk-reminder-{}", rem.id)),
        expire_timeout: REMINDER_TOAST_MS,
    };

    let rem_cb = rem.clone();
    notifications.post_local(
        incoming,
        Some(Rc::new(move |action_key| {
            let rem = rem_cb.clone();
            match action_key {
                "complete" => {
                    std::thread::spawn(move || {
                        if let Ok(store) = CalendarStore::open_default() {
                            let _ = store.set_reminder_completed(&rem.account_id, &rem.id, true);
                            if matches!(rem.provider, Provider::Google | Provider::Microsoft)
                                && let Some(acc) =
                                    store.accounts().unwrap_or_default().into_iter().find(|a| a.id == rem.account_id)
                                && cal_sync::complete_remote_reminder(&acc, &SecretServiceKeyring, &rem, true).is_ok()
                            {
                                let _ = store.clear_reminder_pending_completion(&rem.account_id, &rem.id);
                            }
                        }
                    });
                }
                "snooze15" => {
                    let until = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
                        .saturating_add(SNOOZE_SECONDS);
                    if let Ok(store) = CalendarStore::open_default() {
                        let _ = store.snooze_reminder(&rem.account_id, &rem.id, until);
                    }
                }
                "dismiss" => {
                    if let Ok(store) = CalendarStore::open_default() {
                        let _ = store.dismiss_reminder(&rem.account_id, &rem.id);
                    }
                }
                _ => {}
            }
        })),
    );
}
