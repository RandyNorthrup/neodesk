// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Dock page: pinned apps, the wake key and approach; wake distance, sizes, spacing, speed, monitor
//! (`neodesk.settings.pages.dock_page`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use neodesk_core::compositor::Backend;
use neodesk_core::compositor::hyprland_settings::Store;
use neodesk_core::config::{DockConfig, Value as ConfigValue};
use neodesk_core::desktop_entries::App;

use crate::dock::layout::MAX_PINS;
use crate::dock::pins::Roles;
use crate::settings::context::Desktop;
use crate::settings::controls::build::{choice, group, items, slider, toggle};
use crate::settings::controls::{Control, Options, PageSpec, Res, Section, SettingError, always, get, options, set};
use crate::settings::personal::pages::appearance::NOTHING;
use crate::shell::apply_wake_key;

/// The installed apps are read at most this often (one refresh describes every pin).
pub const APPS_TTL: Duration = Duration::from_secs(5);
/// The dock's monitor when none is chosen.
pub const ANY_MONITOR: (&str, &str) = ("", "Chosen by the compositor");

/// The installed apps (tests give their own).
pub type Installed = Rc<dyn Fn() -> Vec<App>>;

/// The page's settings and their backends.
pub struct DockPage {
    desktop: Rc<Desktop>,
    hypr: Rc<RefCell<Store>>,
    compositor: Rc<dyn Backend>,
    read_installed: Installed,
    apps: RefCell<Vec<App>>,
    apps_read: Cell<Option<Instant>>,
}

impl DockPage {
    /// The page, bound to its backends.
    #[must_use]
    pub fn new(
        desktop: &Rc<Desktop>,
        hypr: &Rc<RefCell<Store>>,
        compositor: Rc<dyn Backend>,
        installed: Installed,
    ) -> Rc<Self> {
        Rc::new(Self {
            desktop: Rc::clone(desktop),
            hypr: Rc::clone(hypr),
            compositor,
            read_installed: installed,
            apps: RefCell::new(Vec::new()),
            apps_read: Cell::new(None),
        })
    }

    /// Installed apps, read at most every [`APPS_TTL`].
    #[must_use]
    pub fn installed(&self) -> Vec<App> {
        let now = Instant::now();
        if self.apps_read.get().is_none_or(|read| now.duration_since(read) >= APPS_TTL) {
            self.apps.replace((self.read_installed)());
            self.apps_read.set(Some(now));
        }
        self.apps.borrow().clone()
    }

