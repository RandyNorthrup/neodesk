//! Power and battery: UPower (battery), power-profiles-daemon, logind (buttons, keep awake) and the helper
//! (`neodesk.settings.backends.power`).
//!
//! Reading needs no privileges. Changing what the lid and power button do, the low-battery action and the charge
//! limit goes through the polkit helper (one administrator prompt each).

use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;
use neodesk_core::pyvalue;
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
/// logind's bus name.
pub const LOGIND: &str = "org.freedesktop.login1";
/// logind's manager.
pub const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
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

/// What the Power page reads and changes (tests pass a fake).
pub trait PowerBackend {
    /// The battery, or None on a computer without one.
    ///
    /// # Errors
    /// UPower did not answer.
    fn battery(&self) -> Res<Option<Battery>>;
    /// Power profiles this computer offers.
    fn profiles(&self) -> Vec<String>;
    /// The active profile ("" when power-profiles-daemon is not running).
    fn profile(&self) -> String;
    /// Switch power profile.
    ///
    /// # Errors
    /// Not a profile here, or the daemon refused.
    fn set_profile(&self, name: &str) -> Res<()>;
    /// Whether NeoDesk is holding off idle actions.
    fn keeping_awake(&self) -> bool;
    /// Hold off idle actions (or stop).
    ///
    /// # Errors
    /// logind refused.
    fn keep_awake(&self, on: bool) -> Res<()>;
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
    /// The logind lock while keep-awake is on.
    inhibitor: RefCell<Option<OwnedFd>>,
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
    /// Defaults talk to the real system; tests pass a private bus, fake files and a recording helper.
    #[must_use]
    pub fn new(bus: LazyBus, helper: Helper, files: PowerFiles) -> Self {
        Self { bus, helper, files, inhibitor: RefCell::new(None) }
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
        self.get(PROFILES_BUS, PROFILES_PATH, PROFILES_BUS, "ActiveProfile").map(|v| shown(&v)).unwrap_or_default()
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
        self.inhibitor.borrow().is_some()
    }

    fn keep_awake(&self, on: bool) -> Res<()> {
        if !on {
            self.inhibitor.replace(None); // closing the lock's descriptor releases it
            return Ok(());
        }
        if self.inhibitor.borrow().is_some() {
            return Ok(());
        }
        let failed = |why: String| SettingError(format!("keep awake could not be turned on: {why}"));
        let (_reply, fds) = self
            .bus
            .get()?
            .call_with_unix_fd_list_sync(
                Some(LOGIND),
                LOGIND_PATH,
                LOGIND_MANAGER,
                "Inhibit",
                Some(&("idle", "NeoDesk", "Keep awake is on in Settings", "block").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                millis(CALL_TIMEOUT),
                None::<&gio::UnixFDList>,
                gio::Cancellable::NONE,
            )
            .map_err(|err| failed(tools::message(&err)))?;
        let lock = fds
            .filter(|fds| fds.length() > 0)
            .and_then(|fds| fds.get(0).ok())
            .ok_or_else(|| failed("logind returned no lock".to_owned()))?;
        self.inhibitor.replace(Some(lock));
        Ok(())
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
