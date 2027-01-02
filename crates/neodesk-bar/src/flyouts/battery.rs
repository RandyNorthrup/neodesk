// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The power flyout of the battery item, recreated from desktop-menus' battery-menu (`neodesk.bar.flyouts.battery`).
//!
//! ```text
//! BATTERY      charge, charging state and time left, power draw, health and cycle count (read-only)
//! POWER MODE   Power saver / Balanced / Performance (power-profiles-daemon); choose one to switch
//! KEEP AWAKE   stop the laptop going to sleep for 1 hour, 2 hours or until turned off, optionally with the
//!              lid closed too
//! ```
//!
//! Everything comes from the bar's own sources (`power::Power`, `keep_awake::KeepAwake`), followed by signal: the flyout
//! opens with what is current, nothing is started to open it, and it changes while open.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use zbus::Variant;

use super::frame::{
    Action, Anchor, Column, Control, FooterAction, FooterIcon, Item, Menu, MenuSpec, Section, cells, label,
};
use crate::dbus::{self, Props};
use crate::log;
use neodesk_core::battery::{BatteryKind, BatterySnapshot, status_text};
use neodesk_core::session;
use neodesk_services::backlight::{Backlight, KEYBOARD_LIGHT, LEDS, SCREENS, SystemBus};
use neodesk_services::keep_awake::{self, KeepAwake};
use neodesk_services::night_light::{CONFIG_FILE as NIGHT_LIGHT_FILE, NightLightConfig};
use neodesk_services::power_actions::{self, Action as SessionAction};

use crate::power::Power;

/// The flyout's layer namespace.
pub const NAME: &str = "battery-menu";
const TITLE: &str = "Power";
const PROFILES: [(&str, &str, &str); 3] = [
    ("power-saver", "Power Saver", "Longer Battery Life"),
    ("balanced", "Balanced", "Everyday Use"),
    ("performance", "Performance", "Maximum Speed"),
];
const DURATIONS: [(Option<i64>, &str); 3] =
    [(Some(3600), "For 1 Hour"), (Some(7200), "For 2 Hours"), (None, "Until Turned Off")];
/// The table's columns (compact 3-column layout matching the 400 px uniform flyout width).
pub const COLUMNS: [Column; 3] =
    [Column::name("name"), Column::dim("detail").with_max_chars(20), Column::dim_end("status")];
const UPOWER_CHARGING: i64 = 1;
const UPOWER_DISCHARGING: i64 = 2;
const UPOWER_FULL: i64 = 4;
const UPOWER_PENDING_CHARGE: i64 = 5;
const MIN_DRAW_W: f64 = 0.05;
const FULL_PERCENT: f64 = 100.0;
const SECONDS_PER_MINUTE: f64 = 60.0;
const MINUTES_PER_HOUR: i64 = 60;

/// `seconds` as "2 h 5 min" or "45 min".
#[must_use]
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
pub fn duration(seconds: f64) -> String {
    let minutes = (seconds / SECONDS_PER_MINUTE).floor() as i64;
    if minutes >= MINUTES_PER_HOUR {
        format!("{} h {} min", minutes.div_euclid(MINUTES_PER_HOUR), minutes.rem_euclid(MINUTES_PER_HOUR))
    } else {
        format!("{minutes} min")
    }
}

/// A property as Python's `_number` read it: an integer or a float (a boolean is 0).
fn number(props: &Props, name: &str) -> f64 {
    match props.get(name).map(|v| &**v) {
        Some(Variant::Bool(_)) | None => 0.0,
        Some(other) => dbus::value_number(other).unwrap_or(0.0),
    }
}

