// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Power and battery: UPower (battery), power-profiles-daemon, logind (buttons), keep awake and the helper
//! (`neodesk.settings.backends.power`).
//!
//! Reading needs no privileges. Changing what the lid and power button do, the low-battery action and the charge
//! limit goes through the polkit helper (one administrator prompt each). Keep awake is the bar's
//! ([`neodesk_services::keep_awake`]: the user unit keep-awake.service), so the page and the bar's power flyout show
//! and change one state.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gio_unix::DesktopAppInfo;
use glib::Variant;
use neodesk_core::compositor::neodesk::{Event as CompEvent, WireIdleInhibitor};
use neodesk_core::pyvalue;
use neodesk_services::compositor::NeoDeskClient;
use neodesk_services::dbus::{self, Subscription};
use neodesk_services::idle::{LOGIND, LOGIND_MANAGER, LOGIND_PATH};
use neodesk_services::keep_awake::KeepAwake;
use serde_json::Value;

use super::{LazyBus, effective, inner, millis};
use crate::settings::controls::{Res, SettingError};
use crate::settings::tools::{self, Helper};

/// UPower's bus name (and its manager's interface).
pub const UPOWER: &str = "org.freedesktop.UPower";
/// The battery as one device.
pub const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
/// A UPower device.
pub const DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
/// power-profiles-daemon (its bus name and interface).
pub const PROFILES_BUS: &str = "org.freedesktop.UPower.PowerProfiles";
/// power-profiles-daemon's object.
pub const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// How long a service may take to answer.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// UPower's device kind of a battery.
pub const BATTERY_TYPE: u32 = 2;
const CHARGING: u32 = 1;
const SECONDS_PER_MINUTE: i64 = 60;
/// UPower's states, as the page names them.
pub const STATES: [(u32, &str); 6] =
    [(1, "Charging"), (2, "On battery"), (3, "Empty"), (4, "Fully charged"), (5, "Not charging"), (6, "On battery")];
/// logind's configuration, in reading order.
pub const LOGIND_CONFIGS: [&str; 3] =
    ["/usr/lib/systemd/logind.conf.d", "/etc/systemd/logind.conf", "/etc/systemd/logind.conf.d"];
/// What logind does when its configuration says nothing.
pub const LOGIND_DEFAULTS: [(&str, &str); 4] = [
    ("HandleLidSwitch", "suspend"),
    ("HandleLidSwitchExternalPower", "suspend"),
    ("HandlePowerKey", "poweroff"),
    ("HandleSuspendKey", "suspend"),
];
/// UPower's configuration, in reading order.
pub const UPOWER_CONFIGS: [&str; 2] = ["/etc/UPower/UPower.conf", "/etc/UPower/UPower.conf.d"];
/// What UPower does with an almost empty battery when its configuration says nothing.
pub const DEFAULT_CRITICAL_ACTION: &str = "HybridSleep";
/// The batteries.
pub const POWER_SUPPLY: &str = "/sys/class/power_supply";
/// A battery's charge limit file.
pub const CHARGE_FILE: &str = "charge_control_end_threshold";

/// The battery as UPower reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    /// Charge in percent (whole).
    pub percent: f64,
    /// Charging, on battery…
    pub state: String,
    /// To empty when discharging, to full when charging.
    pub minutes_left: Option<i64>,
    /// Capacity now as a share of the design capacity, in percent.
    pub health: Option<f64>,
}

/// An active app or component keeping the computer awake via `systemd-logind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwakeInhibitor {
    /// Human-readable app or component name (`who`).
    pub who: String,
    /// Reason given by the app (`why`).
    pub why: String,
    /// Colon-separated capabilities blocked (`idle`, `sleep`, …).
    pub what: String,
}

