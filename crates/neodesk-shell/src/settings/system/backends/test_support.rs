// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! In-memory backends for the system pages' tests, as `tests/settings_fakes.py` and the Python page tests define
//! them (the real backends are tested against private buses and temporary files).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use neodesk_core::compositor::hyprland_settings::Store;

use super::datetime::DateTimeBackend;
use super::fingerprint::{Done, Prints, Progress};
use super::power::{AwakeInhibitor, Battery, PowerBackend};
use crate::settings::controls::{Res, SettingError};
use crate::settings::tools::Runner;

/// XKB's rules list in the keyboard tests (`tests/unit/keyboard_data.py`).
pub const LST: &str =
    "! model\n  pc105  Generic\n\n! layout\n  us   English (US)\n  de   German\n  fr   French\n\n! option\n  x  y\n";
/// The user's hyprland.lua in the keyboard tests.
pub const USER_LUA: &str = r#"hl.monitor({ output = "" })
hl.bind("SUPER + Return", hl.dsp.exec_cmd("kitty"))
hl.bind("SUPER + R", hl.dsp.exec_cmd("papers"))  -- Reader
hl.bind("SUPER + left", hl.dsp.focus({ direction = "l" }))
hl.bind("SUPER + G", gba_overlay_toggle)
hl.bind("SUPER + E", hl.dsp.exec_cmd("notify-send \"hi there\""))
"#;

/// A bus that is never reached (these tests set no light).
#[derive(Debug, Clone, Copy)]
pub struct NoBus;

impl neodesk_services::players::Bus for NoBus {
    fn call(
        &self,
        _name: &str,
        _path: &str,
        _interface: &str,
        _method: &str,
        _args: Option<&glib::Variant>,
        _reply: Option<&glib::VariantTy>,
    ) -> Result<glib::Variant, glib::Error> {
        Err(glib::Error::new(gio::IOErrorEnum::Failed, "no bus"))
    }
}

/// Commands run, answered from `answers` (by the whole command line); those in `failing` fail.
pub struct Commands {
    /// Every command run.
    pub calls: Rc<RefCell<Vec<Vec<String>>>>,
    /// The runner.
    pub run: Runner,
}

impl Commands {
    /// A recorder.
    #[must_use]
    pub fn new(answers: &[(&str, &str)], failing: &[&str]) -> Self {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&calls);
        let answers: HashMap<String, String> =
            answers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let failing: Vec<String> = failing.iter().map(|f| (*f).to_owned()).collect();
        let run: Runner = Rc::new(move |args: &[&str]| {
            seen.borrow_mut().push(args.iter().map(|a| (*a).to_owned()).collect());
            let key = args.join(" ");
            if failing.contains(&key) {
                return Err(SettingError(format!("{} failed", args[0])));
            }
            Ok(answers.get(&key).cloned().unwrap_or_default())
        });
        Self { calls, run }
    }
}

/// NeoDesk's Hyprland settings in a temporary home with the user's hyprland.lua, recording the Lua applied and
/// the reloads.
pub struct Hypr {
    /// The store.
    pub store: Rc<RefCell<Store>>,
    /// Lua sent to Hyprland.
    pub applied: Arc<Mutex<Vec<String>>>,
    /// Reloads asked for.
    pub reloads: Arc<Mutex<usize>>,
}

/// A store over `dirs`, whose hyprland.lua is `user_lua`.
///
/// # Panics
/// The file cannot be written (a test's failure).
#[must_use]
pub fn hypr(dirs: &neodesk_core::paths::XdgDirs, user_lua: &str) -> Hypr {
    let folder = dirs.config_home.join("hypr");
    std::fs::create_dir_all(&folder).unwrap_or_else(|err| panic!("{err}"));
    std::fs::write(folder.join("hyprland.lua"), user_lua).unwrap_or_else(|err| panic!("{err}"));
    let (applied, reloads) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(0)));
    let (recording, counting) = (Arc::clone(&applied), Arc::clone(&reloads));
    let store = Store::new(
        dirs.clone(),
        Box::new(move |code| {
            recording.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(code.to_owned());
            Ok(())
        }),
        Box::new(move || {
            *counting.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
            Ok(())
        }),
    );
    Hypr { store: Rc::new(RefCell::new(store)), applied, reloads }
}

/// Power without a system bus; records what the page changes.
pub struct FakePower {
    /// What was changed through the helper.
    pub calls: RefCell<Vec<Vec<String>>>,
    has_battery: bool,
    limit: Option<i64>,
    /// The active profile.
    pub active: RefCell<String>,
    /// Keep awake.
    pub awake: Cell<bool>,
    /// Active apps keeping the computer awake.
    pub inhibitors: RefCell<Vec<AwakeInhibitor>>,
}