/// `(label, value)` rows describing the battery from a unified [`BatterySnapshot`].
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn battery_info_from_snapshot(snap: &BatterySnapshot) -> Vec<(String, String)> {
    let mut rows =
        vec![("Charge".to_owned(), format!("{}%", snap.whole_percent())), ("Status".to_owned(), snap.status_text())];
    if let Some(rate) = snap.power_watts.filter(|r| r.is_finite() && *r > MIN_DRAW_W) {
        rows.push(("Power draw".to_owned(), format!("{rate:.1} W")));
    }
    if let Some(health) = snap.health_percent.filter(|h| h.is_finite() && *h != 0.0) {
        let cycles_text = snap.charge_cycles.filter(|c| *c >= 0).map_or_default(|c| format!(", {c} cycles"));
        let shown = health.round_ties_even().min(FULL_PERCENT) as i64;
        rows.push(("Health".to_owned(), format!("{shown}% of original capacity{cycles_text}")));
    }
    rows
}

/// `(label, value)` rows describing the battery, from raw UPower properties.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
pub fn battery_info(props: &Props) -> Vec<(String, String)> {
    let state = props.get("State").and_then(|v| match &**v {
        Variant::Bool(_) => None,
        other => dbus::value_integer(other),
    });
    let on_battery = props.get("OnBattery").map(|v| match &**v {
        Variant::Bool(b) => *b,
        other => dbus::value_number(other).is_some_and(|n| n != 0.0),
    });
    let plugged_in = on_battery.map(|on_bat| !on_bat);
    let kind = match state {
        Some(UPOWER_CHARGING) => BatteryKind::Charging,
        Some(UPOWER_DISCHARGING) => BatteryKind::Discharging,
        Some(UPOWER_FULL) => BatteryKind::Full,
        Some(UPOWER_PENDING_CHARGE) => BatteryKind::NotCharging,
        _ => BatteryKind::Unknown,
    };
    let seconds_left = match kind {
        BatteryKind::Charging => {
            let s = number(props, "TimeToFull");
            (s > 0.0).then_some(s)
        }
        BatteryKind::Discharging => {
            let s = number(props, "TimeToEmpty");
            (s > 0.0).then_some(s)
        }
        _ if plugged_in == Some(false) => {
            let s = number(props, "TimeToEmpty");
            (s > 0.0).then_some(s)
        }
        _ => None,
    };
    let status = status_text(plugged_in, kind, seconds_left);
    // Whole percent rounded down, like the kernel's capacity file that Waybar shows (91.6 → 91, not 92).
    let charge = match props.get("Percentage").map(|v| &**v) {
        Some(Variant::Bool(_)) => "0%".to_owned(), // Python took a boolean for the number 0
        Some(other) if dbus::value_number(other).is_some() => {
            format!("{}%", number(props, "Percentage").trunc() as i64)
        }
        _ => "unknown".to_owned(),
    };
    let mut rows = vec![("Charge".to_owned(), charge), ("Status".to_owned(), status)];
    let rate = number(props, "EnergyRate");
    if rate > MIN_DRAW_W {
        rows.push(("Power draw".to_owned(), format!("{rate:.1} W")));
    }
    let health = number(props, "Capacity");
    if health != 0.0 {
        let cycles = props.get("ChargeCycles").and_then(|v| match &**v {
            Variant::Bool(_) => None,
            other => dbus::value_integer(other),
        });
        let cycles_text = cycles.filter(|c| *c >= 0).map_or_default(|c| format!(", {c} cycles"));
        let shown = health.round_ties_even().min(FULL_PERCENT) as i64;
        rows.push(("Health".to_owned(), format!("{shown}% of original capacity{cycles_text}")));
    }
    rows
}

