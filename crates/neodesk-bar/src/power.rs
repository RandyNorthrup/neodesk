//! The battery flyout's sources: UPower, power-profiles-daemon and keep awake, without starting any program
//! (`neodesk.bar.power`).
//!
//! [`Power`] follows UPower's battery and power-profiles-daemon by signal, so the flyout opens with what is current and
//! changes while it is open. [`KeepAwake`] is desktop-menus' keep awake: a systemd inhibitor (idle and sleep, and the
//! lid switch when chosen) held by the user unit keep-awake.service. It starts and stops that unit through systemd's
//! own D-Bus API and keeps the same state file and lid preference, so both read the same state.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use neodesk_core::pyjson;
use serde_json::{Map, Value as Json};
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::dbus::{self, Props, Subscription};
use crate::log;
use crate::sources::Listeners;

const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_BATTERY: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
const SYSTEMD_UNIT: &str = "org.freedesktop.systemd1.Unit";
/// The unit that holds the inhibitor.
pub const KEEP_AWAKE_UNIT: &str = "keep-awake.service";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const ACTIVE_STATES: [&str; 3] = ["active", "activating", "reloading"];
const SYSTEMD_INHIBIT: &str = "systemd-inhibit";
const SYSTEMD_INHIBIT_PATH: &str = "/usr/bin/systemd-inhibit";

/// UPower's battery, whether the computer runs on battery, and the power profile, followed by signal.
pub struct Power {
    bus: Option<Connection>,
    /// The battery's UPower properties.
    pub battery: RefCell<Props>,
    /// Whether the computer runs on battery (None: UPower did not say).
    pub on_battery: Cell<Option<bool>>,
    /// The power profile (None while power-profiles-daemon is not running).
    pub profile: RefCell<Option<String>>,
    /// An open power flyout.
    pub listeners: Listeners,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl Power {
    /// Follow UPower and power-profiles-daemon on the system `bus` (None: nothing to follow).
    #[must_use]
    pub fn new(bus: Option<Connection>) -> Rc<Self> {
        let power = Rc::new(Self {
            bus: bus.clone(),
            battery: RefCell::new(Props::new()),
            on_battery: Cell::new(None),
            profile: RefCell::new(None),
            listeners: Listeners::default(),
            subscriptions: RefCell::new(Vec::new()),
        });
        let Some(bus) = bus else { return power };
        let mut subscriptions = Vec::new();
        for (name, path, interface) in [
            (UPOWER, UPOWER_BATTERY, UPOWER_DEVICE),
            (UPOWER, UPOWER_PATH, UPOWER),
            (PROFILES, PROFILES_PATH, PROFILES),
        ] {
            let (weak, ready) = (Rc::downgrade(&power), Rc::downgrade(&power));
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule_arg0(dbus::PROPERTIES, "PropertiesChanged", path, interface),
                move |_| {
                    if let Some(power) = weak.upgrade() {
                        power.read(name, path, interface);
                    }
                },
                move || {
                    if let Some(power) = ready.upgrade() {
                        power.read(name, path, interface);
                    }
                },
            ));
        }
        power.subscriptions.replace(subscriptions);
        power
    }

    fn read(self: &Rc<Self>, name: &'static str, path: &'static str, interface: &'static str) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<(Props,), _> =
                dbus::call_for(&bus, (name, path, dbus::PROPERTIES, "GetAll"), &(interface,), CALL_TIMEOUT).await;
            let Some(power) = weak.upgrade() else { return };
            let values = reply.map(|(values,)| values).unwrap_or_default();
            if path == UPOWER_BATTERY {
                power.battery.replace(values);
            } else if interface == UPOWER {
                let on_battery = values.get("OnBattery").and_then(|v| match **v {
                    Value::Bool(b) => Some(b),
                    _ => None,
                });
                power.on_battery.set(on_battery);
            } else {
                let profile = values.get("ActiveProfile").and_then(|v| match &**v {
                    Value::Str(s) => Some(s.to_string()),
                    _ => None,
                });
                power.profile.replace(profile);
            }
            power.listeners.notify();
        });
    }

    /// Switch power-profiles-daemon to `profile` (its change signal then updates `profile`).
    pub fn set_profile(&self, profile: &str) {
        let Some(bus) = self.bus.clone() else { return };
        let body = (PROFILES.to_owned(), "ActiveProfile".to_owned(), Value::from(profile.to_owned()));
        dbus::spawn(async move {
            let _ = dbus::call(&bus, (PROFILES, PROFILES_PATH, dbus::PROPERTIES, "Set"), &body, CALL_TIMEOUT).await;
        });
    }
}

