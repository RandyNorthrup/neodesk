// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Power page: battery, power mode, keep awake, lid, idle timers; buttons, low battery, charge limit
//! (`neodesk.settings.pages.power`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use neodesk_core::pyvalue;
use serde_json::Value;

use neodesk_services::idle::PowerButtonAction;

use crate::settings::controls::build::{choice, group, info, slider, toggle};
use crate::settings::controls::{Control, Options, PageSpec, Res, Section, SettingError, always, fmt_g, get, set};
use crate::settings::system::backends::idle::{Idle, IdleSettings};
use crate::settings::system::backends::power::{AwakeInhibitor, Battery, PowerBackend};

/// The idle times offered, in minutes (0: never).
pub const MINUTES: [i64; 9] = [0, 1, 2, 5, 10, 15, 30, 60, 120];
/// Power profiles as the page names them.
pub const PROFILE_LABELS: [(&str, &str); 3] =
    [("power-saver", "Power saver"), ("balanced", "Balanced"), ("performance", "Performance")];
/// What the lid and keys can do.
pub const ACTION_LABELS: [(&str, &str); 6] = [
    ("suspend", "Sleep"),
    ("lock", "Lock the screen"),
    ("hibernate", "Hibernate"),
    ("suspend-then-hibernate", "Sleep, then hibernate"),
    ("poweroff", "Shut down"),
    ("ignore", "Do nothing"),
];
/// What the power button can do while signed in (stored per-user, no administrator needed).
pub const POWER_BUTTON_LABELS: [(&str, &str); 6] = [
    ("power-menu", "Show the power menu"),
    ("suspend", "Sleep"),
    ("hibernate", "Hibernate"),
    ("poweroff", "Shut down"),
    ("lock", "Lock the screen"),
    ("ignore", "Do nothing"),
];
/// What an almost empty battery can do.
pub const CRITICAL_LABELS: [(&str, &str); 3] =
    [("HybridSleep", "Hybrid sleep"), ("Hibernate", "Hibernate"), ("PowerOff", "Shut down")];
/// The charge limit slider's step.
pub const CHARGE_STEP: f64 = 5.0;
const CHARGE_LOWEST: f64 = 50.0;
const FULL: f64 = 100.0;
const MINUTES_PER_HOUR: i64 = 60;

/// Idle times as choices.
#[must_use]
pub fn minute_options() -> Options {
    MINUTES
        .iter()
        .map(|m| {
            let label = match m {
                0 => "Never".to_owned(),
                1 => "1 minute".to_owned(),
                _ => format!("{m} minutes"),
            };
            (m.to_string(), label)
        })
        .collect()
}

/// The known choices, plus the current value when it is something else (set outside NeoDesk).
#[must_use]
pub fn with_current(labels: &[(&str, &str)], current: &str) -> Options {
    let mut options: Options = labels.iter().map(|(v, l)| ((*v).to_owned(), (*l).to_owned())).collect();
    if !current.is_empty() && !labels.iter().any(|(v, _)| *v == current) {
        options.insert(0, (current.to_owned(), format!("{current} (set elsewhere)")));
    }
    options
}

/// Charge, state and time left.
#[must_use]
pub fn battery_text(battery: Option<&Battery>) -> String {
    let Some(battery) = battery else { return "No battery".to_owned() };
    let left = match battery.minutes_left.filter(|m| *m != 0) {
        Some(m) => format!(" · {} h {} min left", m.div_euclid(MINUTES_PER_HOUR), m.rem_euclid(MINUTES_PER_HOUR)),
        None => String::new(),
    };
    format!("{} % · {}{left}", fmt_g(battery.percent), battery.state)
}

/// Capacity now compared with new.
#[must_use]
pub fn health_text(battery: Option<&Battery>) -> String {
    match battery.and_then(|b| b.health) {
        Some(health) => format!("{} % of its original capacity", fmt_g(health)),
        None => "Not reported".to_owned(),
    }
}

/// Plain-English summary of what an inhibitor blocks when the app gave no distinct reason.
fn inhibitor_fallback_detail(blocks_idle: bool, blocks_sleep: bool) -> &'static str {
    match (blocks_idle, blocks_sleep) {
        (true, true) => "Keeping screen on and preventing sleep",
        (true, false) => "Keeping screen on",
        (false, true) => "Preventing sleep",
        (false, false) => "Keeping computer awake",
    }
}