/// Parse `org.freedesktop.login1.Manager.ListInhibitors()` (`a(ssssuu)`) into active app awake inhibitors.
///
/// Keeps only `"block"` inhibitors that hold off `"idle"` or `"sleep"` and omits NeoDesk's own
/// `"Keep awake"` toggle (which already has a dedicated switch directly above).
#[must_use]
pub fn parse_awake_inhibitors(reply: &Variant) -> Vec<AwakeInhibitor> {
    let items = if reply.type_().as_str().starts_with('(') && reply.n_children() > 0 {
        reply.child_value(0)
    } else {
        reply.clone()
    };
    let Some(entries) = items.get::<Vec<(String, String, String, String, u32, u32)>>() else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter(|(what, who, _why, mode, _uid, _pid)| {
            mode == "block" && who != "Keep awake" && what.split(':').any(|token| token == "idle" || token == "sleep")
        })
        .map(|(what, who, why, _mode, _uid, _pid)| AwakeInhibitor { who, why, what })
        .collect()
}

/// Resolve a compositor-reported Wayland surface inhibitor (`app_id` and `title`) to the same
/// human-readable application label used by `portal_inhibit` and `logind` so entries merge cleanly by app.
fn resolve_compositor_inhibitor_label(app_id: &str, title: &str, existing_who: &[&str]) -> String {
    let trimmed_id = app_id.trim();
    let trimmed_title = title.trim();
    if !trimmed_id.is_empty() {
        let stem = trimmed_id.strip_suffix(".desktop").unwrap_or(trimmed_id);
        let candidates = [format!("{stem}.desktop"), format!("{}.desktop", stem.to_ascii_lowercase())];
        for desktop_id in &candidates {
            if let Some(info) = DesktopAppInfo::new(desktop_id) {
                let display = info.display_name();
                if !display.trim().is_empty() {
                    return display.trim().to_owned();
                }
            }
        }
        if let Some(matched) = existing_who.iter().find(|who| {
            let w = who.trim();
            let w_stem = w.strip_suffix(".desktop").unwrap_or(w);
            w_stem.eq_ignore_ascii_case(stem)
        }) {
            return (*matched).to_owned();
        }
        if !trimmed_title.is_empty() {
            return trimmed_title.to_owned();
        }
        return trimmed_id.to_owned();
    }
    if !trimmed_title.is_empty() {
        return trimmed_title.to_owned();
    }
    "Application".to_owned()
}

/// Merge compositor-reported idle inhibitors (`zwp_idle_inhibit_manager_v1` surfaces and Game Mode)
/// alongside `systemd-logind` inhibitors so Settings shows every active awake blocker under one app list.
#[must_use]
pub fn merge_compositor_inhibitors(
    mut logind: Vec<AwakeInhibitor>,
    compositor: &[WireIdleInhibitor],
) -> Vec<AwakeInhibitor> {
    for item in compositor {
        let existing_who: Vec<&str> = logind.iter().map(|entry| entry.who.as_str()).collect();
        let who = resolve_compositor_inhibitor_label(&item.app_id, &item.title, &existing_who);
        logind.push(AwakeInhibitor { who, why: item.reason.clone(), what: "idle".to_owned() });
    }
    logind
}