/// The D-Bus object path systemd gives `unit` (every byte that is not a letter or digit as `_xx`).
#[must_use]
pub fn unit_path(unit: &str) -> String {
    let mut escaped = String::new();
    for ch in unit.chars() {
        if ch.is_ascii_alphanumeric() {
            escaped.push(ch);
        } else {
            let _ = write!(escaped, "_{:02x}", u32::from(ch));
        }
    }
    format!("{SYSTEMD_PATH}/unit/{escaped}")
}

/// Keep awake while it is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Awake {
    /// When it ends, in seconds since the epoch (None: until turned off).
    pub until: Option<f64>,
    /// Whether it holds the lid switch too.
    pub lid: bool,
    /// The option chosen: its duration in seconds, None for "until I turn it off".
    pub choice: Option<i64>,
}

/// The keep-awake inhibitor (`state` is None while it is off); listeners hear when it changes.
pub struct KeepAwake {
    bus: Option<Connection>,
    state_file: PathBuf,
    lid_file: PathBuf,
    /// Keep awake as it is now.
    pub state: Cell<Option<Awake>>,
    /// An open power flyout.
    pub listeners: Listeners,
    subscriptions: RefCell<Vec<Subscription>>,
}

/// Seconds since the epoch, now.
#[must_use]
#[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
pub fn now_epoch() -> f64 {
    glib::real_time() as f64 / 1_000_000.0
}

