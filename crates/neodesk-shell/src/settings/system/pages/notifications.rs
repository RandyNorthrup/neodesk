//! Settings, Notifications page: do not disturb, position; per-app mute, timeout, history
//! (`neodesk.settings.pages.notifications`).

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

/// The page's settings and their backends.
pub struct NotificationsPage {
    desktop: Rc<Desktop>,
    mako: Rc<Notifications>,
}

impl NotificationsPage {
    /// Bind the page.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>, mako: Notifications) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop), mako: Rc::new(mako) })
    }

    /// NeoDesk's `[notifications]` settings.
    ///
    /// # Errors
    /// The config is not valid.
    pub fn settings(&self) -> Res<NotificationsConfig> {
        Ok(self.desktop.load()?.notifications)
    }

    /// Save a change and write it into mako's configuration.
    ///
    /// # Errors
    /// A value is refused, or a file cannot be written.
    pub fn change(&self, update: impl FnOnce(&mut NotificationsConfig)) -> Res<()> {
        let mut changed = self.settings()?;
        update(&mut changed);
        for field in NotificationsConfig::fields() {
            let Some(value) = changed.get(field.name) else { continue };
            if self.settings()?.get(field.name).as_ref() != Some(&value) {
                self.desktop.set_config("notifications", field.name, &value)?;
            }
        }
        self.mako.apply(&self.settings()?)
    }

    /// Apps that sent notifications recently, then muted ones.
    ///
    /// # Errors
    /// The config is not valid.
    pub fn apps(&self) -> Res<Vec<String>> {
        let mut seen: Vec<String> = Vec::new();
        for note in self.mako.history() {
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
        self.mako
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
        let (m1, m2, m3) = (Rc::clone(&self.mako), Rc::clone(&self.mako), Rc::clone(&self.mako));
        let page = Rc::clone(self);
        vec![Section::new(
            "Notifications",
            vec![
                toggle(
                    "Do not disturb",
                    always(move || m1.dnd()),
                    set(move |on: bool| m2.set_dnd(on)),
                    "Notifications are kept in the history but not shown",
                ),
                choice(
                    "Position",
                    always(|| options(&POSITION_LABELS)),
                    always(move || m3.position()),
                    set(move |position: String| page.change(|s| s.position = position)),
                    "",
                ),
            ],
        )]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let (apps, recent, timing, keeping) = (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let (m1, m2, m3) = (Rc::clone(&self.mako), Rc::clone(&self.mako), Rc::clone(&self.mako));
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
                        always(move || m1.timeout_seconds()),
                        set(move |value: String| {
                            let seconds = int(&value)?;
                            timing.change(|s| s.timeout_seconds = seconds)
                        }),
                        "",
                    ),
                    choice(
                        "Keep in history",
                        always(|| {
                            HISTORY_SIZES.iter().map(|n| (n.to_string(), format!("{n} notifications"))).collect()
                        }),
                        always(move || m2.history_size()),
                        set(move |value: String| {
                            let size = int(&value)?;
                            keeping.change(|s| s.history = size)
                        }),
                        "",
                    ),
                    rows("Recent", always(move || recent.history_rows()), "Nothing yet", ""),
                    action("Show the last one again", get(move || m3.restore().map(Some)), "", false),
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
    use std::cell::Cell;

    use super::*;
    use crate::settings::controls::SettingError;
    use crate::settings::structure;
    use crate::settings::system::backends::test_support::{Commands, Found, desktop};

    const MAKO: &str =
        "font=Inter 11\nanchor=bottom-left\ndefault-timeout=6000\n\n[urgency=critical]\ndefault-timeout=0\n";

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _received, home) = desktop();
        let mako = Notifications::new(
            &home.path().join("mako"),
            &home.path().join("template"),
            Box::new(|| Ok(())),
            Commands::new(&[("makoctl history -j", "[]")], &[]).run,
        );
        let page = NotificationsPage::new(&desktop, mako);
        assert_eq!(structure::render(&page.spec()), structure::golden("notifications"));
    }

    #[test]
    fn each_control_changes_mako_and_the_config() {
        let (desktop, _received, home) = desktop();
        let conf = home.path().join("mako");
        std::fs::write(&conf, MAKO).unwrap();
        let history = r#"[{"app_name": "kitty", "summary": "Build done"}, {"app_name": "Spotify", "summary": "Song"}]"#;
        let commands = Commands::new(&[("makoctl history -j", history), ("makoctl mode", "default")], &[]);
        let calls = Rc::clone(&commands.calls);
        let page = NotificationsPage::new(
            &desktop,
            Notifications::new(&conf, &home.path().join("t"), Box::new(|| Ok(())), commands.run),
        );
        let found = Found::of([page.basic(), page.advanced()].concat());
        assert!(!(found.toggle("Do not disturb").get)().unwrap());
        (found.toggle("Do not disturb").set)(true).unwrap();
        assert_eq!((found.choice("Position").get)().unwrap(), "bottom-left");
        (found.choice("Position").set)("top-right".to_owned()).unwrap();
        assert_eq!((found.choice("Position").get)().unwrap(), "top-right");
        let rows = (found.rows("Apps").rows)().unwrap();
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["kitty", "Spotify"]);
        assert_eq!((rows[1].actions[0].run)(String::new()).unwrap().as_deref(), Some("Spotify muted"));
        assert!(std::fs::read_to_string(&conf).unwrap().contains("[app-name=\"Spotify\"]"));
        let details: Vec<String> = (found.rows("Apps").rows)().unwrap().into_iter().map(|r| r.detail).collect();
        assert_eq!(details, ["Allowed", "Muted"]);
        let rows = (found.rows("Apps").rows)().unwrap();
        assert_eq!((rows[1].actions[0].run)(String::new()).unwrap().as_deref(), Some("Spotify allowed"));
        (found.choice("Notifications go away after").set)("0".to_owned()).unwrap();
        (found.choice("Keep in history").set)("50".to_owned()).unwrap();
        let saved = desktop.load().unwrap().notifications;
        let expected = NotificationsConfig {
            position: "top-right".to_owned(),
            timeout_seconds: 0,
            history: 50,
            muted: Vec::new(),
        };
        assert_eq!(saved, expected);
        let recent: Vec<(String, String)> =
            (found.rows("Recent").rows)().unwrap().into_iter().map(|r| (r.title, r.detail)).collect();
        let expected = [("Build done", "kitty"), ("Song", "Spotify")].map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(recent, expected);
        assert_eq!((found.action("Show the last one again").run)().unwrap().as_deref(), Some("Shown again"));
        assert!(calls.borrow().contains(&["makoctl", "mode", "-a", "do-not-disturb"].map(str::to_owned).to_vec()));
        assert!(calls.borrow().contains(&["makoctl", "reload"].map(str::to_owned).to_vec()), "no template: reload");
    }

    #[test]
    fn a_themed_mako_is_rendered_again_instead_of_reloaded() {
        let (desktop, _received, home) = desktop();
        let template = home.path().join("templates").join("mako");
        std::fs::create_dir_all(template.parent().unwrap()).unwrap();
        std::fs::write(&template, "anchor={{position}}\n").unwrap();
        let rerendered = Rc::new(Cell::new(0));
        let counting = Rc::clone(&rerendered);
        let commands = Commands::new(&[], &[]);
        let calls = Rc::clone(&commands.calls);
        let mako = Notifications::new(
            &home.path().join("mako").join("config"),
            &template,
            Box::new(move || {
                counting.set(counting.get() + 1);
                Ok(())
            }),
            commands.run,
        );
        let page = NotificationsPage::new(&desktop, mako);
        page.change(|s| "top-left".clone_into(&mut s.position)).unwrap();
        let text = std::fs::read_to_string(&template).unwrap();
        assert_eq!(
            crate::settings::system::backends::notifications::effective(&text, "anchor").as_deref(),
            Some("top-left")
        );
        assert_eq!(rerendered.get(), 1);
        assert!(calls.borrow().is_empty());
        let refused = page.change(|s| s.muted = vec!["evil\"]\ninvisible=0".to_owned()]);
        assert_eq!(refused, Err(SettingError::new("'evil\"]\\ninvisible=0' is not an app name mako can match")));
    }
}