impl FakePower {
    /// A laptop (with a battery and a charge limit, or not).
    #[must_use]
    pub fn new(battery: bool, charge_limit: Option<i64>) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            has_battery: battery,
            limit: charge_limit,
            active: RefCell::new("balanced".to_owned()),
            awake: Cell::new(false),
            inhibitors: RefCell::new(Vec::new()),
        }
    }

    fn record(&self, call: &[&str]) {
        self.calls.borrow_mut().push(call.iter().map(|c| (*c).to_owned()).collect());
    }
}

impl PowerBackend for FakePower {
    fn battery(&self) -> Res<Option<Battery>> {
        Ok(self.has_battery.then(|| Battery {
            percent: 64.0,
            state: "On battery".to_owned(),
            minutes_left: Some(135),
            health: Some(91.0),
        }))
    }

    fn profiles(&self) -> Vec<String> {
        ["power-saver", "balanced", "performance"].map(str::to_owned).to_vec()
    }

    fn profile(&self) -> String {
        self.active.borrow().clone()
    }

    fn set_profile(&self, name: &str) -> Res<()> {
        name.clone_into(&mut self.active.borrow_mut());
        Ok(())
    }

    fn keeping_awake(&self) -> bool {
        self.awake.get()
    }

    fn keep_awake(&self, on: bool) -> Res<()> {
        self.awake.set(on);
        Ok(())
    }

    fn awake_inhibitors(&self) -> Vec<AwakeInhibitor> {
        self.inhibitors.borrow().clone()
    }

    fn button(&self, key: &str) -> String {
        match key {
            "HandleLidSwitchExternalPower" => "lock",
            "HandlePowerKey" => "custom-thing",
            _ => "suspend",
        }
        .to_owned()
    }

    fn set_button(&self, key: &str, action: &str) -> Res<()> {
        self.record(&["button", key, action]);
        Ok(())
    }

    fn critical_action(&self) -> String {
        "Auto".to_owned()
    }

    fn set_critical_action(&self, action: &str) -> Res<()> {
        self.record(&["critical", action]);
        Ok(())
    }

    fn charge_limit(&self) -> Option<i64> {
        self.limit
    }

    fn set_charge_limit(&self, percent: i64) -> Res<()> {
        self.record(&["charge", &percent.to_string()]);
        Ok(())
    }
}

/// A reader with one saved finger; enrolment finishes at once.
pub struct FakeFingerprints {
    /// Whether a reader is physically present.
    pub present: Cell<bool>,
    /// The saved fingers.
    pub saved: RefCell<Vec<String>>,
    /// How often enrolling was stopped.
    pub cancelled: Cell<usize>,
}

impl Default for FakeFingerprints {
    fn default() -> Self {
        Self {
            present: Cell::new(true),
            saved: RefCell::new(vec!["right-index-finger".to_owned()]),
            cancelled: Cell::new(0),
        }
    }
}

impl Prints for FakeFingerprints {
    fn has_reader(&self) -> bool {
        self.present.get()
    }

    fn enrolled(&self) -> Vec<String> {
        self.saved.borrow().clone()
    }

    fn remove(&self, finger: &str) -> Res<String> {
        self.saved.borrow_mut().retain(|f| f != finger);
        Ok(format!("{finger} removed"))
    }

    fn next_finger(&self) -> Res<String> {
        Ok("left-index-finger".to_owned())
    }

    fn enroll(&self, finger: &str, progress: Progress, done: Done) -> Res<()> {
        progress("Touch the sensor again");
        self.saved.borrow_mut().push(finger.to_owned());
        done(true, "Fingerprint saved");
        Ok(())
    }

    fn cancel_enroll(&self) {
        self.cancelled.set(self.cancelled.get() + 1);
    }
}

/// Date and time without timedated (`FakeDateTime` in `tests/unit/test_settings_m9_pages.py`).
pub struct FakeDateTime {
    /// Time zone, automatic, clock, servers, locale.
    pub state: RefCell<(String, bool, String, String, String)>,
    /// Manual times set, in seconds since 1970.
    pub set_at: RefCell<Vec<i64>>,
}

impl Default for FakeDateTime {
    fn default() -> Self {
        Self {
            state: RefCell::new(("Etc/UTC".to_owned(), true, "24h".to_owned(), String::new(), "C.UTF-8".to_owned())),
            set_at: RefCell::new(Vec::new()),
        }
    }
}

impl DateTimeBackend for FakeDateTime {
    fn timezone(&self) -> Res<String> {
        Ok(self.state.borrow().0.clone())
    }

    fn timezones(&self) -> Res<Vec<String>> {
        Ok(vec!["Etc/UTC".to_owned(), "America/New_York".to_owned()])
    }

    fn set_timezone(&self, zone: &str) -> Res<()> {
        zone.clone_into(&mut self.state.borrow_mut().0);
        Ok(())
    }