/// A moment as the flyout writes it: "9:14 PM", in local time.
#[must_use]
pub fn clock_of(epoch: f64) -> String {
    #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
    let moment = glib::DateTime::from_unix_local(epoch.trunc() as i64);
    moment.ok().and_then(|m| m.format("%-I:%M %p").ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// The state file's contents as Python's `json.loads` read them.
#[must_use]
pub fn read_state(text: Option<&str>) -> Awake {
    let none = Awake { until: None, lid: false, choice: None };
    let Some(Ok(Json::Object(saved))) = text.map(serde_json::from_str::<Json>) else { return none };
    let until = match saved.get("until") {
        Some(Json::Number(n)) => n.as_f64(),
        Some(Json::Bool(b)) => Some(f64::from(u8::from(*b))),
        _ => None,
    };
    let choice = match saved.get("choice") {
        Some(Json::Number(n)) => n.as_i64(),
        Some(Json::Bool(b)) => Some(i64::from(*b)),
        _ => None,
    };
    Awake { until, lid: matches!(saved.get("lid"), Some(Json::Bool(true))), choice }
}

/// The state file's contents, as Python's `json.dumps` wrote them.
#[must_use]
pub fn state_text(until: Option<f64>, lid: bool, choice: Option<i64>) -> String {
    let mut saved = Map::new();
    saved.insert("until".into(), until.and_then(serde_json::Number::from_f64).map_or(Json::Null, Json::Number));
    saved.insert("lid".into(), Json::Bool(lid));
    saved.insert("choice".into(), choice.map_or(Json::Null, |c| Json::Number(c.into())));
    pyjson::dumps(&Json::Object(saved), pyjson::Style::default())
}

/// The program on `PATH` (`shutil.which`).
fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(program)).find(|candidate| {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(candidate).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

impl KeepAwake {
    /// Keep awake through the systemd user instance on the session `bus`, followed from now on.
    ///
    /// The unit is followed by signal (it appearing, going, or changing state), so a flyout opens already showing
    /// whether keep awake is on, without asking systemd first.
    #[must_use]
    pub fn new(bus: Option<Connection>, state_file: PathBuf, lid_file: PathBuf) -> Rc<Self> {
        let awake = Rc::new(Self {
            bus: bus.clone(),
            state_file,
            lid_file,
            state: Cell::new(None),
            listeners: Listeners::default(),
            subscriptions: RefCell::new(Vec::new()),
        });
        let Some(bus) = bus else { return awake };
        {
            let bus = bus.clone();
            dbus::spawn(async move {
                // systemd sends its signals only then
                let _ =
                    dbus::call(&bus, (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "Subscribe"), &(), CALL_TIMEOUT).await;
            });
        }
        let refresher = |awake: &Rc<Self>| {
            let weak = Rc::downgrade(awake);
            move |_message: zbus::Message| {
                if let Some(awake) = weak.upgrade() {
                    awake.refresh();
                }
            }
        };
        let unit = unit_path(KEEP_AWAKE_UNIT);
        let mut subscriptions = vec![dbus::subscribe(
            &bus,
            dbus::rule_arg0(dbus::PROPERTIES, "PropertiesChanged", &unit, SYSTEMD_UNIT),
            refresher(&awake),
            || {},
        )];
        for member in ["UnitNew", "UnitRemoved"] {
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule_arg0(SYSTEMD_MANAGER, member, SYSTEMD_PATH, KEEP_AWAKE_UNIT),
                refresher(&awake),
                || {},
            ));
        }
        let (weak, ready) = (Rc::downgrade(&awake), Rc::downgrade(&awake));
        subscriptions.push(dbus::subscribe(
            &bus,
            dbus::rule(None, Some(SYSTEMD_MANAGER), Some("JobRemoved"), Some(SYSTEMD_PATH)),
            move |message| {
                // a start or stop finished (its unit is the third argument)
                let unit = message.body().deserialize::<(u32, OwnedObjectPath, String, String)>().map(|args| args.2);
                if let (Some(awake), Ok(unit)) = (weak.upgrade(), unit)
                    && unit == KEEP_AWAKE_UNIT
                {
                    awake.refresh();
                }
            },
            move || {
                if let Some(awake) = ready.upgrade() {
                    awake.refresh();
                }
            },
        ));
        awake.subscriptions.replace(subscriptions);
        awake
    }

    /// Whether keep awake also holds the lid switch the next time it is turned on.
    #[must_use]
    pub fn lid_preference(&self) -> bool {
        fs::read_to_string(&self.lid_file).is_ok_and(|text| text.trim() == "on")
    }

    /// Read whether the unit runs (and, if it does, the state file next to it).
    pub fn refresh(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let unit: Result<(OwnedObjectPath,), _> = dbus::call_for(
                &bus,
                (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "GetUnit"),
                &(KEEP_AWAKE_UNIT,),
                CALL_TIMEOUT,
            )
            .await;
            let active = match unit {
                Err(_) => false, // no such unit: keep awake is off
                Ok((path,)) => {
                    let state: Result<(OwnedValue,), _> = dbus::call_for(
                        &bus,
                        (SYSTEMD, path.as_str(), dbus::PROPERTIES, "Get"),
                        &(SYSTEMD_UNIT, "ActiveState"),
                        CALL_TIMEOUT,
                    )
                    .await;
                    state.is_ok_and(|(value,)| ACTIVE_STATES.contains(&dbus::value_string(&value).as_str()))
                }
            };
            if let Some(awake) = weak.upgrade() {
                let state = active.then(|| read_state(fs::read_to_string(&awake.state_file).ok().as_deref()));
                awake.set(state);
            }
        });
    }

    fn set(&self, state: Option<Awake>) {
        self.state.set(state);
        self.listeners.notify();
    }

    /// Release the inhibitor (sleep and idle as usual).
    pub fn stop(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let stop = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StopUnit");
            let _ = dbus::call(&bus, stop, &(KEEP_AWAKE_UNIT, "replace"), CALL_TIMEOUT).await;
            let reset = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit");
            let _ = dbus::call(&bus, reset, &(KEEP_AWAKE_UNIT,), CALL_TIMEOUT).await;
            if let Some(awake) = weak.upgrade() {
                awake.refresh();
            }
        });
    }

    /// Hold the inhibitor until the epoch `until` (None: until turned off); `choice` is the option chosen.
    #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
    pub fn start(self: &Rc<Self>, until: Option<f64>, lid: bool, choice: Option<i64>) {
        let Some(bus) = self.bus.clone() else { return };
        let what = format!("idle:sleep{}", if lid { ":handle-lid-switch" } else { "" });
        let seconds =
            until.map_or_else(|| "infinity".to_owned(), |u| ((u - now_epoch()).trunc() as i64).max(1).to_string());
        let ends = until.map_or_else(|| "until turned off".to_owned(), |u| format!("until {}", clock_of(u)));
        let inhibit = which(SYSTEMD_INHIBIT).unwrap_or_else(|| PathBuf::from(SYSTEMD_INHIBIT_PATH));
        let inhibit = inhibit.to_string_lossy().into_owned();
        let argv = vec![
            inhibit.clone(),
            format!("--what={what}"),
            "--who=Keep awake".to_owned(),
            format!("--why=Keep awake {ends} (power menu)"),
            "--mode=block".to_owned(),
            "sleep".to_owned(),
            seconds,
        ];
        let properties: Vec<(String, OwnedValue)> = vec![
            ("Description".to_owned(), owned(&Value::from(format!("Keep awake {ends}")))),
            ("ExecStart".to_owned(), owned(&Value::from(vec![(inhibit, argv, false)]))),
        ];
        let aux: Vec<(String, Vec<(String, OwnedValue)>)> = Vec::new();
        let body = (KEEP_AWAKE_UNIT.to_owned(), "replace".to_owned(), properties, aux);
        self.save(until, lid, choice);
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let stop = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StopUnit");
            let _ = dbus::call(&bus, stop, &(KEEP_AWAKE_UNIT, "replace"), CALL_TIMEOUT).await;
            let reset = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit");
            let _ = dbus::call(&bus, reset, &(KEEP_AWAKE_UNIT,), CALL_TIMEOUT).await;
            let start = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StartTransientUnit");
            let _ = dbus::call(&bus, start, &body, CALL_TIMEOUT).await;
            if let Some(awake) = weak.upgrade() {
                awake.refresh();
            }
        });
    }

    fn save(&self, until: Option<f64>, lid: bool, choice: Option<i64>) {
        if let Err(err) = write_creating(&self.state_file, &state_text(until, lid, choice)) {
            log::warn(&format!("keep awake: its state could not be saved\n{err}"));
        }
    }

    /// Switch "also with the lid closed", and apply it at once while keep awake is on.
    pub fn toggle_lid(self: &Rc<Self>) {
        let current = self.state.get();
        let lid = !current.map_or_else(|| self.lid_preference(), |s| s.lid);
        if let Err(err) = write_creating(&self.lid_file, if lid { "on" } else { "off" }) {
            log::warn(&format!("keep awake: the lid preference could not be saved\n{err}"));
        }
        match current {
            Some(state) => self.start(state.until, lid, state.choice),
            None => self.set(None),
        }
    }
}

fn owned(value: &Value<'_>) -> OwnedValue {
    value.try_to_owned().unwrap_or_else(|_| OwnedValue::from(false))
}

/// Write `text` to `path`, creating its folder first (as `mkdir(parents=True)` then `write_text`).
fn write_creating(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_escapes_unit_names_in_object_paths() {
        assert_eq!(unit_path("keep-awake.service"), "/org/freedesktop/systemd1/unit/keep_2dawake_2eservice");
    }

    #[test]
    fn the_state_file_reads_and_writes_as_python_did() {
        assert_eq!(
            state_text(Some(1_764_000_000.5), true, Some(3600)),
            r#"{"until": 1764000000.5, "lid": true, "choice": 3600}"#
        );
        assert_eq!(state_text(None, false, None), r#"{"until": null, "lid": false, "choice": null}"#);
        let read = read_state(Some(r#"{"until": 5, "lid": true, "choice": null}"#));
        assert_eq!(read, Awake { until: Some(5.0), lid: true, choice: None });
        assert_eq!(read_state(Some("nope")), Awake { until: None, lid: false, choice: None });
        assert_eq!(read_state(None), Awake { until: None, lid: false, choice: None });
    }
}
