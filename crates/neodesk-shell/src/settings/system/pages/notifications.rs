// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Notifications page: do not disturb, position; per-app mute, timeout, history.

use std::rc::Rc;

use neodesk_core::config::{NotificationsConfig, Section as _};

use super::power::int;
use crate::settings::context::Desktop;
use crate::settings::controls::build::{action, choice, rows, toggle};
use crate::settings::controls::{PageSpec, Res, Row, RowAction, Section, always, get, options, set};
use crate::settings::system::backends::notifications::Notifications;

/// Where notifications can appear.
pub const POSITION_LABELS: [(&str, &str); 6] = [
    ("top-right", "Top right"),
    ("top-center", "Top centre"),
    ("top-left", "Top left"),
    ("bottom-right", "Bottom right"),
    ("bottom-center", "Bottom centre"),
    ("bottom-left", "Bottom left"),
];
/// How long notifications stay, in seconds (0: until dismissed).
pub const TIMEOUTS: [i64; 6] = [3, 5, 6, 10, 20, 0];
/// How many notifications the history can keep.
pub const HISTORY_SIZES: [i64; 4] = [5, 10, 20, 50];
/// How many recent notifications the page lists.
pub const HISTORY_SHOWN: usize = 10;

/// The page's settings and their backend.
pub struct NotificationsPage {
    desktop: Rc<Desktop>,
    backend: Rc<Notifications>,
}

