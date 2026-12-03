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
use std::fs;
use std::path::Path;
use std::rc::Rc;

use zbus::zvariant::{OwnedValue, Value};

use super::frame::{Action, Anchor, Column, Item, Menu, MenuSpec, Section, cells, label};
use crate::dbus::{self, Props};
use neodesk_services::keep_awake::{self, KeepAwake};
use neodesk_services::power_actions::{self, Action as SessionAction};

use crate::power::Power;

/// The flyout's layer namespace.
pub const NAME: &str = "battery-menu";
const TITLE: &str = "Power";
const SUPPLIES: &str = "/sys/class/power_supply";
const BATTERY: &str = "/sys/class/power_supply/BAT0";
const PROFILES: [(&str, &str, &str); 3] = [
    ("power-saver", "Power saver", "Longer battery life, slower"),
    ("balanced", "Balanced", "Everyday use"),
    ("performance", "Performance", "Fastest, uses more power"),
];
const DURATIONS: [(Option<i64>, &str); 3] =
    [(Some(3600), "For 1 hour"), (Some(7200), "For 2 hours"), (None, "Until I turn it off")];
/// The table's columns.
pub const COLUMNS: [Column; 3] = [Column::name("name"), Column::dim("detail"), Column::dim("status")];
const UPOWER_CHARGING: i64 = 1;
const UPOWER_DISCHARGING: i64 = 2;
const UPOWER_FULL: i64 = 4;
const MIN_DRAW_W: f64 = 0.05;
const FULL_PERCENT: f64 = 100.0;
const SECONDS_PER_MINUTE: f64 = 60.0;
const MINUTES_PER_HOUR: i64 = 60;
/// µV x µA in W.
const MICRO: f64 = 1e12;

fn read(path: &Path) -> String {
    fs::read_to_string(path).map_or_default(|t| t.trim().to_owned())
}

fn int(path: &Path) -> Option<i64> {
    let value = read(path);
    let digits = value.strip_prefix('-').unwrap_or(&value);
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())).then(|| value.parse().ok()).flatten()
}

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

fn owned(value: &Value<'_>) -> OwnedValue {
    value.try_to_owned().unwrap_or_else(|_| OwnedValue::from(false))
}

/// The same keys as UPower, from sysfs (used only when UPower is not available).
#[must_use]
#[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
pub fn sysfs_props(battery: &Path, supplies: &Path) -> Props {
    let plugged = fs::read_dir(supplies).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|supply| read(&supply.path().join("type")) == "Mains" && read(&supply.path().join("online")) == "1")
    });
    let state = match read(&battery.join("status")).as_str() {
        "Charging" => UPOWER_CHARGING,
        "Discharging" => UPOWER_DISCHARGING,
        "Full" => UPOWER_FULL,
        _ => 0,
    };
    let mut props = Props::new();
    if let Some(capacity) = int(&battery.join("capacity")) {
        props.insert("Percentage".into(), OwnedValue::from(capacity));
    }
    props.insert("State".into(), OwnedValue::from(state));
    props.insert("OnBattery".into(), OwnedValue::from(!plugged));
    let (volts, amps) = (int(&battery.join("voltage_now")), int(&battery.join("current_now")));
    let rate = match (volts, amps) {
        (Some(v), Some(a)) if v != 0 && a != 0 => v as f64 * a.abs() as f64 / MICRO,
        _ => 0.0,
    };
    props.insert("EnergyRate".into(), owned(&Value::F64(rate)));
    let full = int(&battery.join("charge_full")).filter(|v| *v != 0).or_else(|| int(&battery.join("energy_full")));
    let design = int(&battery.join("charge_full_design"))
        .filter(|v| *v != 0)
        .or_else(|| int(&battery.join("energy_full_design")));
    if let (Some(full), Some(design)) = (full.filter(|v| *v != 0), design.filter(|v| *v != 0)) {
        props.insert("Capacity".into(), owned(&Value::F64(FULL_PERCENT * full as f64 / design as f64)));
    }
    if let Some(cycles) = int(&battery.join("cycle_count")) {
        props.insert("ChargeCycles".into(), OwnedValue::from(cycles));
    }
    props
}

/// A property as Python's `_number` read it: an integer or a float (a boolean is 0).
fn number(props: &Props, name: &str) -> f64 {
    match props.get(name).map(|v| &**v) {
        Some(Value::Bool(_)) | None => 0.0,
        Some(other) => dbus::value_number(other).unwrap_or(0.0),
    }
}