/// Group active inhibitors by distinct application label with deduplicated plain-English reasons.
///
/// When an application holds both a `logind` inhibitor with an explicit reason (for example `sleep:shutdown`)
/// and a Wayland `zwp_idle_inhibit_manager_v1` surface inhibitor with no separate reason (`idle`), the entries
/// merge into one row under the application's explicit reason instead of repeating a generic fallback.
#[must_use]
pub fn summarize_awake_inhibitors(inhibitors: &[AwakeInhibitor]) -> Vec<(String, String)> {
    struct Entry {
        label: String,
        reasons: Vec<String>,
        blocks_idle: bool,
        blocks_sleep: bool,
    }
    let mut grouped: Vec<Entry> = Vec::new();
    for item in inhibitors {
        let label = if item.who.trim().is_empty() { "Application" } else { item.who.trim() };
        let reason = item.why.trim();
        let explicit = (!reason.is_empty() && !reason.eq_ignore_ascii_case(label)).then_some(reason);
        let blocks_idle = item.what.split(':').any(|w| w == "idle");
        let blocks_sleep = item.what.split(':').any(|w| w == "sleep");
        if let Some(entry) = grouped.iter_mut().find(|e| e.label == label) {
            entry.blocks_idle |= blocks_idle;
            entry.blocks_sleep |= blocks_sleep;
            if let Some(r) = explicit
                && !entry.reasons.iter().any(|existing| existing == r)
            {
                entry.reasons.push(r.to_owned());
            }
        } else {
            grouped.push(Entry {
                label: label.to_owned(),
                reasons: explicit.map_or_else(Vec::new, |r| vec![r.to_owned()]),
                blocks_idle,
                blocks_sleep,
            });
        }
    }
    grouped
        .into_iter()
        .map(|entry| {
            let text = if entry.reasons.is_empty() {
                inhibitor_fallback_detail(entry.blocks_idle, entry.blocks_sleep).to_owned()
            } else {
                entry.reasons.join(" · ")
            };
            (entry.label, text)
        })
        .collect()
}

fn awake_inhibitor_controls_cached(
    inhibitors: &[AwakeInhibitor],
    cache: &Rc<RefCell<BTreeMap<String, String>>>,
) -> Vec<Control> {
    let entries = summarize_awake_inhibitors(inhibitors);
    *cache.borrow_mut() = entries.iter().cloned().collect();
    entries
        .into_iter()
        .map(|(label, fallback)| {
            let cache = Rc::clone(cache);
            let key = label.clone();
            info(&label, always(move || cache.borrow().get(&key).cloned().unwrap_or_else(|| fallback.clone())))
        })
        .collect()
}

/// Build one read-only info row per distinct app currently keeping the computer awake.
#[must_use]
pub fn awake_inhibitor_controls(inhibitors: &[AwakeInhibitor]) -> Vec<Control> {
    let cache = Rc::new(RefCell::new(BTreeMap::new()));
    awake_inhibitor_controls_cached(inhibitors, &cache)
}

/// Python's `int(value)` of a menu's value.
///
/// # Errors
/// Not a whole number (Python's message).
pub fn int(value: &str) -> Res<i64> {
    pyvalue::to_int(&Value::String(value.to_owned())).map_err(SettingError)
}

/// Change the idle settings shared by the Power and Lock & login pages.
///
/// # Errors
/// They cannot be read or are refused.
pub fn set_idle(idle: &Idle, change: impl FnOnce(&mut IdleSettings)) -> Res<()> {
    let mut settings = idle.read()?;
    change(&mut settings);
    idle.write(&settings)
}

/// A choice of idle minutes, read from and written to one of the idle settings.
pub fn idle_choice(
    label: &str,
    idle: &Rc<Idle>,
    read: fn(&IdleSettings) -> i64,
    write: fn(&mut IdleSettings, i64),
    description: &str,
) -> Control {
    let (reading, writing) = (Rc::clone(idle), Rc::clone(idle));
    choice(
        label,
        always(minute_options),
        get(move || Ok(read(&reading.read()?).to_string())),
        set(move |value: String| {
            let minutes = int(&value)?;
            set_idle(&writing, |s| write(s, minutes))
        }),
        description,
    )
}

/// The page's settings and their backends.
pub struct PowerPage {
    power: Rc<dyn PowerBackend>,
    idle: Rc<Idle>,
}

impl PowerPage {
    /// Bind the page.
    #[must_use]
    pub fn new(power: Rc<dyn PowerBackend>, idle: Rc<Idle>) -> Rc<Self> {
        Rc::new(Self { power, idle })
    }