/// The power modes and keep-awake options as they are now.
#[must_use]
pub fn build(source: &Rc<Power>, awake: &Rc<KeepAwake>) -> Vec<Section> {
    let mut modes = Section::new("POWER MODE", None);
    match source.profile.borrow().clone() {
        None => {
            modes.items.push(Item::new(label("Power modes unavailable (power-profiles-daemon is not running)"), None));
        }
        Some(profile) => {
            for (key, name, detail) in PROFILES {
                let setter = Rc::clone(source);
                let action: Action = Rc::new(move || setter.set_profile(key));
                modes.items.push(
                    Item::new(cells(&[("name", name), ("detail", detail), ("status", "")]), Some(action))
                        .active(key == profile)
                        .key(&format!("profile-{key}")),
                );
            }
        }
    }
    let state = awake.state.get();
    let mut keep = Section::new("KEEP AWAKE", None);
    let stopper = Rc::clone(awake);
    keep.items.push(
        Item::new(
            cells(&[("name", "Off"), ("detail", "Sleeps as Usual"), ("status", "")]),
            Some(Rc::new(move || stopper.stop())),
        )
        .active(state.is_none())
        .key("awake-off"),
    );
    for (seconds, name) in DURATIONS {
        let active = state.is_some_and(|s| s.choice == seconds);
        let status = match state {
            Some(s) if active && s.until.is_some_and(|u| u != 0.0) => {
                format!("until {}", keep_awake::clock_of(s.until.unwrap_or(0.0)))
            }
            _ if active => "on".to_owned(),
            _ => String::new(),
        };
        let starter = Rc::clone(awake);
        let action: Action = Rc::new(move || {
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            let until = seconds.map(|s| keep_awake::now_epoch() + s as f64);
            let lid = starter.lid_preference();
            starter.start(until, lid, seconds);
        });
        let key = format!("awake-{}", seconds.map_or_else(|| "None".to_owned(), |s| s.to_string()));
        keep.items.push(
            Item::new(cells(&[("name", name), ("detail", "No Sleep or Lock"), ("status", &status)]), Some(action))
                .active(active)
                .key(&key),
        );
    }
    let lid = state.map_or_else(|| awake.lid_preference(), |s| s.lid);
    let toggler = Rc::clone(awake);
    keep.items.push(
        Item::new(
            cells(&[
                ("name", "Also With Lid Closed"),
                ("detail", "Runs Warm"),
                ("status", if lid { "On" } else { "Off" }),
            ]),
            Some(Rc::new(move || toggler.toggle_lid())),
        )
        .active(lid)
        .key("lid"),
    );
    let display = night_light_section(night_light_path().as_deref());
    let mut sections = vec![modes, keep, display];
    let peripherals = source.peripherals.borrow();
    if !peripherals.is_empty() {
        let mut dev_sec = Section::new("CONNECTED DEVICES", None);
        for dev in peripherals.iter() {
            let status =
                if dev.charging { format!("{}% · Charging", dev.percentage) } else { format!("{}%", dev.percentage) };
            dev_sec.items.push(
                Item::new(cells(&[("name", &dev.name), ("detail", dev.kind), ("status", &status)]), None)
                    .key(&format!("periph-{}", dev.path)),
            );
        }
        sections.push(dev_sec);
    }
    sections
}

fn night_light_path() -> Option<PathBuf> {
    neodesk_core::paths::resolve()
        .ok()
        .map(|dirs| dirs.config_home.join(neodesk_core::paths::APP_NAME).join(NIGHT_LIGHT_FILE))
}

/// Toggle Night Light in `path` (`night-light.toml`) and return its new enabled state.
///
/// # Errors
/// Reading or atomically writing `night-light.toml` failed.
pub fn toggle_night_light_at(path: &Path) -> Result<bool, String> {
    let mut cfg = NightLightConfig::read_file(path)?;
    cfg.enabled = !cfg.enabled;
    if cfg.enabled {
        // Explicit quick-toggle from the Top Bar always warms the display immediately.
        cfg.schedule = false;
    }
    NightLightConfig::write_file(path, &cfg)?;
    Ok(cfg.enabled)
}

/// The `DISPLAY` section containing the quick Night Light toggle row.
#[must_use]
pub fn night_light_section(path: Option<&Path>) -> Section {
    let cfg = path.and_then(|p| NightLightConfig::read_file(p).ok()).unwrap_or_default();
    let detail = if cfg.enabled { format!("Warm {} K", cfg.temperature) } else { "Standard color".to_owned() };
    let status = if cfg.enabled { "On" } else { "Off" };
    let action: Option<Action> = path.map(|p| {
        let p = p.to_path_buf();
        Rc::new(move || {
            if let Err(err) = toggle_night_light_at(&p) {
                log::warn(&format!("could not toggle Night Light: {err}"));
            }
        }) as Action
    });
    let mut section = Section::new("DISPLAY", None);
    section.items.push(
        Item::new(cells(&[("name", "Night Light"), ("detail", &detail), ("status", status)]), action)
            .active(cfg.enabled)
            .key("night-light"),
    );
    section
}