impl NotificationsPage {
    /// Bind the page.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>, backend: Notifications) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop), backend: Rc::new(backend) })
    }

    /// NeoDesk's `[notifications]` settings.
    ///
    /// # Errors
    /// The config is not valid.
    pub fn settings(&self) -> Res<NotificationsConfig> {
        Ok(self.desktop.load()?.notifications)
    }

    /// Validate and save a `[notifications]` change (`neodesk-shell` applies it live).
    ///
    /// # Errors
    /// A value is refused, or the config file cannot be written.
    pub fn change(&self, update: impl FnOnce(&mut NotificationsConfig)) -> Res<()> {
        let mut changed = self.settings()?;
        update(&mut changed);
        self.backend.validate(&changed)?;
        for field in NotificationsConfig::fields() {
            let Some(value) = changed.get(field.name) else { continue };
            if self.settings()?.get(field.name).as_ref() != Some(&value) {
                self.desktop.set_config("notifications", field.name, &value)?;
            }
        }
        Ok(())
    }

    /// Apps that sent notifications recently, then muted ones.
    ///
    /// # Errors
    /// The config is not valid.
    pub fn apps(&self) -> Res<Vec<String>> {
        let mut seen: Vec<String> = Vec::new();
        for note in self.backend.history() {
            if !seen.contains(&note.app) {
                seen.push(note.app);
            }
        }
        let muted: Vec<String> = self.settings()?.muted.into_iter().filter(|app| !seen.contains(app)).collect();
        seen.extend(muted);
        Ok(seen)
    }

    /// Each app with Mute or Allow.
    ///
    /// # Errors
    /// The config is not valid.
    pub fn app_rows(self: &Rc<Self>) -> Res<Vec<Row>> {
        let muted = self.settings()?.muted;
        Ok(self
            .apps()?
            .into_iter()
            .map(|app| {
                let is_muted = muted.contains(&app);
                let (page, name) = (Rc::clone(self), app.clone());
                Row::new(
                    &app,
                    if is_muted { "Muted" } else { "Allowed" },
                    vec![RowAction::new(if is_muted { "Allow" } else { "Mute" }, move || page.toggle_app(&name))],
                    "",
                )
            })
            .collect())
    }

    /// Mute or allow one app.
    ///
    /// # Errors
    /// As [`Self::change`].
    pub fn toggle_app(&self, app: &str) -> Res<String> {
        let muted = self.settings()?.muted;
        let now_muted = !muted.iter().any(|a| a == app);
        let updated: Vec<String> = if now_muted {
            muted.into_iter().chain([app.to_owned()]).collect()
        } else {
            muted.into_iter().filter(|a| a != app).collect()
        };
        self.change(|s| s.muted = updated)?;
        Ok(format!("{app} {}", if now_muted { "muted" } else { "allowed" }))
    }

    /// The most recent notifications.
    #[must_use]
    pub fn history_rows(&self) -> Vec<Row> {
        self.backend
            .history()
            .into_iter()
            .take(HISTORY_SHOWN)
            .map(|note| {
                let title = if note.summary.is_empty() { "(no title)".to_owned() } else { note.summary };
                Row::new(&title, &note.app, Vec::new(), "preferences-system-notifications-symbolic")
            })
            .collect()
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let (b1, b2) = (Rc::clone(&self.backend), Rc::clone(&self.backend));
        let (p_pos_read, p_pos_write) = (Rc::clone(self), Rc::clone(self));
        vec![Section::new(
            "Notifications",
            vec![
                toggle(
                    "Do not disturb",
                    always(move || b1.dnd()),
                    set(move |on: bool| b2.set_dnd(on)),
                    "Notifications are kept in the history but not shown",
                ),
                choice(
                    "Position",
                    always(|| options(&POSITION_LABELS)),
                    always(move || Notifications::position(&p_pos_read.settings().unwrap_or_default())),
                    set(move |position: String| p_pos_write.change(|s| s.position = position)),
                    "",
                ),
            ],
        )]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let (apps, recent, timing_read, timing_write, keeping_read, keeping_write) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let b_restore = Rc::clone(&self.backend);
        vec![
            Section::new(
                "Apps",
                vec![rows("Apps", get(move || apps.app_rows()), "No app has sent a notification yet", "")],
            ),
            Section::new(
                "Timing and history",
                vec![
                    choice(
                        "Notifications go away after",
                        always(|| {
                            TIMEOUTS
                                .iter()
                                .map(|s| {
                                    (s.to_string(), if *s == 0 { "Never".to_owned() } else { format!("{s} seconds") })
                                })
                                .collect()
                        }),
                        always(move || Notifications::timeout_seconds(&timing_read.settings().unwrap_or_default())),
                        set(move |value: String| {
                            let seconds = int(&value)?;
                            timing_write.change(|s| s.timeout_seconds = seconds)
                        }),
                        "",
                    ),
                    choice(
                        "Keep in history",
                        always(|| {
                            HISTORY_SIZES.iter().map(|n| (n.to_string(), format!("{n} notifications"))).collect()
                        }),
                        always(move || Notifications::history_size(&keeping_read.settings().unwrap_or_default())),
                        set(move |value: String| {
                            let size = int(&value)?;
                            keeping_write.change(|s| s.history = size)
                        }),
                        "",
                    ),
                    rows("Recent", always(move || recent.history_rows()), "Nothing yet", ""),
                    action("Show the last one again", get(move || b_restore.restore().map(Some)), "", false),
                ],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "notifications",
            "Notifications",
            "preferences-system-notifications-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use neodesk_services::notifications::{StateSnapshot, Urgency, WireNotification};

    use super::*;
    use crate::settings::controls::SettingError;
    use crate::settings::structure;
    use crate::settings::system::backends::notifications::NotificationsClient;
    use crate::settings::system::backends::test_support::{Found, desktop};

    struct FakeClient {
        state: Rc<RefCell<StateSnapshot>>,
        restored: Rc<RefCell<u32>>,
    }

    impl FakeClient {
        fn new(history: Vec<WireNotification>) -> (Self, Rc<RefCell<StateSnapshot>>, Rc<RefCell<u32>>) {
            let state =
                Rc::new(RefCell::new(StateSnapshot { dnd: false, unread: history.len(), active: Vec::new(), history }));
            let restored = Rc::new(RefCell::new(0));
            (Self { state: Rc::clone(&state), restored: Rc::clone(&restored) }, state, restored)
        }
    }

    impl NotificationsClient for FakeClient {
        fn state(&self) -> Res<StateSnapshot> {
            Ok(self.state.borrow().clone())
        }

        fn set_dnd(&self, on: bool) -> Res<()> {
            self.state.borrow_mut().dnd = on;
            Ok(())
        }

        fn restore_last(&self) -> Res<bool> {
            let has = !self.state.borrow().history.is_empty();
            if has {
                *self.restored.borrow_mut() += 1;
            }
            Ok(has)
        }
    }

    fn wire(id: u32, app: &str, summary: &str) -> WireNotification {
        WireNotification {
            id,
            app_name: app.to_owned(),
            app_icon: String::new(),
            summary: summary.to_owned(),
            body: String::new(),
            actions: Vec::new(),
            urgency: Urgency::Normal,
            progress: None,
            timestamp_s: 100,
            read: false,
        }
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _received, _home) = desktop();
        let (client, _, _) = FakeClient::new(Vec::new());
        let page = NotificationsPage::new(&desktop, Notifications::with_client(Box::new(client)));
        assert_eq!(structure::render(&page.spec()), structure::golden("notifications"));
    }

    #[test]
    fn each_control_updates_native_notifications_and_config() {
        let (desktop, _received, _home) = desktop();
        let (client, state, restored) =
            FakeClient::new(vec![wire(1, "kitty", "Build done"), wire(2, "Spotify", "Song")]);
        let page = NotificationsPage::new(&desktop, Notifications::with_client(Box::new(client)));
        let found = Found::of([page.basic(), page.advanced()].concat());

        assert!(!(found.toggle("Do not disturb").get)().unwrap());
        (found.toggle("Do not disturb").set)(true).unwrap();
        assert!(state.borrow().dnd);

        assert_eq!((found.choice("Position").get)().unwrap(), "top-right");
        (found.choice("Position").set)("bottom-left".to_owned()).unwrap();
        assert_eq!((found.choice("Position").get)().unwrap(), "bottom-left");

        let rows = (found.rows("Apps").rows)().unwrap();
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["kitty", "Spotify"]);
        assert_eq!((rows[1].actions[0].run)(String::new()).unwrap().as_deref(), Some("Spotify muted"));
        let details: Vec<String> = (found.rows("Apps").rows)().unwrap().into_iter().map(|r| r.detail).collect();
        assert_eq!(details, ["Allowed", "Muted"]);
        let rows = (found.rows("Apps").rows)().unwrap();
        assert_eq!((rows[1].actions[0].run)(String::new()).unwrap().as_deref(), Some("Spotify allowed"));

        (found.choice("Notifications go away after").set)("0".to_owned()).unwrap();
        (found.choice("Keep in history").set)("50".to_owned()).unwrap();
        let saved = desktop.load().unwrap().notifications;
        assert_eq!(
            saved,
            NotificationsConfig {
                position: "bottom-left".to_owned(),
                timeout_seconds: 0,
                history: 50,
                muted: Vec::new(),
            }
        );

        let recent: Vec<(String, String)> =
            (found.rows("Recent").rows)().unwrap().into_iter().map(|r| (r.title, r.detail)).collect();
        let expected = [("Build done", "kitty"), ("Song", "Spotify")].map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(recent, expected);
        assert_eq!((found.action("Show the last one again").run)().unwrap().as_deref(), Some("Shown again"));
        assert_eq!(*restored.borrow(), 1);

        let refused = page.change(|s| s.muted = vec!["bad\nname".to_owned()]);
        assert_eq!(refused, Err(SettingError::new("'bad\\nname' is not a valid app name")));
    }
}