/// What the Power page reads and changes (tests pass a fake).
pub trait PowerBackend {
    /// The battery, or None on a computer without one.
    ///
    /// # Errors
    /// UPower did not answer.
    fn battery(&self) -> Res<Option<Battery>>;
    /// Whether this machine has a physical laptop lid switch.
    fn has_lid(&self) -> bool {
        self.battery().ok().flatten().is_some()
    }
    /// Power profiles this computer offers.
    fn profiles(&self) -> Vec<String>;
    /// The active profile ("" when power-profiles-daemon is not running).
    fn profile(&self) -> String;
    /// Switch power profile.
    ///
    /// # Errors
    /// Not a profile here, or the daemon refused.
    fn set_profile(&self, name: &str) -> Res<()>;
    /// Whether keep awake is on (from the bar, a terminal or this page): idle actions and sleep held off.
    fn keeping_awake(&self) -> bool;
    /// Hold off idle actions and sleep until switched off (or stop).
    ///
    /// # Errors
    /// There is no session bus to reach systemd's user instance on.
    fn keep_awake(&self, on: bool) -> Res<()>;
    /// Active apps currently keeping the computer awake (blocking `idle` or `sleep`).
    fn awake_inhibitors(&self) -> Vec<AwakeInhibitor> {
        Vec::new()
    }
    /// What a logind key is set to.
    fn button(&self, key: &str) -> String;
    /// Change what a logind key does.
    ///
    /// # Errors
    /// The helper refused.
    fn set_button(&self, key: &str, action: &str) -> Res<()>;
    /// What happens when the battery is almost empty.
    fn critical_action(&self) -> String;
    /// Change the low-battery action.
    ///
    /// # Errors
    /// The helper refused.
    fn set_critical_action(&self, action: &str) -> Res<()>;
    /// The charge limit in percent (None: this battery cannot limit charging).
    fn charge_limit(&self) -> Option<i64>;
    /// Stop charging at `percent`.
    ///
    /// # Errors
    /// The helper refused.
    fn set_charge_limit(&self, percent: i64) -> Res<()>;
}

/// Where the backend reads the system's configuration (tests point it at files of their own).
#[derive(Debug, Clone)]
pub struct PowerFiles {
    /// logind's configuration.
    pub logind_configs: Vec<PathBuf>,
    /// UPower's configuration.
    pub upower_configs: Vec<PathBuf>,
    /// `/sys/class/power_supply`.
    pub power_supply: PathBuf,
}

impl Default for PowerFiles {
    fn default() -> Self {
        Self {
            logind_configs: LOGIND_CONFIGS.iter().map(PathBuf::from).collect(),
            upower_configs: UPOWER_CONFIGS.iter().map(PathBuf::from).collect(),
            power_supply: PathBuf::from(POWER_SUPPLY),
        }
    }
}

/// Battery, profiles, buttons, keep awake and charge limit for Settings.
pub struct Power {
    bus: LazyBus,
    helper: Helper,
    files: PowerFiles,
    /// Keep awake: the user unit keep-awake.service, as the bar's power flyout shows and changes it.
    awake: Rc<KeepAwake>,
    /// Native compositor IPC client for visible Wayland idle inhibitors and Game Mode (when running under `neodesk-comp`).
    compositor: Option<NeoDeskClient>,
    /// Live subscription to `org.freedesktop.login1` `BlockInhibited` updates.
    inhibitor_watch: RefCell<Option<Subscription>>,
}

/// A number inside a variant, as Python compares it (ints and doubles).
fn number(value: &Variant) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)] // D-Bus integers are compared, not computed with
    let int = |v: i128| Some(v as f64);
    if let Some(v) = value.get::<u32>() {
        return int(i128::from(v));
    }
    if let Some(v) = value.get::<i64>() {
        return int(i128::from(v));
    }
    if let Some(v) = value.get::<u64>() {
        return int(i128::from(v));
    }
    if let Some(v) = value.get::<i32>() {
        return int(i128::from(v));
    }
    value.get::<f64>()
}

impl Power {
    /// `awake` is keep awake on the session bus; tests pass a private bus, fake files and a recording helper.
    #[must_use]
    pub fn new(bus: LazyBus, helper: Helper, files: PowerFiles, awake: Rc<KeepAwake>) -> Self {
        Self::with_compositor(bus, helper, files, awake, None)
    }

    /// As [`Self::new`], also reading visible Wayland idle inhibitors and Game Mode from `compositor`.
    #[must_use]
    pub fn with_compositor(
        bus: LazyBus,
        helper: Helper,
        files: PowerFiles,
        awake: Rc<KeepAwake>,
        compositor: Option<NeoDeskClient>,
    ) -> Self {
        Self { bus, helper, files, awake, compositor, inhibitor_watch: RefCell::new(None) }
    }