/// Live Display Brightness and Keyboard Backlight sliders from sysfs (omitted when hardware is absent).
#[must_use]
pub fn build_brightness_controls(screens: &Path, leds: &Path) -> Vec<Control> {
    let mut controls = Vec::new();
    let screen = Rc::new(Backlight::new("backlight", screens, "", SystemBus, 1));
    if let Some(pct) = screen.percent() {
        let setter = Rc::clone(&screen);
        controls.push(
            Control::new(
                "Display",
                pct.clamp(1, 100),
                Rc::new(move |value| {
                    #[allow(clippy::cast_precision_loss)] // 1..=100 is exact in f64
                    if let Err(err) = setter.set_percent(value as f64) {
                        log::warn(&format!("could not set display brightness: {err}"));
                    }
                }),
            )
            .with_min(1),
        );
    }
    let keyboard = Rc::new(Backlight::new("leds", leds, KEYBOARD_LIGHT, SystemBus, 0));
    if let Some(pct) = keyboard.percent() {
        let setter = Rc::clone(&keyboard);
        controls.push(Control::new(
            "Keyboard",
            pct.clamp(0, 100),
            Rc::new(move |value| {
                #[allow(clippy::cast_precision_loss)] // 0..=100 is exact in f64
                if let Err(err) = setter.set_percent(value as f64) {
                    log::warn(&format!("could not set keyboard backlight: {err}"));
                }
            }),
        ));
    }
    controls
}

/// The Power flyout's bottom Fluent UI icon row (Lock, Log out, Restart, Shut down).
#[must_use]
pub fn session_footer_actions() -> Vec<FooterAction> {
    [
        ("Lock", "Lock the screen", FooterIcon::Lock, SessionAction::Lock),
        ("Log out", "End this session", FooterIcon::LogOut, SessionAction::LogOut),
        ("Restart", "Reboot the computer", FooterIcon::Restart, SessionAction::Restart),
        ("Shut down", "Power off the computer", FooterIcon::ShutDown, SessionAction::ShutDown),
    ]
    .into_iter()
    .map(|(name, tooltip, icon, action)| FooterAction {
        name,
        tooltip,
        icon,
        action: Rc::new(move || run_session_action(action)),
    })
    .collect()
}

/// The desktop process ends the session, because every app closes first. Without it, or for what does not end the
/// session, `action` is run from here.
fn run_session_action(action: SessionAction) {
    let Some(ending) = action.ending() else { return power_actions::run(action) };
    glib::spawn_future_local(async move {
        if !gio::spawn_blocking(move || session::ask_desktop(ending)).await.unwrap_or(false) {
            power_actions::run(action);
        }
    });
}

/// The battery rows: from UPower, with its on-battery state, else from sysfs (`Vec::new()` when no battery is present).
#[must_use]
pub fn info_of(source: &Power) -> Vec<(String, String)> {
    source.snapshot().map_or_else(Vec::new, |snap| battery_info_from_snapshot(&snap))
}

/// The power flyout, following the battery and keep awake while it is open.
pub struct BatteryFlyout {
    source: Rc<Power>,
    awake: Rc<KeepAwake>,
    /// The menu.
    pub menu: Menu,
    listeners: Cell<Option<(u64, u64)>>,
}

