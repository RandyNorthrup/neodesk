// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Keep awake, the one implementation the bar's power flyout and Settings' Power page share (`neodesk.keep_awake`).
//!
//! desktop-menus' keep awake: a systemd inhibitor (idle and sleep, and the lid switch when chosen) held by the user
//! unit keep-awake.service. The unit is the single source of truth: it is started and stopped through systemd's own
//! D-Bus API (not systemctl or systemd-run), followed by signal, and it outlives whichever program started it, so the
//! bar, the desktop process and a terminal all see and change the same state. When it ends and how it was chosen are
//! kept in the state file next to it, and the lid preference in its own file, as desktop-menus kept them.
//!
//! A start or stop shows at once as what was asked (no switch flips back while systemd works); what systemd then
//! says replaces it.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use neodesk_core::paths::XdgDirs;
use neodesk_core::pyjson;
use serde_json::{Map, Value as Json};
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::dbus::{self, Subscription};
use crate::listeners::Listeners;
use crate::log;

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
const SYSTEMD_UNIT: &str = "org.freedesktop.systemd1.Unit";
/// The unit that holds the inhibitor.
pub const KEEP_AWAKE_UNIT: &str = "keep-awake.service";
/// In the runtime folder: when it ends and how it was chosen, while the unit runs.
pub const STATE_FILE: &str = "keep-awake.json";
/// In the state folder: "on" to hold the lid switch too.
pub const LID_FILE: &str = "keep-awake-lid";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const ACTIVE_STATES: [&str; 3] = ["active", "activating", "reloading"];
const SYSTEMD_INHIBIT: &str = "systemd-inhibit";
const SYSTEMD_INHIBIT_PATH: &str = "/usr/bin/systemd-inhibit";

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