    fn automatic(&self) -> Res<bool> {
        Ok(self.state.borrow().1)
    }

    fn set_automatic(&self, on: bool) -> Res<()> {
        self.state.borrow_mut().1 = on;
        Ok(())
    }

    fn set_time(&self, seconds: i64) -> Res<()> {
        self.set_at.borrow_mut().push(seconds);
        Ok(())
    }

    fn time_servers(&self) -> String {
        self.state.borrow().3.clone()
    }

    fn set_time_servers(&self, servers: &str) -> Res<()> {
        servers.clone_into(&mut self.state.borrow_mut().3);
        Ok(())
    }

    fn clock_format(&self) -> Res<String> {
        Ok(self.state.borrow().2.clone())
    }

    fn set_clock_format(&self, value: &str) -> Res<()> {
        value.clone_into(&mut self.state.borrow_mut().2);
        Ok(())
    }

    fn time_locale(&self) -> String {
        self.state.borrow().4.clone()
    }

    fn set_time_locale(&self, name: &str) -> Res<()> {
        name.clone_into(&mut self.state.borrow_mut().4);
        Ok(())
    }
}

/// A page's controls by label (the last one of a label wins, as the Python tests' dict).
#[must_use]
pub fn controls(
    sections: Vec<crate::settings::controls::Section>,
) -> HashMap<String, crate::settings::controls::Control> {
    sections.into_iter().flat_map(|s| s.controls).map(|c| (c.label().to_owned(), c)).collect()
}

/// The controls of a page, by kind (a test knows which kind each label is).
pub struct Found(pub HashMap<String, crate::settings::controls::Control>);

macro_rules! kind {
    ($name:ident, $variant:ident) => {
        /// The control `label`, of this kind.
        #[must_use]
        pub fn $name(&self, label: &str) -> &crate::settings::controls::$variant {
            match self.0.get(label) {
                Some(crate::settings::controls::Control::$variant(control)) => control,
                _ => panic!("no {} {label:?}", stringify!($variant)),
            }
        }
    };
}

impl Found {
    /// Every control of `sections`.
    #[must_use]
    pub fn of(sections: Vec<crate::settings::controls::Section>) -> Self {
        Self(controls(sections))
    }

    kind!(choice, Choice);
    kind!(toggle, Toggle);
    kind!(slider, Slider);
    kind!(text, Text);
    kind!(info, Info);
    kind!(rows, Rows);
    kind!(action, Action);
    kind!(items, Items);
    kind!(group, Group);

    /// Whether there is a control `label`.
    #[must_use]
    pub fn has(&self, label: &str) -> bool {
        self.0.contains_key(label)
    }
}

/// A desktop in a temporary home whose messages and changes can be read (kept while the folder is).
///
/// # Panics
/// No temporary folder can be made (a test's failure).
#[must_use]
pub fn desktop() -> (
    Rc<crate::settings::context::Desktop>,
    futures_channel::mpsc::UnboundedReceiver<crate::settings::view::Effect>,
    tempfile::TempDir,
) {
    let home = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
    let environ: HashMap<String, String> = [
        ("HOME".to_owned(), home.path().display().to_string()),
        ("XDG_RUNTIME_DIR".to_owned(), home.path().join("run").display().to_string()),
    ]
    .into_iter()
    .collect();
    let dirs = neodesk_core::paths::resolve_from(&environ).unwrap_or_else(|err| panic!("{err}"));
    let (effects, received) = futures_channel::mpsc::unbounded();
    let desktop = crate::settings::context::Desktop::new(dirs, crate::settings::context::Outbox::new(effects));
    (desktop, received, home)
}

/// The messages and "changed" signals sent so far (other effects left out).
pub fn notes(received: &mut futures_channel::mpsc::UnboundedReceiver<crate::settings::view::Effect>) -> Vec<String> {
    let mut found = Vec::new();
    while let Ok(effect) = received.try_recv() {
        match effect {
            crate::settings::view::Effect::Notify(message) => found.push(message),
            crate::settings::view::Effect::Changed => found.push("(changed)".to_owned()),
            _ => {}
        }
    }
    found
}

/// A helper that records what it is asked (without pkexec and the helper's path) and agrees.
#[must_use]
pub fn helper() -> (crate::settings::tools::Helper, Rc<RefCell<Vec<Vec<String>>>>) {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&asked);
    let helper: crate::settings::tools::Helper = Rc::new(move |argv: &[String]| {
        seen.borrow_mut().push(argv[2..].to_vec());
        Ok((0, String::new()))
    });
    (helper, asked)
}

/// Write `text` to `path`, making its folder.
///
/// # Panics
/// It cannot be written (a test's failure).
pub fn write(path: &Path, text: &str) {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).unwrap_or_else(|err| panic!("{err}"));
    }
    std::fs::write(path, text).unwrap_or_else(|err| panic!("{err}"));
}