    /// Watch `org.freedesktop.login1` `BlockInhibited` changes and `neodesk-comp` idle-inhibitor updates live.
    pub fn watch_inhibitors(self: &Rc<Self>, on_change: Rc<dyn Fn()>) {
        if let Some(comp) = &self.compositor {
            let notify = Rc::clone(&on_change);
            comp.listen(Rc::new(move |event| {
                if matches!(event, CompEvent::IdleInhibitorsChanged | CompEvent::GameModeChanged { .. }) {
                    notify();
                }
            }));
        }
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let Ok(bus) = dbus::connect(zbus::Address::system()).await else { return };
            let Some(power) = weak.upgrade() else { return };
            let sub = dbus::subscribe(
                &bus,
                dbus::rule_arg0(dbus::PROPERTIES, "PropertiesChanged", LOGIND_PATH, LOGIND_MANAGER),
                move |msg| {
                    if let Ok((_iface, changed, _invalidated)) =
                        msg.body().deserialize::<(String, dbus::Props, Vec<String>)>()
                        && changed.contains_key("BlockInhibited")
                    {
                        on_change();
                    }
                },
                || {},
            );
            power.inhibitor_watch.replace(Some(sub));
        });
    }

    fn get(&self, name: &str, path: &str, iface: &str, key: &str) -> Res<Variant> {
        let reply = self
            .bus
            .get()?
            .call_sync(
                Some(name),
                path,
                PROPERTIES,
                "Get",
                Some(&(iface, key).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                millis(CALL_TIMEOUT),
                gio::Cancellable::NONE,
            )
            .map_err(|err| SettingError(format!("{name} did not answer: {}", tools::message(&err))))?;
        Ok(inner(&reply))
    }

    fn device(&self, path: &str, key: &str) -> Res<Variant> {
        self.get(UPOWER, path, DEVICE_IFACE, key)
    }

    fn health(&self) -> Res<Option<f64>> {
        let Ok(reply) = self.bus.get()?.call_sync(
            Some(UPOWER),
            UPOWER_PATH,
            UPOWER,
            "EnumerateDevices",
            None,
            None,
            gio::DBusCallFlags::NONE,
            millis(CALL_TIMEOUT),
            gio::Cancellable::NONE,
        ) else {
            return Ok(None);
        };
        let paths = reply.child_value(0);
        for path in paths.iter() {
            let Some(path) = path.str().map(str::to_owned) else { continue };
            if self.device(&path, "Type")?.get::<u32>() == Some(BATTERY_TYPE) {
                let capacity = self.device(&path, "Capacity")?.get::<f64>();
                return Ok(capacity.filter(|c| *c > 0.0).map(f64::round_ties_even));
            }
        }
        Ok(None)
    }

    fn ask(&self, action: &[&str], what: &str) -> Res<()> {
        tools::ask_helper(&self.helper, action, what)
    }
}

impl PowerBackend for Power {
    fn has_lid(&self) -> bool {
        std::fs::read_dir("/proc/acpi/button/lid").is_ok_and(|mut it| it.next().is_some())
            || self.battery().ok().flatten().is_some()
    }

    fn battery(&self) -> Res<Option<Battery>> {
        if self.device(DISPLAY_DEVICE, "Type")?.get::<u32>() != Some(BATTERY_TYPE) {
            return Ok(None);
        }
        if !truthy(&self.device(DISPLAY_DEVICE, "IsPresent")?) {
            return Ok(None);
        }
        let state = self.device(DISPLAY_DEVICE, "State")?.get::<u32>().unwrap_or_default();
        let seconds = self.device(DISPLAY_DEVICE, if state == CHARGING { "TimeToFull" } else { "TimeToEmpty" })?;
        let percent = number(&self.device(DISPLAY_DEVICE, "Percentage")?).unwrap_or_default();
        let state_name = STATES.iter().find(|(s, _)| *s == state).map_or("Unknown", |(_, n)| n);
        Ok(Some(Battery {
            percent: percent.round_ties_even(),
            state: state_name.to_owned(),
            minutes_left: seconds.get::<i64>().filter(|s| *s > 0).map(|s| s.div_euclid(SECONDS_PER_MINUTE)),
            health: self.health()?,
        }))
    }

