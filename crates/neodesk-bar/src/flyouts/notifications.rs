// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Notification Centre flyout hanging under the bar's bell icon.
//!
//! Built on [`super::frame::Menu`] so it shares the bar flyouts' frosted glass, theme recolouring, search filter,
//! keyboard navigation, hover stability and click-outside dismissal.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use neodesk_services::notifications::{StateSnapshot, WireNotification, relative_age};

use super::frame::{Anchor, Column, Item, Menu, MenuSpec, Section, cells, label};
use crate::notifications::Notifications;

/// The flyout's layer namespace.
pub const NAME: &str = "notifications-menu";
const TITLE: &str = "Notifications";
const PLACEHOLDER: &str = "Filter Notifications…";
/// Table columns: app name, summary/detail, relative age.
pub const COLUMNS: [Column; 3] =
    [Column::name("app"), Column::dim("summary").with_max_chars(24), Column::dim_end("age")];
const DETAIL_MAX: usize = 34;

fn now_unix_s() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_secs()).ok()).unwrap_or(0)
}

fn truncate(text: &str, max: usize) -> String {
    let single: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single.chars();
    let taken: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() { format!("{taken}…") } else { taken }
}

fn note_summary(note: &WireNotification) -> String {
    let summary = if note.summary.is_empty() { "Untitled Notification" } else { note.summary.as_str() };
    if note.body.is_empty() {
        truncate(summary, DETAIL_MAX)
    } else {
        truncate(&format!("{summary} — {}", note.body), DETAIL_MAX)
    }
}

/// Build the Notification Centre sections for `snapshot` at `now_s`.
#[must_use]
pub fn build_sections(snapshot: &StateSnapshot, now_s: i64, notifications: &Rc<Notifications>) -> Vec<Section> {
    let mut sections = Vec::new();

    // Controls section: Do Not Disturb + quick bulk actions.
    let mut controls = Section::new("CONTROLS", None);
    let dnd_next = !snapshot.dnd;
    let n_dnd = Rc::clone(notifications);
    controls.items.push(
        Item::new(
            cells(&[
                ("app", "Do not disturb"),
                ("summary", if snapshot.dnd { "Muted — kept in history" } else { "Showing popups" }),
                ("age", if snapshot.dnd { "On" } else { "Off" }),
            ]),
            Some(Rc::new(move || n_dnd.set_dnd(dnd_next))),
        )
        .active(snapshot.dnd)
        .key("dnd"),
    );

    if !snapshot.active.is_empty() {
        let n_dismiss = Rc::clone(notifications);
        let count = snapshot.active.len();
        controls.items.push(
            Item::new(
                cells(&[("app", "Dismiss popups"), ("summary", &format!("{count} on screen")), ("age", "")]),
                Some(Rc::new(move || n_dismiss.dismiss_all())),
            )
            .key("dismiss-all"),
        );
    }

    if !snapshot.history.is_empty() {
        let n_clear = Rc::clone(notifications);
        let count = snapshot.history.len();
        controls.items.push(
            Item::new(
                cells(&[("app", "Clear all"), ("summary", &format!("{count} in history")), ("age", "")]),
                Some(Rc::new(move || n_clear.clear_history())),
            )
            .key("clear-all"),
        );
    }
    sections.push(controls);

    // Active notifications currently on screen.
    if !snapshot.active.is_empty() {
        let mut active = Section::new("ACTIVE", None);
        for note in &snapshot.active {
            let id = note.id;
            let has_default = note.actions.iter().any(|a| a.key == "default");
            let n = Rc::clone(notifications);
            let app = if note.app_name.is_empty() { "Notification" } else { note.app_name.as_str() };
            active.items.push(
                Item::new(
                    cells(&[
                        ("app", app),
                        ("summary", &note_summary(note)),
                        ("age", &relative_age(note.timestamp_s, now_s)),
                    ]),
                    Some(Rc::new(move || {
                        if has_default {
                            n.invoke_action(id, "default");
                        } else {
                            n.dismiss(id);
                        }
                    })),
                )
                .active(!note.read)
                .key(&format!("active-{id}")),
            );
        }
        sections.push(active);
    }

    // History section (newest first).
    let mut recent = Section::new("RECENT", None);
    if snapshot.history.is_empty() {
        recent.items.push(Item::new(label("No notifications"), None).key("empty"));
    } else {
        for note in &snapshot.history {
            let id = note.id;
            let n = Rc::clone(notifications);
            let app = if note.app_name.is_empty() { "Notification" } else { note.app_name.as_str() };
            recent.items.push(
                Item::new(
                    cells(&[
                        ("app", app),
                        ("summary", &note_summary(note)),
                        ("age", &relative_age(note.timestamp_s, now_s)),
                    ]),
                    Some(Rc::new(move || n.remove_history(id))),
                )
                .active(!note.read)
                .key(&format!("history-{id}")),
            );
        }
    }
    sections.push(recent);
    sections
}

/// The Notification Centre flyout; updates live while open.
pub struct NotificationsFlyout {
    notifications: Rc<Notifications>,
    /// The underlying frosted-glass flyout menu.
    pub menu: Menu,
    listener: Cell<Option<u64>>,
    ticker: Cell<Option<glib::SourceId>>,
}

impl NotificationsFlyout {
    /// Build the Notification Centre flyout anchored to `anchor`.
    #[must_use]
    pub fn new(notifications: Rc<Notifications>, anchor: Option<Anchor>) -> Rc<Self> {
        let initial = notifications.current().unwrap_or_default();
        let mut spec =
            MenuSpec::new(TITLE, PLACEHOLDER, &COLUMNS, build_sections(&initial, now_unix_s(), &notifications));
        spec.settings_page = Some("notifications");
        let flyout = Rc::new(Self {
            notifications,
            menu: Menu::new(NAME, anchor, spec),
            listener: Cell::new(None),
            ticker: Cell::new(None),
        });
        let weak = Rc::downgrade(&flyout);
        flyout.menu.flyout().on_close(Rc::new(move |action| {
            if let Some(f) = weak.upgrade() {
                if let Some(key) = f.listener.take() {
                    f.notifications.listeners.remove(key);
                }
                if let Some(source) = f.ticker.take() {
                    source.remove();
                }
            }
            if let Some(action) = action {
                action();
            }
        }));
        flyout
    }

    /// Show the Notification Centre, mark unread notifications as read, and follow live updates while open.
    pub fn open(self: &Rc<Self>) {
        self.notifications.mark_read();
        let weak = Rc::downgrade(self);
        let key = self.notifications.listeners.add(Rc::new(move || {
            if let Some(f) = weak.upgrade() {
                f.refresh();
            }
        }));
        self.listener.set(Some(key));
        if let Some(old) = self.ticker.take() {
            old.remove();
        }
        let weak_tick = Rc::downgrade(self);
        let source = glib::timeout_add_seconds_local(30, move || {
            if let Some(f) = weak_tick.upgrade() {
                f.refresh();
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        self.ticker.set(Some(source));
        self.menu.open();
    }

    fn refresh(&self) {
        let snapshot = self.notifications.current().unwrap_or_default();
        self.menu.update(&build_sections(&snapshot, now_unix_s(), &self.notifications), &[], None);
    }
}