/// `(label, value)` rows describing the battery, from UPower's properties (or [`sysfs_props`]).
#[must_use]
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
pub fn battery_info(props: &Props) -> Vec<(String, String)> {
    let state = props.get("State").and_then(|v| match &**v {
        Value::Bool(_) => None,
        other => dbus::value_integer(other),
    });
    let on_battery = props.get("OnBattery").is_some_and(|v| match &**v {
        Value::Bool(b) => *b,
        other => dbus::value_number(other).is_some_and(|n| n != 0.0),
    });
    let status = if state == Some(UPOWER_CHARGING) {
        let left = number(props, "TimeToFull");
        format!("Charging{}", if left > 0.0 { format!(", full in {}", duration(left)) } else { String::new() })
    } else if state == Some(UPOWER_DISCHARGING) || on_battery {
        let left = number(props, "TimeToEmpty");
        format!("On battery{}", if left > 0.0 { format!(", {} left", duration(left)) } else { String::new() })
    } else if state == Some(UPOWER_FULL) {
        "Plugged in, fully charged".to_owned()
    } else {
        "Plugged in, not charging".to_owned()
    };
    // Whole percent rounded down, like the kernel's capacity file that Waybar shows (91.6 → 91, not 92).
    let charge = match props.get("Percentage").map(|v| &**v) {
        Some(Value::Bool(_)) => "0%".to_owned(), // Python took a boolean for the number 0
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
            Value::Bool(_) => None,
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
            cells(&[("name", "Off"), ("detail", "Sleeps as usual"), ("status", "")]),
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
            Item::new(cells(&[("name", name), ("detail", "No sleep or idle lock"), ("status", &status)]), Some(action))
                .active(active)
                .key(&key),
        );
    }
    let lid = state.map_or_else(|| awake.lid_preference(), |s| s.lid);
    let toggler = Rc::clone(awake);
    keep.items.push(
        Item::new(
            cells(&[
                ("name", "Also with the lid closed"),
                ("detail", "Runs warm: not in a bag"),
                ("status", if lid { "on" } else { "off" }),
            ]),
            Some(Rc::new(move || toggler.toggle_lid())),
        )
        .active(lid)
        .key("lid"),
    );
    vec![modes, keep, session_section()]
}

/// The Power flyout's `SESSION` section (Lock, Log out, Restart, Shut down).
#[must_use]
pub fn session_section() -> Section {
    let mut session = Section::new("SESSION", None);
    for (key, name, detail, action) in [
        ("session-lock", "Lock", "Lock the screen", SessionAction::Lock),
        ("session-logout", "Log out", "End this session", SessionAction::LogOut),
        ("session-restart", "Restart", "Reboot the computer", SessionAction::Restart),
        ("session-shutdown", "Shut down", "Power off the computer", SessionAction::ShutDown),
    ] {
        session.items.push(
            Item::new(
                cells(&[("name", name), ("detail", detail), ("status", "")]),
                Some(Rc::new(move || power_actions::run(action))),
            )
            .key(key),
        );
    }
    session
}

/// The battery rows: from UPower, with its on-battery state, else from sysfs.
#[must_use]
pub fn info_of(source: &Power) -> Vec<(String, String)> {
    let mut props = source.battery.borrow().clone();
    let has_percentage = props.contains_key("Percentage");
    if !has_percentage {
        props = sysfs_props(Path::new(BATTERY), Path::new(SUPPLIES));
    } else if let Some(on_battery) = source.on_battery.get() {
        props.insert("OnBattery".into(), OwnedValue::from(on_battery));
    }
    battery_info(&props)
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
        spec.searchable = false;
        spec.settings_page = Some("power");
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
    use super::*;

    fn props(pairs: &[(&str, Value<'static>)]) -> Props {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), v.try_to_owned().unwrap())).collect()
    }

    #[test]
    fn the_battery_reads_as_battery_menu_wrote_it() {
        let discharging = props(&[
            ("Percentage", Value::F64(91.6)),
            ("State", Value::U32(2)),
            ("TimeToEmpty", Value::I64(7500)),
            ("EnergyRate", Value::F64(6.25)),
            ("Capacity", Value::F64(88.4)),
            ("ChargeCycles", Value::I32(140)),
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
        let full = props(&[("Percentage", Value::F64(100.0)), ("State", Value::U32(4))]);
        assert_eq!(battery_info(&full)[1].1, "Plugged in, fully charged");
        assert_eq!(battery_info(&Props::new())[0].1, "unknown");
        assert_eq!(duration(2700.0), "45 min");
    }

    #[test]
    fn without_upower_the_kernel_is_read() {
        // tests/integration/test_bar_power.py::test_without_upower_the_kernel_is_read, the same files and rows
        let root = tempfile::tempdir().unwrap();
        let supplies = root.path().join("power_supply");
        fs::create_dir_all(supplies.join("BAT0")).unwrap();
        fs::create_dir_all(supplies.join("ADP1")).unwrap();
        for (name, value) in [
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
        let rows = battery_info(&sysfs_props(&supplies.join("BAT0"), &supplies));
        let expected = [
            ("Charge", "88%"),
            ("Status", "On battery"),
            ("Power draw", "12.0 W"),
            ("Health", "80% of original capacity, 120 cycles"),
        ];
        assert_eq!(rows, expected.map(|(k, v)| (k.to_owned(), v.to_owned())));
    }

    #[test]
    fn session_section_lists_all_four_power_actions() {
        let section = session_section();
        assert_eq!(section.title, "SESSION");
        let names: Vec<&str> = section.items.iter().filter_map(|i| i.cells.get("name").map(String::as_str)).collect();
        assert_eq!(names, ["Lock", "Log out", "Restart", "Shut down"]);
        assert!(section.items.iter().all(|i| i.action.is_some()));
    }
}