    /// A choice for what a logind key does.
    fn button(&self, label: &str, key: &'static str, description: &str) -> Control {
        let (p1, p2, p3) = (Rc::clone(&self.power), Rc::clone(&self.power), Rc::clone(&self.power));
        choice(
            label,
            always(move || with_current(&ACTION_LABELS, &p1.button(key))),
            always(move || p2.button(key)),
            set(move |action: String| p3.set_button(key, &action)),
            description,
        )
    }

    /// A per-user choice for what the power button does while signed in (stored in `idle.toml`, no admin password).
    fn power_button_choice(&self) -> Control {
        let (reading, writing) = (Rc::clone(&self.idle), Rc::clone(&self.idle));
        choice(
            "Power button",
            always(|| POWER_BUTTON_LABELS.iter().map(|(v, l)| ((*v).to_owned(), (*l).to_owned())).collect()),
            get(move || Ok(reading.read()?.power_button.as_str().to_owned())),
            set(move |value: String| {
                let action = PowerButtonAction::parse(&value)
                    .ok_or_else(|| SettingError(format!("unknown power button action '{value}'")))?;
                set_idle(&writing, |s| s.power_button = action)
            }),
            "",
        )
    }

    /// Basic settings (hardware-adaptive `H238`: hides Battery & Lid sections on desktops without them).
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let p = |page: &Rc<Self>| Rc::clone(&page.power);
        let has_battery = self.power.battery().ok().flatten().is_some();
        let has_lid = self.power.has_lid();
        let has_profiles = !self.power.profiles().is_empty();

        let mut sections = Vec::new();
        if has_battery {
            let (b1, b2) = (p(self), p(self));
            sections.push(Section::new(
                "Battery",
                vec![
                    info("Battery", get(move || Ok(battery_text(b1.battery()?.as_ref())))),
                    info("Battery health", get(move || Ok(health_text(b2.battery()?.as_ref())))),
                ],
            ));
        }

        let (p1, p2, p3, p4, p5, p6) = (p(self), p(self), p(self), p(self), p(self), p(self));
        let mut mode_controls = Vec::new();
        if has_profiles {
            mode_controls.push(choice(
                "Power mode",
                always(move || {
                    p1.profiles()
                        .into_iter()
                        .map(|name| {
                            let label = PROFILE_LABELS
                                .iter()
                                .find(|(k, _)| *k == name)
                                .map_or_else(|| name.clone(), |(_, l)| (*l).to_owned());
                            (name, label)
                        })
                        .collect()
                }),
                always(move || p2.profile()),
                set(move |name: String| p3.set_profile(&name)),
                "Power saver gives longer battery life",
            ));
        }
        mode_controls.push(toggle(
            "Keep awake",
            always(move || p4.keeping_awake()),
            set(move |on: bool| p5.keep_awake(on)),
            "The screen stays on and the computer does not sleep or lock while this is on",
        ));
        let awake_reasons = Rc::new(RefCell::new(BTreeMap::new()));
        mode_controls.push(group(
            "Kept awake by",
            always(move || awake_inhibitor_controls_cached(&p6.awake_inhibitors(), &awake_reasons)),
            "",
            "",
        ));
        sections.push(Section::new("Power mode", mode_controls));

        sections.push(Section::new(
            "When idle",
            vec![
                idle_choice(
                    "Turn the screen off after",
                    &self.idle,
                    |s| s.screen_off_minutes,
                    |s, m| s.screen_off_minutes = m,
                    "",
                ),
                idle_choice("Sleep after", &self.idle, |s| s.sleep_minutes, |s, m| s.sleep_minutes = m, ""),
            ],
        ));