    /// The [dock] settings.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn dock(&self) -> Res<DockConfig> {
        Ok(self.desktop.load()?.dock)
    }

    /// A pin as the user sees it.
    #[must_use]
    pub fn describe(&self, entry: &str) -> String {
        let apps = self.installed();
        let roles = Roles { apps: &apps, config_home: &self.desktop.dirs.config_home };
        let resolved = roles.resolve(&[entry.to_owned()]);
        let name = resolved.first().map_or("not installed", |app| app.name.as_str());
        match entry.strip_prefix('@') {
            Some(role) => format!("{name} (default {})", role.replace('-', " ")),
            None => name.to_owned(),
        }
    }

    /// Save the pin list (at most [`MAX_PINS`]).
    ///
    /// # Errors
    /// Too many, or the config cannot be saved.
    pub fn set_pins(&self, entries: Vec<String>) -> Res<()> {
        if entries.len() > MAX_PINS {
            return Err(SettingError(format!("at most {MAX_PINS} apps fit on the dock")));
        }
        self.desktop.set_config("dock", "pinned", &ConfigValue::List(entries))
    }

    /// Installed apps that are not pinned yet.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn pin_choices(&self) -> Res<Options> {
        let pinned = self.dock()?.pinned;
        let apps = self.installed();
        let roles = Roles { apps: &apps, config_home: &self.desktop.dirs.config_home };
        let mut found = options(&[NOTHING]);
        found.extend(apps.iter().filter(|a| !roles.is_pinned(&pinned, &a.id)).map(|a| (a.id.clone(), a.name.clone())));
        Ok(found)
    }

    /// Pin one more app.
    ///
    /// # Errors
    /// As [`Self::set_pins`].
    pub fn add_pin(&self, app_id: &str) -> Res<()> {
        if app_id.is_empty() {
            return Ok(());
        }
        let apps = self.installed();
        let roles = Roles { apps: &apps, config_home: &self.desktop.dirs.config_home };
        self.set_pins(roles.pin(&self.dock()?.pinned, app_id))
    }

    /// Bind (or unbind) the dock key in the compositor.
    ///
    /// # Errors
    /// Hyprland's bindings could not be changed, or the config cannot be saved.
    pub fn set_wake_key(&self, key: &str) -> Res<()> {
        apply_wake_key(&mut self.hypr.borrow_mut(), key).map_err(SettingError)?;
        self.desktop.set_config("dock", "wake_key", &ConfigValue::Str(key.to_owned()))
    }

    /// Outputs the dock can be on (legacy single-monitor choice kept for tests/compatibility).
    #[must_use]
    pub fn monitors(&self) -> Options {
        let mut names = options(&[ANY_MONITOR]);
        if let Ok(monitors) = self.compositor.monitors() {
            names.extend(
                monitors
                    .into_iter()
                    .filter(|m| m.enabled)
                    .map(|m| (m.name.clone(), format!("{} — {}", m.name, m.description))),
            );
        }
        names
    }

    fn enabled_monitors(&self) -> Vec<neodesk_core::compositor::Monitor> {
        self.compositor.monitors().unwrap_or_default().into_iter().filter(|m| m.enabled).collect()
    }

    /// Whether the dock is configured to show on all connected displays (`monitors = ["all"]`).
    ///
    /// # Errors
    /// The config file cannot be read.
    pub fn show_on_all_displays(&self) -> Res<bool> {
        let dock = self.dock()?;
        Ok(dock.monitors.iter().any(|m| m.eq_ignore_ascii_case("all") || m == "*")
            || (dock.monitors.is_empty() && (dock.monitor.eq_ignore_ascii_case("all") || dock.monitor == "*")))
    }

    /// Turn "Show on all displays" on or off (turning it off falls back cleanly to the primary display).
    ///
    /// # Errors
    /// The config file cannot be saved.
    pub fn set_show_on_all_displays(&self, on: bool) -> Res<()> {
        if on {
            self.desktop.set_config("dock", "monitor", &ConfigValue::Str(String::new()))?;
            self.desktop.set_config("dock", "monitors", &ConfigValue::List(vec!["all".to_owned()]))
        } else {
            let mons = self.enabled_monitors();
            let primary = mons
                .iter()
                .find(|m| m.primary)
                .or_else(|| mons.iter().find(|m| m.name.starts_with("eDP")))
                .or_else(|| mons.first())
                .map_or_default(|m| vec![m.name.clone()]);
            self.desktop.set_config("dock", "monitor", &ConfigValue::Str(String::new()))?;
            self.desktop.set_config("dock", "monitors", &ConfigValue::List(primary))
        }
    }

    /// Toggle whether `connector` displays a Dock (supporting any combination of connected displays).
    ///
    /// # Errors
    /// Refuses turning off the very last active display, or fails if config cannot be saved.
    pub fn set_display_enabled(&self, connector: &str, enabled: bool) -> Res<()> {
        let mons = self.enabled_monitors();
        let connected: Vec<String> = mons.iter().map(|m| m.name.clone()).collect();
        let primary = mons.iter().find(|m| m.primary).map(|m| m.name.as_str());
        let mut active = self.dock()?.target_monitors(&connected, primary);
        if enabled {
            if !active.iter().any(|c| c == connector) {
                active.push(connector.to_owned());
            }
        } else {
            active.retain(|c| c != connector);
            if active.is_empty() {
                return Err(SettingError::new("Keep the dock enabled on at least one display"));
            }
        }
        self.desktop.set_config("dock", "monitor", &ConfigValue::Str(String::new()))?;
        self.desktop.set_config("dock", "monitors", &ConfigValue::List(active))
    }

    /// Build per-display toggle controls for all currently connected monitors.
    ///
    /// # Errors
    /// The config file cannot be read.
    pub fn display_controls(self: &Rc<Self>) -> Res<Vec<Control>> {
        let mons = self.enabled_monitors();
        if mons.is_empty() {
            return Ok(Vec::new());
        }
        let connected: Vec<String> = mons.iter().map(|m| m.name.clone()).collect();
        let primary = mons.iter().find(|m| m.primary).map(|m| m.name.clone());
        Ok(mons
            .into_iter()
            .map(|m| {
                let conn = m.name.clone();
                let desc = if m.description.is_empty() { m.name.clone() } else { m.description.clone() };
                let label = if m.primary { format!("{desc} ({conn} · Primary)") } else { format!("{desc} ({conn})") };
                let page_r = Rc::clone(self);
                let conn_r = conn.clone();
                let connected_r = connected.clone();
                let primary_r = primary.clone();
                let key = format!("display:{conn}");
                let page_w = Rc::clone(self);
                toggle(
                    &label,
                    get(move || {
                        let targets = page_r.dock()?.target_monitors(&connected_r, primary_r.as_deref());
                        Ok(targets.iter().any(|c| c == &conn_r))
                    }),
                    set(move |on: bool| page_w.set_display_enabled(&conn, on)),
                    "Show the dock on this display",
                )
                .with_key(key)
            })
            .collect())
    }

    fn reader<T: 'static>(self: &Rc<Self>, f: fn(DockConfig) -> T) -> crate::settings::controls::Get<T> {
        let page = Rc::clone(self);
        get(move || Ok(f(page.dock()?)))
    }

    #[allow(clippy::too_many_arguments)] // a slider's label, range, key and unit, as the Python page wrote them
    fn number(
        self: &Rc<Self>,
        label: &str,
        range: (f64, f64, f64),
        read: fn(DockConfig) -> f64,
        key: &'static str,
        whole: bool,
        unit: &str,
        description: &str,
    ) -> Control {
        let desktop = Rc::clone(&self.desktop);
        slider(
            label,
            range.0,
            range.1,
            range.2,
            self.reader(read),
            set(move |value: f64| {
                #[allow(clippy::cast_possible_truncation)] // Python's int(): toward zero
                let saved = if whole { ConfigValue::Int(value.trunc() as i64) } else { ConfigValue::Float(value) };
                desktop.set_config("dock", key, &saved)
            }),
            unit,
            description,
        )
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let (pins, describing, choices, adding, waking, all_r, all_w, disp_g) = (
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
        );
        vec![
            Section::new(
                "Displays",
                vec![
                    toggle(
                        "Show dock on all displays",
                        get(move || all_r.show_on_all_displays()),
                        set(move |on: bool| all_w.set_show_on_all_displays(on)),
                        "Automatically display the dock on every connected monitor",
                    ),
                    group(
                        "Displays",
                        get(move || disp_g.display_controls()),
                        "No connected displays detected",
                        "Choose any combination of screens to show the dock on",
                    ),
                ],
            ),
            Section::new(
                "Pinned apps",
                vec![
                    items(
                        "Pinned apps, left to right",
                        self.reader(|d| d.pinned),
                        set(move |entries: Vec<String>| pins.set_pins(entries)),
                        Some(Rc::new(move |entry: &str| Ok(describing.describe(entry)))),
                        true,
                        "",
                    ),
                    choice(
                        "Pin an app",
                        get(move || choices.pin_choices()),
                        always(String::new),
                        set(move |app_id: String| adding.add_pin(&app_id)),
                        "",
                    ),
                ],
            ),
            Section::new(
                "Magnification",
                vec![
                    toggle(
                        "Magnify on hover",
                        self.reader(|d| d.magnify),
                        self.desktop.bool_setter("dock", "magnify"),
                        "The tile under the pointer grows while the dock is open, its neighbors a little less",
                    ),
                    self.number(
                        "Size",
                        (1.0, 2.0, 0.1),
                        |d| d.magnification,
                        "magnification",
                        false,
                        "x",
                        "How much the tile under the pointer grows",
                    ),
                ],
            ),
            Section::new(
                "Waking the orb",
                vec![
                    choice(
                        "Wake key",
                        always(|| options(&[("super-tap", "Tap Super"), ("none", "None")])),
                        self.reader(|d| d.wake_key),
                        set(move |key: String| waking.set_wake_key(&key)),
                        "Tapping Super alone opens the dock; Super used in a shortcut does not",
                    ),
                    toggle(
                        "Wake when the pointer comes near",
                        self.reader(|d| d.wake_on_approach),
                        self.desktop.bool_setter("dock", "wake_on_approach"),
                        "",
                    ),
                ],
            ),
        ]
    }

    /// Advanced settings.
    #[must_use]
    #[allow(clippy::cast_precision_loss)] // pixel distances and sizes
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let monitors = Rc::clone(self);
        vec![
            Section::new(
                "Orb and burst",
                vec![
                    self.number(
                        "Wake distance",
                        (40.0, 400.0, 10.0),
                        |d| d.wake_distance as f64,
                        "wake_distance",
                        true,
                        " px",
                        "",
                    ),
                    self.number("Orb size", (48.0, 128.0, 4.0), |d| d.orb_size as f64, "orb_size", true, " px", ""),
                    self.number(
                        "Tile size",
                        (40.0, 72.0, 2.0),
                        |d| d.tile_size as f64,
                        "tile_size",
                        true,
                        " px",
                        "Glass, icon and badge together; with many apps the tiles still shrink to fit",
                    ),
                    self.number("Arc spacing", (0.6, 1.6, 0.1), |d| d.arc_spacing, "arc_spacing", false, "x", ""),
                    self.number(
                        "Animation speed",
                        (0.25, 4.0, 0.25),
                        |d| d.animation_speed,
                        "animation_speed",
                        false,
                        "x",
                        "",
                    ),
                ],
            ),
            Section::new(
                "Placement",
                vec![choice(
                    "Monitor",
                    always(move || monitors.monitors()),
                    self.reader(|d| d.monitor),
                    self.desktop.text_setter("dock", "monitor"),
                    "",
                )],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new("dock", "Dock", "view-app-grid-symbolic", move || basic.basic(), move || advanced.advanced())
    }
}