impl BatteryFlyout {
    /// The flyout for `source` and `awake`, hanging from `anchor`.
    #[must_use]
    pub fn new(source: Rc<Power>, awake: Rc<KeepAwake>, anchor: Option<Anchor>) -> Rc<Self> {
        let mut spec = MenuSpec::new(TITLE, "", &COLUMNS, build(&source, &awake));
        spec.info = info_of(&source);
        spec.info_title = Some("BATTERY".to_owned());
        let brightness = build_brightness_controls(Path::new(SCREENS), Path::new(LEDS));
        if !brightness.is_empty() {
            spec.controls = brightness;
            spec.controls_title = Some("BRIGHTNESS".to_owned());
        }
        spec.searchable = false;
        spec.settings_page = Some("power");
        spec.footer_actions = session_footer_actions();
        let flyout = Rc::new(Self { source, awake, menu: Menu::new(NAME, anchor, spec), listeners: Cell::new(None) });
        let weak = Rc::downgrade(&flyout);
        flyout.menu.flyout().on_close(Rc::new(move |action| {
            if let Some(flyout) = weak.upgrade()
                && let Some((power_key, awake_key)) = flyout.listeners.take()
            {
                flyout.source.listeners.remove(power_key);
                flyout.awake.listeners.remove(awake_key);
            }
            if let Some(action) = action {
                action();
            }
        }));
        flyout
    }