    fn profiles(&self) -> Vec<String> {
        let Ok(found) = self.get(PROFILES_BUS, PROFILES_PATH, PROFILES_BUS, "Profiles") else { return Vec::new() };
        if !found.is_container() {
            return Vec::new();
        }
        found
            .iter()
            .filter(|profile| profile.type_() == glib::VariantTy::VARDICT)
            .filter_map(|profile| glib::VariantDict::new(Some(&profile)).lookup_value("Profile", None))
            .map(|name| shown(&name))
            .collect()
    }

    fn profile(&self) -> String {
        self.get(PROFILES_BUS, PROFILES_PATH, PROFILES_BUS, "ActiveProfile").map_or_default(|v| shown(&v))
    }

    fn set_profile(&self, name: &str) -> Res<()> {
        if !self.profiles().iter().any(|p| p == name) {
            return Err(SettingError(format!("{} is not a power profile here", neodesk_core::pyrepr::string(name))));
        }
        self.bus
            .get()?
            .call_sync(
                Some(PROFILES_BUS),
                PROFILES_PATH,
                PROPERTIES,
                "Set",
                Some(&(PROFILES_BUS, "ActiveProfile", name.to_variant()).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                millis(CALL_TIMEOUT),
                gio::Cancellable::NONE,
            )
            .map(drop)
            .map_err(|err| SettingError(format!("the power profile was not changed: {}", tools::message(&err))))
    }

    fn keeping_awake(&self) -> bool {
        self.awake.state.get().is_some()
    }

    fn keep_awake(&self, on: bool) -> Res<()> {
        if !self.awake.available() {
            let turned = if on { "on" } else { "off" };
            return Err(SettingError(format!(
                "keep awake could not be turned {turned}: the session bus is not available"
            )));
        }
        if !on {
            self.awake.stop();
        } else if self.awake.state.get().is_none() {
            // the bar's "Until I turn it off", with its lid choice
            self.awake.start(None, self.awake.lid_preference(), None);
        }
        Ok(())
    }

    fn awake_inhibitors(&self) -> Vec<AwakeInhibitor> {
        let logind = self
            .bus
            .get()
            .ok()
            .and_then(|bus| {
                bus.call_sync(
                    Some(LOGIND),
                    LOGIND_PATH,
                    LOGIND_MANAGER,
                    "ListInhibitors",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    millis(CALL_TIMEOUT),
                    gio::Cancellable::NONE,
                )
                .ok()
            })
            .map_or_else(Vec::new, |reply| parse_awake_inhibitors(&reply));
        let compositor = self.compositor.as_ref().and_then(|c| c.idle_inhibitors().ok()).unwrap_or_default();
        merge_compositor_inhibitors(logind, &compositor)
    }

    fn button(&self, key: &str) -> String {
        effective(&self.files.logind_configs, key)
            .filter(|v| !v.is_empty())
            .or_else(|| LOGIND_DEFAULTS.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned()))
            .unwrap_or_default()
    }

    fn set_button(&self, key: &str, action: &str) -> Res<()> {
        self.ask(&["logind", key, action], "the setting was not changed")
    }

    fn critical_action(&self) -> String {
        effective(&self.files.upower_configs, "CriticalPowerAction")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_CRITICAL_ACTION.to_owned())
    }

    fn set_critical_action(&self, action: &str) -> Res<()> {
        self.ask(&["critical-action", action], "the low-battery action was not changed")
    }

    fn charge_limit(&self) -> Option<i64> {
        charge_limit(&self.files.power_supply)
    }

    fn set_charge_limit(&self, percent: i64) -> Res<()> {
        self.ask(&["charge-limit", &percent.to_string()], "the charge limit was not changed")
    }
}