#[cfg(test)]
mod tests {
    use neodesk_core::compositor::CompositorError;
    use neodesk_core::compositor::hyprland::Hyprland;
    use neodesk_core::compositor::hyprland_settings::Bind;

    use super::*;
    use crate::settings::personal::pages::appearance::tests::{controls, hypr};
    use crate::settings::structure;

    fn app(i: usize) -> App {
        App {
            id: format!("a{i}.desktop"),
            name: format!("App {i}"),
            generic: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            executable: format!("a{i}"),
            categories: Vec::new(),
            filename: format!("/a{i}.desktop"),
            icon: None,
        }
    }

    fn offline() -> Rc<dyn Backend> {
        Rc::new(Hyprland::new(Box::new(|_| Err(CompositorError("not running".to_owned())))))
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _home) = structure::desktop();
        let (store, _, _) = hypr(&desktop.dirs);
        let page = DockPage::new(&desktop, &store, offline(), Rc::new(Vec::new));
        assert_eq!(structure::render(&page.spec()), structure::golden("dock"));
    }

    #[test]
    fn pins_wake_key_and_sliders() {
        let (desktop, _home) = structure::desktop();
        let (store, _, reloads) = hypr(&desktop.dirs);
        let apps: Vec<App> = (0..20).map(app).collect();
        let listed = apps.clone();
        let page = DockPage::new(&desktop, &store, offline(), Rc::new(move || listed.clone()));
        let found = controls(&page.spec());
        let Some(Control::Items(pinned)) = found.get("Pinned apps, left to right") else { panic!("no pins") };
        assert_eq!((pinned.set)(vec!["a1.desktop".into(), "a2.desktop".into()]), Ok(()));
        assert_eq!(page.add_pin("a3.desktop"), Ok(()));
        assert_eq!(
            desktop.load().map(|c| c.dock.pinned),
            Ok(vec!["a1.desktop".into(), "a2.desktop".into(), "a3.desktop".into()])
        );
        let all: Vec<String> = apps.iter().map(|a| a.id.clone()).collect();
        assert_eq!((pinned.set)(all), Err(SettingError::new("at most 16 apps fit on the dock")));
        assert_eq!(page.describe("a2.desktop"), "App 2");
        assert_eq!(page.describe("@terminal"), "not installed (default terminal)");
        assert_eq!(page.set_wake_key("super-tap"), Ok(()));
        let wake = Bind { keys: "SUPER + SUPER_L".into(), command: "neodesk dock toggle".into(), release: true };
        assert_eq!(store.borrow().settings.binds, [wake]);
        assert_eq!(page.set_wake_key("super-tap"), Ok(()));
        assert_eq!(reloads.load(std::sync::atomic::Ordering::SeqCst), 1, "an unchanged binding does not reload");
        assert_eq!(page.set_wake_key("none"), Ok(()));
        assert_eq!(store.borrow().settings.binds, Vec::<Bind>::new());
        let Some(Control::Slider(orb)) = found.get("Orb size") else { panic!("no orb size") };
        assert_eq!((orb.set)(96.7), Ok(()));
        assert_eq!(desktop.load().map(|c| c.dock.orb_size), Ok(96));
        let Some(Control::Slider(size)) = found.get("Size") else { panic!("no size") };
        assert!((size.set)(2.1).is_err_and(|err| err.0.contains("expected a value from")));
        assert_eq!(page.monitors(), options(&[ANY_MONITOR]));
        // Tile size (owner, 2026-11-30): the whole tile, whole pixels, 40 to 72, by default today's 56.
        let Some(Control::Slider(tile)) = found.get("Tile size") else { panic!("no tile size") };
        assert_eq!((tile.get)(), Ok(56.0));
        assert_eq!((tile.set)(64.9), Ok(()));
        assert_eq!(desktop.load().map(|c| c.dock.tile_size), Ok(64));
        for rejected in [39.0, 73.0] {
            let refused = (tile.set)(rejected);
            assert!(refused.is_err_and(|err| err.0.contains("expected a value from 40 to 72")), "{rejected}");
        }
        assert_eq!(desktop.load().map(|c| c.dock.tile_size), Ok(64), "nothing changed");
    }
}