    /// Show it, and follow the battery and keep awake until it closes.
    pub fn open(self: &Rc<Self>) {
        let changed = {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(flyout) = weak.upgrade() {
                    flyout.menu.update(&build(&flyout.source, &flyout.awake), &[], Some(info_of(&flyout.source)));
                }
            }
        };
        let power_key = self.source.listeners.add(Rc::new(changed.clone()));
        let awake_key = self.awake.listeners.add(Rc::new(changed));
        self.listeners.set(Some((power_key, awake_key)));
        self.menu.open();
    }

    /// Whether it still follows its sources.
    #[must_use]
    pub fn following(&self) -> bool {
        self.listeners.get().is_some_and(|(p, a)| self.source.listeners.contains(p) || self.awake.listeners.contains(a))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn props(pairs: &[(&str, Variant<'static>)]) -> Props {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), v.try_to_owned().unwrap())).collect()
    }

    #[test]
    fn the_battery_reads_as_battery_menu_wrote_it() {
        let discharging = props(&[
            ("Percentage", Variant::F64(91.6)),
            ("State", Variant::U32(2)),
            ("TimeToEmpty", Variant::I64(7500)),
            ("EnergyRate", Variant::F64(6.25)),
            ("Capacity", Variant::F64(88.4)),
            ("ChargeCycles", Variant::I32(140)),
        ]);
        assert_eq!(
            battery_info(&discharging),
            [
                ("Charge".to_owned(), "91%".to_owned()),
                ("Status".to_owned(), "On battery, 2 h 5 min left".to_owned()),
                ("Power draw".to_owned(), "6.2 W".to_owned()),
                ("Health".to_owned(), "88% of original capacity, 140 cycles".to_owned()),
            ]
        );
        let full = props(&[("Percentage", Variant::F64(100.0)), ("State", Variant::U32(4))]);
        assert_eq!(battery_info(&full)[1].1, "Plugged in, fully charged");
        assert_eq!(battery_info(&Props::new())[0].1, "unknown");
        assert_eq!(duration(2700.0), "45 min");

        // On charger while battery still drains (weak USB-C charger or `modprobe test_power`).
        let draining_on_ac = props(&[
            ("Percentage", Variant::F64(50.0)),
            ("State", Variant::U32(2)),
            ("OnBattery", Variant::Bool(false)),
            ("TimeToEmpty", Variant::I64(0)),
        ]);
        assert_eq!(battery_info(&draining_on_ac)[1].1, "Plugged in, but still using the battery");

        // Less than a minute until full says "Charging, almost full", never "full in 0 min".
        let almost_full = props(&[
            ("Percentage", Variant::F64(99.0)),
            ("State", Variant::U32(1)),
            ("OnBattery", Variant::Bool(false)),
            ("TimeToFull", Variant::I64(45)),
        ]);
        assert_eq!(battery_info(&almost_full)[1].1, "Charging, almost full");

        // When UPower reports no battery, `info_of` returns empty so the BATTERY section hides cleanly.
        let no_battery = Power::new(None);
        no_battery.upower_scanned.set(true);
        assert_eq!(info_of(&no_battery), Vec::<(String, String)>::new());
    }

    #[test]
    fn without_upower_the_kernel_is_read() {
        // tests/integration/test_bar_power.py::test_without_upower_the_kernel_is_read, the same files and rows
        let root = tempfile::tempdir().unwrap();
        let supplies = root.path().join("power_supply");
        fs::create_dir_all(supplies.join("BAT0")).unwrap();
        fs::create_dir_all(supplies.join("ADP1")).unwrap();
        for (name, value) in [
            ("type", "Battery"),
            ("capacity", "88"),
            ("status", "Discharging"),
            ("voltage_now", "12000000"),
            ("current_now", "-1000000"),
            ("charge_full", "4000"),
            ("charge_full_design", "5000"),
            ("cycle_count", "120"),
        ] {
            fs::write(supplies.join("BAT0").join(name), format!("{value}\n")).unwrap();
        }
        fs::write(supplies.join("ADP1/type"), "Mains\n").unwrap();
        fs::write(supplies.join("ADP1/online"), "0\n").unwrap();
        let snap = neodesk_core::battery::read_sysfs(&supplies).expect("sysfs battery");
        let rows = battery_info_from_snapshot(&snap);
        let expected = [
            ("Charge", "88%"),
            ("Status", "On battery"),
            ("Power draw", "12.0 W"),
            ("Health", "80% of original capacity, 120 cycles"),
        ];
        assert_eq!(rows, expected.map(|(k, v)| (k.to_owned(), v.to_owned())));
    }

    #[test]
    fn sysfs_discovers_non_bat0_skips_peripherals_and_aggregates_multiple_batteries() {
        let root = tempfile::tempdir().unwrap();
        let supplies = root.path().join("power_supply");
        // Non-BAT0 battery (e.g. kernel test_power or Framework BAT1) using energy_* and power_now.
        fs::create_dir_all(supplies.join("test_battery")).unwrap();
        for (name, value) in [
            ("type", "Battery"),
            ("present", "1"),
            ("capacity", "50"),
            ("status", "Discharging"),
            ("energy_now", "25000000"),
            ("energy_full", "50000000"),
            ("energy_full_design", "55000000"),
            ("power_now", "10000000"),
            ("cycle_count", "15"),
        ] {
            fs::write(supplies.join("test_battery").join(name), format!("{value}\n")).unwrap();
        }
        // Peripheral mouse battery (scope=Device) and absent bay (present=0) must be ignored.
        fs::create_dir_all(supplies.join("hidpp_battery_0")).unwrap();
        for (name, value) in [("type", "Battery"), ("scope", "Device"), ("capacity", "10"), ("status", "Discharging")] {
            fs::write(supplies.join("hidpp_battery_0").join(name), format!("{value}\n")).unwrap();
        }
        fs::create_dir_all(supplies.join("BAT2")).unwrap();
        for (name, value) in [("type", "Battery"), ("present", "0"), ("capacity", "0"), ("status", "Unknown")] {
            fs::write(supplies.join("BAT2").join(name), format!("{value}\n")).unwrap();
        }
        fs::create_dir_all(supplies.join("test_ac")).unwrap();
        fs::write(supplies.join("test_ac/type"), "Mains\n").unwrap();
        fs::write(supplies.join("test_ac/online"), "0\n").unwrap();

        let single_rows = battery_info_from_snapshot(&neodesk_core::battery::read_sysfs(&supplies).expect("single"));
        assert_eq!(
            single_rows,
            [
                ("Charge".to_owned(), "50%".to_owned()),
                ("Status".to_owned(), "On battery, 2 h 30 min left".to_owned()),
                ("Power draw".to_owned(), "10.0 W".to_owned()),
                ("Health".to_owned(), "91% of original capacity, 15 cycles".to_owned()),
            ]
        );

        // Add a second system battery (BAT1: 150 Wh full, 100% charged, 5 W draw, 100% health).
        fs::create_dir_all(supplies.join("BAT1")).unwrap();
        for (name, value) in [
            ("type", "Battery"),
            ("present", "1"),
            ("capacity", "100"),
            ("status", "Full"),
            ("energy_now", "150000000"),
            ("energy_full", "150000000"),
            ("energy_full_design", "150000000"),
            ("power_now", "5000000"),
        ] {
            fs::write(supplies.join("BAT1").join(name), format!("{value}\n")).unwrap();
        }
        // Combined: (25 + 150) / (50 + 150) = 87.5% -> 87%, draw = 15.0 W, tte = 175/15 h = 11 h 40 min,
        // health = (50 + 150) / (55 + 150) = 97.56% -> 98%.
        let multi_rows = battery_info_from_snapshot(&neodesk_core::battery::read_sysfs(&supplies).expect("multi"));
        assert_eq!(
            multi_rows,
            [
                ("Charge".to_owned(), "87%".to_owned()),
                ("Status".to_owned(), "On battery, 11 h 40 min left".to_owned()),
                ("Power draw".to_owned(), "15.0 W".to_owned()),
                ("Health".to_owned(), "98% of original capacity".to_owned()),
            ]
        );
    }

    #[test]
    fn session_footer_lists_all_four_power_actions() {
        let actions = session_footer_actions();
        let names: Vec<&str> = actions.iter().map(|a| a.name).collect();
        assert_eq!(names, ["Lock", "Log out", "Restart", "Shut down"]);
        let icons: Vec<FooterIcon> = actions.iter().map(|a| a.icon).collect();
        assert_eq!(icons, [FooterIcon::Lock, FooterIcon::LogOut, FooterIcon::Restart, FooterIcon::ShutDown]);
    }

    #[test]
    fn brightness_controls_read_screen_and_keyboard_sysfs_and_skip_missing() {
        let root = tempfile::tempdir().unwrap();
        let screens = root.path().join("backlight");
        let leds = root.path().join("leds");
        assert!(build_brightness_controls(&screens, &leds).is_empty());

        fs::create_dir_all(screens.join("intel_backlight")).unwrap();
        fs::write(screens.join("intel_backlight/brightness"), "500\n").unwrap();
        fs::write(screens.join("intel_backlight/max_brightness"), "1000\n").unwrap();
        fs::create_dir_all(leds.join("apple::kbd_backlight")).unwrap();
        fs::write(leds.join("apple::kbd_backlight/brightness"), "64\n").unwrap();
        fs::write(leds.join("apple::kbd_backlight/max_brightness"), "255\n").unwrap();

        let controls = build_brightness_controls(&screens, &leds);
        assert_eq!(controls.len(), 2);
        assert_eq!(controls[0].label, "Display");
        assert_eq!(controls[0].value, 50);
        assert_eq!(controls[0].min, 1);
        assert_eq!(controls[1].label, "Keyboard");
        assert_eq!(controls[1].value, 25);
        assert_eq!(controls[1].min, 0);
    }

    #[test]
    fn night_light_toggle_persists_enabled_state_and_updates_section() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(NIGHT_LIGHT_FILE);

        let before = night_light_section(Some(&path));
        assert_eq!(before.title, "DISPLAY");
        assert_eq!(before.items.len(), 1);
        assert!(!before.items[0].active);
        assert_eq!(before.items[0].cells.get("status").map(String::as_str), Some("Off"));

        assert_eq!(toggle_night_light_at(&path), Ok(true));
        let on = night_light_section(Some(&path));
        assert!(on.items[0].active);
        assert_eq!(on.items[0].cells.get("status").map(String::as_str), Some("On"));
        assert_eq!(on.items[0].cells.get("detail").map(String::as_str), Some("Warm 4000 K"));

        assert_eq!(toggle_night_light_at(&path), Ok(false));
        let off = night_light_section(Some(&path));
        assert!(!off.items[0].active);
        assert_eq!(off.items[0].cells.get("status").map(String::as_str), Some("Off"));
    }
}