/// The state file and the lid preference (the state file in the state folder without a runtime folder).
#[must_use]
pub fn files(dirs: &XdgDirs) -> (PathBuf, PathBuf) {
    let runtime = dirs.runtime_dir.as_ref().unwrap_or(&dirs.state_home);
    (runtime.join(STATE_FILE), dirs.state_home.join(LID_FILE))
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

/// Seconds since the epoch, now.
#[must_use]
#[allow(clippy::cast_precision_loss)] // microseconds since 1970: exact enough as a float
pub fn now_epoch() -> f64 {
    glib::real_time() as f64 / 1_000_000.0
}

/// A moment as the flyout writes it: "9:14 PM", in local time.
#[must_use]
pub fn clock_of(epoch: f64) -> String {
    #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
    let moment = glib::DateTime::from_unix_local(epoch.trunc() as i64);
    moment.ok().and_then(|m| m.format("%-I:%M %p").ok()).map_or_default(|s| s.to_string())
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

/// The keep-awake inhibitor (`state` is None while it is off); listeners hear when it changes.
pub struct KeepAwake {
    bus: Option<Connection>,
    state_file: PathBuf,
    lid_file: PathBuf,
    /// Keep awake as it is now (as asked, while a start or stop is under way).
    pub state: Cell<Option<Awake>>,
    /// An open power flyout or Settings page.
    pub listeners: Listeners,
    /// The number of the latest start or stop.
    latest: Cell<u64>,
    /// Starts and stops systemd has not finished.
    working: Cell<u32>,
    subscriptions: RefCell<Vec<Subscription>>,
}

/// Whether the unit runs (and, if it does, what the state file says).
async fn read_unit(bus: &Connection, state_file: &Path) -> Option<Awake> {
    let unit: Result<(OwnedObjectPath,), _> =
        dbus::call_for(bus, (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "GetUnit"), &(KEEP_AWAKE_UNIT,), CALL_TIMEOUT)
            .await;
    let active = match unit {
        Err(_) => false, // no such unit: keep awake is off
        Ok((path,)) => {
            let state: Result<(OwnedValue,), _> = dbus::call_for(
                bus,
                (SYSTEMD, path.as_str(), dbus::PROPERTIES, "Get"),
                &(SYSTEMD_UNIT, "ActiveState"),
                CALL_TIMEOUT,
            )
            .await;
            state.is_ok_and(|(value,)| ACTIVE_STATES.contains(&dbus::value_string(&value).as_str()))
        }
    };
    active.then(|| read_state(fs::read_to_string(state_file).ok().as_deref()))
}

impl KeepAwake {
    /// Keep awake through the systemd user instance on the session `bus`, followed from now on.
    ///
    /// The unit is followed by signal (it appearing, going, or changing state), so a flyout or a page opens already
    /// showing whether keep awake is on, without asking systemd first.
    #[must_use]
    pub fn new(bus: Option<Connection>, state_file: PathBuf, lid_file: PathBuf) -> Rc<Self> {
        let awake = Rc::new(Self {
            bus: bus.clone(),
            state_file,
            lid_file,
            state: Cell::new(None),
            listeners: Listeners::default(),
            latest: Cell::new(0),
            working: Cell::new(0),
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

    /// Whether systemd's user instance can be reached (there is a session bus).
    #[must_use]
    pub fn available(&self) -> bool {
        self.bus.is_some()
    }

    /// Whether keep awake also holds the lid switch the next time it is turned on.
    #[must_use]
    pub fn lid_preference(&self) -> bool {
        fs::read_to_string(&self.lid_file).is_ok_and(|text| text.trim() == "on")
    }

    /// Read whether the unit runs (and, if it does, the state file next to it).
    ///
    /// A reading begun or finished while a start or stop is under way is dropped: that start or stop reads the unit
    /// when systemd has finished it.
    pub fn refresh(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let (latest, quiet) = (self.latest.get(), self.working.get() == 0);
        let weak = Rc::downgrade(self);
        let state_file = self.state_file.clone();
        dbus::spawn(async move {
            let state = read_unit(&bus, &state_file).await;
            if let Some(awake) = weak.upgrade()
                && quiet
                && awake.working.get() == 0
                && awake.latest.get() == latest
            {
                awake.set(state);
            }
        });
    }

    fn set(&self, state: Option<Awake>) {
        self.state.set(state);
        self.listeners.notify();
    }

    /// A start or stop begins: it shows at once as `asked`; its number.
    fn begin(&self, asked: Option<Awake>) -> u64 {
        let number = self.latest.get() + 1;
        self.latest.set(number);
        self.working.set(self.working.get() + 1);
        self.set(asked);
        number
    }

    /// Systemd has finished the start or stop `number`: the latest one shows what the unit is now.
    async fn finished(weak: std::rc::Weak<Self>, bus: Connection, state_file: PathBuf, number: u64) {
        let state = read_unit(&bus, &state_file).await;
        if let Some(awake) = weak.upgrade() {
            awake.working.set(awake.working.get().saturating_sub(1));
            if awake.latest.get() == number {
                awake.set(state);
            }
        }
    }

    /// Release the inhibitor (sleep and idle as usual).
    pub fn stop(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let number = self.begin(None);
        let (weak, state_file) = (Rc::downgrade(self), self.state_file.clone());
        dbus::spawn(async move {
            let stop = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StopUnit");
            let _ = dbus::call(&bus, stop, &(KEEP_AWAKE_UNIT, "replace"), CALL_TIMEOUT).await;
            let reset = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit");
            let _ = dbus::call(&bus, reset, &(KEEP_AWAKE_UNIT,), CALL_TIMEOUT).await;
            Self::finished(weak, bus, state_file, number).await;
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
        let number = self.begin(Some(Awake { until, lid, choice }));
        let (weak, state_file) = (Rc::downgrade(self), self.state_file.clone());
        dbus::spawn(async move {
            let stop = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StopUnit");
            let _ = dbus::call(&bus, stop, &(KEEP_AWAKE_UNIT, "replace"), CALL_TIMEOUT).await;
            let reset = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit");
            let _ = dbus::call(&bus, reset, &(KEEP_AWAKE_UNIT,), CALL_TIMEOUT).await;
            let start = (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StartTransientUnit");
            let _ = dbus::call(&bus, start, &body, CALL_TIMEOUT).await;
            Self::finished(weak, bus, state_file, number).await;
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

    #[test]
    fn the_files_are_desktop_menus_ones() {
        let dirs = XdgDirs {
            home: PathBuf::from("/h"),
            config_home: PathBuf::from("/h/.config"),
            cache_home: PathBuf::from("/h/.cache"),
            state_home: PathBuf::from("/h/.local/state"),
            data_home: PathBuf::from("/h/.local/share"),
            runtime_dir: Some(PathBuf::from("/run/user/1000")),
        };
        let expected =
            (PathBuf::from("/run/user/1000/keep-awake.json"), PathBuf::from("/h/.local/state/keep-awake-lid"));
        assert_eq!(files(&dirs), expected);
        let without = XdgDirs { runtime_dir: None, ..dirs };
        assert_eq!(files(&without).0, PathBuf::from("/h/.local/state/keep-awake.json"));
    }
}