        if has_lid {
            sections.push(Section::new(
                "Lid",
                vec![
                    self.button(
                        "When the lid is closed",
                        "HandleLidSwitch",
                        "Changing this asks for the administrator password",
                    ),
                    self.button("When the lid is closed on mains power", "HandleLidSwitchExternalPower", ""),
                ],
            ));
        }
        sections
    }

    /// Advanced settings (hardware-adaptive `H238`: hides Battery section & charge limit when unsupported).
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let mut sections = vec![
            Section::new("Buttons", vec![self.power_button_choice(), self.button("Sleep key", "HandleSuspendKey", "")]),
            Section::new(
                "Locking",
                vec![idle_choice(
                    "Lock the screen after",
                    &self.idle,
                    |s| s.lock_minutes,
                    |s, m| s.lock_minutes = m,
                    "Also on the Lock & login page",
                )],
            ),
        ];
        if self.power.battery().ok().flatten().is_some() {
            let (c1, c2, c3) = (Rc::clone(&self.power), Rc::clone(&self.power), Rc::clone(&self.power));
            let mut bat_controls = vec![choice(
                "When the battery is almost empty",
                always(move || with_current(&CRITICAL_LABELS, &c1.critical_action())),
                always(move || c2.critical_action()),
                set(move |action: String| c3.set_critical_action(&action)),
                "",
            )];
            if self.power.charge_limit().is_some() {
                let (reading, writing) = (Rc::clone(&self.power), Rc::clone(&self.power));
                bat_controls.push(slider(
                    "Stop charging at",
                    CHARGE_LOWEST,
                    FULL,
                    CHARGE_STEP,
                    #[allow(clippy::cast_precision_loss)] // a percentage
                    always(move || reading.charge_limit().filter(|l| *l != 0).map_or(FULL, |l| l as f64)),
                    #[allow(clippy::cast_possible_truncation)] // Python's int(): toward zero
                    set(move |percent: f64| writing.set_charge_limit(percent.trunc() as i64)),
                    " %",
                    "A lower limit makes the battery last more years",
                ));
            }
            sections.push(Section::new("Battery", bat_controls));
        }
        sections
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new("power", "Power", "battery-good-symbolic", move || basic.basic(), move || advanced.advanced())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::controls::options as menu;
    use crate::settings::structure;
    use crate::settings::system::backends::test_support::{FakePower, Found};

    fn page(power: &Rc<FakePower>, root: &std::path::Path) -> Rc<PowerPage> {
        let backend: Rc<dyn PowerBackend> = Rc::clone(power) as Rc<dyn PowerBackend>;
        PowerPage::new(backend, Rc::new(Idle::new(root)))
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let root = tempfile::tempdir().unwrap();
        let spec = page(&Rc::new(FakePower::new(true, Some(80))), root.path()).spec();
        assert_eq!(structure::render(&spec), structure::golden("power"));
    }

    #[test]
    fn each_control_reaches_its_backend() {
        let root = tempfile::tempdir().unwrap();
        let power = Rc::new(FakePower::new(true, Some(80)));
        let view = page(&power, root.path());
        let found = Found::of([view.basic(), view.advanced()].concat());
        assert_eq!((found.info("Battery").get)().unwrap(), "64 % · On battery · 2 h 15 min left");
        assert_eq!((found.info("Battery health").get)().unwrap(), "91 % of its original capacity");
        (found.choice("Power mode").set)("performance".to_owned()).unwrap();
        (found.toggle("Keep awake").set)(true).unwrap();
        assert_eq!((power.active.borrow().as_str(), power.awake.get()), ("performance", true));
        (found.choice("Turn the screen off after").set)("5".to_owned()).unwrap();
        (found.choice("Sleep after").set)("60".to_owned()).unwrap();
        (found.choice("Lock the screen after").set)("2".to_owned()).unwrap();
        assert_eq!((found.choice("Power button").get)().unwrap(), "power-menu");
        (found.choice("Power button").set)("ignore".to_owned()).unwrap();
        let idle = Idle::new(root.path());
        let expected = IdleSettings {
            lock_minutes: 2,
            screen_off_minutes: 5,
            sleep_minutes: 60,
            lock_on_suspend: false,
            power_button: PowerButtonAction::Nothing,
        };
        assert_eq!(idle.read().unwrap(), expected, "nothing configured before");
        (found.choice("When the lid is closed").set)("lock".to_owned()).unwrap();
        (found.choice("When the battery is almost empty").set)("Hibernate".to_owned()).unwrap();
        (found.slider("Stop charging at").set)(75.9).unwrap();
        let calls: Vec<Vec<String>> = power.calls.borrow().clone();
        let expected: Vec<Vec<String>> =
            [&["button", "HandleLidSwitch", "lock"][..], &["critical", "Hibernate"], &["charge", "75"]]
                .iter()
                .map(|call| call.iter().map(|c| (*c).to_owned()).collect())
                .collect();
        assert_eq!(calls, expected);
        let first = |label: &str| (found.choice(label).options)().unwrap()[0].clone();
        assert_eq!(first("Power button"), ("power-menu".to_owned(), "Show the power menu".to_owned()));
        assert_eq!(first("When the lid is closed"), ("suspend".to_owned(), "Sleep".to_owned()));
        assert_eq!(
            (found.choice("Sleep after").set)("soon".to_owned()),
            Err(SettingError::new("invalid literal for int() with base 10: 'soon'"))
        );
    }

    #[test]
    fn desktop_without_battery_or_lid_hides_laptop_clutter() {
        let root = tempfile::tempdir().unwrap();
        let view = page(&Rc::new(FakePower::new(false, None)), root.path());
        let found = Found::of([view.basic(), view.advanced()].concat());
        assert!(!found.has("Battery"), "desktop without battery hides Battery info");
        assert!(!found.has("Battery health"), "desktop without battery hides Battery health");
        assert!(!found.has("When the lid is closed"), "desktop without lid hides Lid section");
        assert!(!found.has("When the battery is almost empty"), "desktop hides critical battery action");
        assert!(!found.has("Battery charge limit"), "desktop hides unsupported charge limit clutter");
        assert!(!found.has("Stop charging at"));
        assert!(found.has("Keep awake"));
        assert!(found.has("Sleep after"));
        assert_eq!(minute_options()[..3], menu(&[("0", "Never"), ("1", "1 minute"), ("2", "2 minutes")]));

        // A laptop whose battery cannot set a charge limit keeps Battery but hides the unsupported slider.
        let laptop_no_limit = page(&Rc::new(FakePower::new(true, None)), root.path());
        let f_lap = Found::of([laptop_no_limit.basic(), laptop_no_limit.advanced()].concat());
        assert!(f_lap.has("Battery"));
        assert!(f_lap.has("When the lid is closed"));
        assert!(!f_lap.has("Stop charging at"));
        assert!(!f_lap.has("Battery charge limit"));
    }

    #[test]
    fn kept_awake_by_lists_active_apps_and_is_empty_when_none() {
        let root = tempfile::tempdir().unwrap();
        let power = Rc::new(FakePower::new(false, None));
        let view = page(&power, root.path());
        let found = Found::of(view.basic());
        let grp = found.group("Kept awake by");
        assert!((grp.controls)().unwrap().is_empty());

        power.inhibitors.replace(vec![
            AwakeInhibitor { who: "VLC".to_owned(), why: "Playing video".to_owned(), what: "idle".to_owned() },
            AwakeInhibitor { who: "VLC".to_owned(), why: "Full-screen playback".to_owned(), what: "idle".to_owned() },
            AwakeInhibitor { who: "Backup".to_owned(), why: String::new(), what: "sleep:idle".to_owned() },
        ]);
        let children = (grp.controls)().unwrap();
        assert_eq!(children.len(), 2);
        let Control::Info(vlc) = &children[0] else { panic!("expected Info") };
        assert_eq!(vlc.label, "VLC");
        assert_eq!((vlc.get)().unwrap(), "Playing video · Full-screen playback");
        let Control::Info(backup) = &children[1] else { panic!("expected Info") };
        assert_eq!(backup.label, "Backup");
        assert_eq!((backup.get)().unwrap(), "Keeping screen on and preventing sleep");

        // When reasons change while labels stay identical (as Service::group retains child controls),
        // refreshing the group updates the cached values read by the retained Info getters.
        power.inhibitors.replace(vec![
            AwakeInhibitor { who: "VLC".to_owned(), why: "Streaming live".to_owned(), what: "idle".to_owned() },
            AwakeInhibitor { who: "VLC".to_owned(), why: String::new(), what: "idle".to_owned() },
            AwakeInhibitor { who: "Backup".to_owned(), why: String::new(), what: "sleep".to_owned() },
            AwakeInhibitor { who: "Backup".to_owned(), why: String::new(), what: "idle".to_owned() },
            AwakeInhibitor { who: "Game Mode".to_owned(), why: String::new(), what: "idle".to_owned() },
        ]);
        let refreshed = (grp.controls)().unwrap();
        assert_eq!((vlc.get)().unwrap(), "Streaming live");
        assert_eq!((backup.get)().unwrap(), "Keeping screen on and preventing sleep");
        assert_eq!(refreshed.len(), 3);
        let Control::Info(gm) = &refreshed[2] else { panic!("expected Info") };
        assert_eq!(gm.label, "Game Mode");
        assert_eq!((gm.get)().unwrap(), "Keeping screen on");
    }
}