/// A variant as Python's `str()` of its unpacked value writes it (a string as it is).
#[must_use]
pub fn shown(value: &Variant) -> String {
    value.str().map_or_else(|| value.print(false).to_string(), str::to_owned)
}

/// A variant's truth as Python's `not value` reads it.
fn truthy(value: &Variant) -> bool {
    value.get::<bool>().unwrap_or_else(|| number(value).is_some_and(|n| n != 0.0) || value.n_children() > 0)
}

/// The first battery's charge limit in `power_supply` (None: none can limit charging, or it cannot be read).
#[must_use]
pub fn charge_limit(power_supply: &Path) -> Option<i64> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(power_supply)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("BAT"))
        .map(|entry| entry.path().join(CHARGE_FILE))
        .filter(|path| path.exists())
        .collect();
    files.sort();
    let text = std::fs::read_to_string(files.first()?).ok()?;
    pyvalue::to_int(&Value::String(text)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_awake_inhibitors_keeps_only_app_idle_and_sleep_blocks() {
        let raw: Vec<(String, String, String, String, u32, u32)> = vec![
            ("sleep".to_owned(), "NetworkManager".to_owned(), "Turn off networks".to_owned(), "delay".to_owned(), 0, 1),
            (
                "idle:sleep".to_owned(),
                "Keep awake".to_owned(),
                "Keep awake until turned off".to_owned(),
                "block".to_owned(),
                1000,
                2,
            ),
            ("shutdown".to_owned(), "Updater".to_owned(), "Finishing upgrade".to_owned(), "block".to_owned(), 0, 3),
            ("idle".to_owned(), "VLC".to_owned(), "Playing video".to_owned(), "block".to_owned(), 1000, 4),
            ("sleep:idle".to_owned(), "Files".to_owned(), "Copying files".to_owned(), "block".to_owned(), 1000, 5),
        ];
        let parsed = parse_awake_inhibitors(&(raw,).to_variant());
        assert_eq!(
            parsed,
            vec![
                AwakeInhibitor { who: "VLC".to_owned(), why: "Playing video".to_owned(), what: "idle".to_owned() },
                AwakeInhibitor {
                    who: "Files".to_owned(),
                    why: "Copying files".to_owned(),
                    what: "sleep:idle".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn merge_compositor_inhibitors_joins_wayland_surfaces_and_game_mode_by_app() {
        use crate::settings::system::pages::power::summarize_awake_inhibitors;

        let logind = vec![AwakeInhibitor {
            who: "org.example.InhibitApp".to_owned(),
            why: "Playing movie".to_owned(),
            what: "sleep:shutdown".to_owned(),
        }];
        let comp = vec![
            WireIdleInhibitor {
                app_id: "org.example.InhibitApp".to_owned(),
                title: "Movie - clip.mkv".to_owned(),
                reason: String::new(),
            },
            WireIdleInhibitor {
                app_id: "steam_app_1145360".to_owned(),
                title: "Hades".to_owned(),
                reason: String::new(),
            },
            WireIdleInhibitor {
                app_id: String::new(),
                title: "Game Mode".to_owned(),
                reason: "Keeping screen on".to_owned(),
            },
        ];
        let merged = merge_compositor_inhibitors(logind, &comp);
        assert_eq!(
            summarize_awake_inhibitors(&merged),
            vec![
                ("org.example.InhibitApp".to_owned(), "Playing movie".to_owned()),
                ("Hades".to_owned(), "Keeping screen on".to_owned()),
                ("Game Mode".to_owned(), "Keeping screen on".to_owned()),
            ]
        );
    }
}
