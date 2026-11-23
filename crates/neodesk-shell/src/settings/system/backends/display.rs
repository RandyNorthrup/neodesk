//! Displays: monitor layout through the compositor (with automatic revert), brightness, and night light
//! (`neodesk.settings.backends.display`).
//!
//! Monitor changes are applied at once and saved through the Hyprland settings store; the page asks to keep them
//! and reverts after [`REVERT_S`] seconds otherwise. Brightness goes through logind (no root needed); night light
//! through hyprsunset, whose schedule NeoDesk writes to `~/.config/hypr/hyprsunset.conf`.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::compositor::{CompositorError, Monitor};
use neodesk_core::pyrepr;
use serde_json::{Map, Value};

use super::Light;
use crate::settings::controls::{Res, SettingError, fmt_g};
use crate::settings::tools::Runner;

/// Seconds a monitor change waits to be kept.
pub const REVERT_S: u64 = 15;
/// The scales offered.
pub const SCALES: [f64; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
/// The rotations offered (`wl_output` transforms).
pub const TRANSFORMS: [(i64, &str); 4] = [(0, "Normal"), (1, "90°"), (2, "180°"), (3, "270°")];
/// The warmest night light.
pub const MIN_KELVIN: i64 = 1_500;
/// The coolest night light.
pub const MAX_KELVIN: i64 = 6_500;
/// hyprsunset's schedule file, in `~/.config/hypr`.
pub const SUNSET_FILE: &str = "hyprsunset.conf";
/// What an existing schedule is kept as.
pub const SUNSET_BACKUP: &str = ".before-neodesk";
/// The night light's colour temperature before NeoDesk wrote one.
pub const DEFAULT_KELVIN: i64 = 4_000;
/// When the night light starts before NeoDesk wrote it.
pub const DEFAULT_START: &str = "20:00";
/// When it ends before NeoDesk wrote it.
pub const DEFAULT_END: &str = "07:00";
const ON_MARKER: &str = "# neodesk: on";
const WRITTEN_MARKER: &str = "# Written by NeoDesk";
const SERVICE: &str = "hyprsunset.service";

#[allow(clippy::unwrap_used)] // literal patterns, checked by the tests
static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:([01]?\d|2[0-3]):([0-5]\d))$").unwrap());
#[allow(clippy::unwrap_used)]
static TIME_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"time\s*=\s*(\S+)").unwrap());
#[allow(clippy::unwrap_used)]
static KELVIN_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"temperature\s*=\s*(\d+)").unwrap());

/// hl.monitor fields in the order they were set (Python's dict insertion order: the generated Lua keeps it).
pub type Fields = Map<String, Value>;

/// Hyprland's mode string.
#[must_use]
pub fn mode_text(width: i64, height: i64, refresh_hz: f64) -> String {
    format!("{width}x{height}@{refresh_hz:.2}")
}

/// A monitor's current settings as hl.monitor fields (what a revert goes back to).
#[must_use]
pub fn fields_of(monitor: &Monitor) -> Fields {
    let mut fields = Fields::new();
    if !monitor.enabled {
        fields.insert("disabled".to_owned(), Value::Bool(true));
        return fields;
    }
    let mode = monitor.mode;
    fields.insert("mode".to_owned(), Value::String(mode_text(mode.width, mode.height, mode.refresh_hz)));
    fields.insert("position".to_owned(), Value::String(format!("{}x{}", monitor.x, monitor.y)));
    fields.insert("scale".to_owned(), float(monitor.scale));
    fields.insert("transform".to_owned(), Value::from(monitor.transform));
    fields.insert("vrr".to_owned(), Value::from(i64::from(monitor.vrr)));
    if let Some(mirror) = monitor.mirror_of.as_ref().filter(|m| !m.is_empty()) {
        fields.insert("mirror".to_owned(), Value::String(mirror.clone()));
    }
    fields
}

/// A Python float as a JSON value (a non-finite one, which no screen reports, as 0).
#[must_use]
pub fn float(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::from(0), Value::Number)
}

/// A monitor change that is applied and waits to be kept or reverted.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// The output.
    pub output: String,
    /// What it was before.
    pub previous: Fields,
}

/// Reads the outputs from the compositor.
pub type Monitors = Box<dyn Fn() -> Result<Vec<Monitor>, CompositorError>>;
/// Applies hl.monitor fields to an output (the Hyprland settings store); the error is the message.
pub type Apply = Box<dyn Fn(&str, Fields) -> Result<(), String>>;

/// Python's `value in collection` for a number and a float tuple (`True == 1`, `2 == 2.0`).
fn number_of(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// Monitors, brightness and night light for Settings.
pub struct Display {
    monitors: Monitors,
    apply: Apply,
    /// The screen's backlight (1 to 100 %: 0 would turn the panel off).
    pub screen_light: Box<dyn Light>,
}

impl Display {
    /// `monitors` and `apply` come from the compositor and the Hyprland settings store.
    #[must_use]
    pub fn new(monitors: Monitors, apply: Apply, screen_light: Box<dyn Light>) -> Self {
        Self { monitors, apply, screen_light }
    }

    /// Every output (enabled first, then by position).
    ///
    /// # Errors
    /// The compositor did not answer.
    pub fn monitors(&self) -> Res<Vec<Monitor>> {
        let mut found = (self.monitors)().map_err(|err| SettingError(err.0))?;
        found.sort_by(|a, b| (!a.enabled, a.x, a.y, &a.name).cmp(&(!b.enabled, b.x, b.y, &b.name)));
        Ok(found)
    }

    /// One output by name.
    ///
    /// # Errors
    /// It is not connected, or the compositor did not answer.
    pub fn monitor(&self, name: &str) -> Res<Monitor> {
        self.monitors()?
            .into_iter()
            .find(|m| m.name == name)
            .ok_or_else(|| SettingError(format!("{name} is not connected")))
    }

    /// Apply `changes` (hl.monitor fields, in the order given) to one output; returns what to revert to.
    ///
    /// # Errors
    /// The output is not connected, a value is not one it offers, or the compositor refused.
    pub fn change(&self, name: &str, changes: &Fields) -> Res<Change> {
        let monitor = self.monitor(name)?;
        let previous = fields_of(&monitor);
        if changes.get("disabled") == Some(&Value::Bool(true))
            && self.monitors()?.iter().filter(|m| m.enabled).count() <= 1
        {
            return Err(SettingError::new("the last screen cannot be turned off"));
        }
        if let Some(mode) = changes.get("mode") {
            let offered = monitor
                .available_modes
                .iter()
                .any(|m| mode.as_str() == Some(mode_text(m.width, m.height, m.refresh_hz).as_str()));
            if !offered {
                return Err(SettingError(format!("{name} does not offer {}", neodesk_core::pyvalue::to_str(mode))));
            }
        }
        if let Some(scale) = changes.get("scale")
            && !number_of(scale).is_some_and(|s| SCALES.contains(&s))
        {
            let offered: Vec<String> = SCALES.iter().map(|s| fmt_g(*s)).collect();
            return Err(SettingError(format!("scale is one of {}", offered.join(", "))));
        }
        #[allow(clippy::cast_precision_loss, clippy::float_cmp)] // 0 to 3; Python's exact `in`
        if let Some(transform) = changes.get("transform")
            && !number_of(transform).is_some_and(|t| TRANSFORMS.iter().any(|(k, _)| *k as f64 == t))
        {
            return Err(SettingError::new("rotation is 0, 90, 180 or 270 degrees"));
        }
        if let Some(mirror) = changes.get("mirror") {
            let others = self.monitors()?;
            let allowed = mirror
                .as_str()
                .is_some_and(|wanted| wanted.is_empty() || others.iter().any(|m| m.name != name && m.name == wanted));
            if !allowed {
                return Err(SettingError(format!("{name} cannot mirror {}", neodesk_core::pyvalue::to_str(mirror))));
            }
        }
        let mut fields = Fields::new();
        if !monitor.enabled {
            fields.insert("mode".to_owned(), Value::String("preferred".to_owned()));
            fields.insert("position".to_owned(), Value::String("auto".to_owned()));
            fields.insert("scale".to_owned(), float(1.0));
        }
        for (key, value) in &previous {
            fields.insert(key.clone(), value.clone());
        }
        fields.shift_remove("disabled");
        for (key, value) in changes {
            fields.insert(key.clone(), value.clone());
        }
        if fields.get("mirror") == Some(&Value::String(String::new())) {
            fields.shift_remove("mirror");
        }
        self.call_apply(name, fields)?;
        Ok(Change { output: name.to_owned(), previous })
    }

    /// Put an output back as it was before `change`.
    ///
    /// # Errors
    /// The compositor refused.
    pub fn revert(&self, change: &Change) -> Res<()> {
        self.call_apply(&change.output, change.previous.clone())
    }

    fn call_apply(&self, name: &str, fields: Fields) -> Res<()> {
        (self.apply)(name, fields).map_err(SettingError)
    }

    /// Screen brightness in percent (None: no adjustable backlight).
    #[must_use]
    pub fn brightness(&self) -> Option<i64> {
        self.screen_light.percent()
    }

    /// Set the screen brightness (1 to 100 %: 0 would turn the panel off).
    ///
    /// # Errors
    /// No adjustable backlight, out of range, or logind refused.
    pub fn set_brightness(&self, percent: f64) -> Res<()> {
        self.screen_light.set_percent(percent)
    }
}

/// Night light settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NightLight {
    /// On or off.
    pub enabled: bool,
    /// Kelvin at night.
    pub temperature: i64,
    /// "HH:MM".
    pub start: String,
    /// "HH:MM".
    pub end: String,
}

/// Night light through hyprsunset: a schedule file and the hyprsunset user service.
pub struct Sunset {
    /// The schedule.
    pub path: PathBuf,
    run: Runner,
}

impl Sunset {
    /// The schedule goes to `config_home/hypr/hyprsunset.conf` (an existing one is backed up once).
    #[must_use]
    pub fn new(config_home: &Path, run: Runner) -> Self {
        Self { path: config_home.join("hypr").join(SUNSET_FILE), run }
    }

    /// The current settings (defaults when NeoDesk has not written them).
    #[must_use]
    pub fn read(&self) -> NightLight {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        read_text(&text)
    }

    /// Save and apply `light`.
    ///
    /// # Errors
    /// A value out of range, a file that cannot be written, or systemctl failed.
    pub fn write(&self, light: &NightLight) -> Res<()> {
        if !(MIN_KELVIN..=MAX_KELVIN).contains(&light.temperature) {
            return Err(SettingError(format!("colour temperature is {MIN_KELVIN} to {MAX_KELVIN} K")));
        }
        for value in [&light.start, &light.end] {
            if !TIME.is_match(value).unwrap_or(false) {
                return Err(SettingError(format!("{} is not a time like 21:30", pyrepr::string(value))));
            }
        }
        let backup = super::with_suffix(&self.path, SUNSET_BACKUP);
        if self.path.exists() && !backup.exists() && !super::read_text(&self.path)?.contains(WRITTEN_MARKER) {
            super::copy_bytes(&self.path, &backup)?;
        }
        super::make_parent(&self.path)?;
        super::write_text(&self.path, &render(light))?;
        if light.enabled {
            (self.run)(&["systemctl", "--user", "enable", SERVICE])?;
            (self.run)(&["systemctl", "--user", "restart", SERVICE])?; // re-reads the schedule
        } else {
            (self.run)(&["systemctl", "--user", "disable", "--now", SERVICE])?;
        }
        Ok(())
    }
}

/// The night light a schedule file's text holds.
#[must_use]
pub fn read_text(text: &str) -> NightLight {
    let times: Vec<String> = TIME_LINE
        .captures_iter(text)
        .filter_map(Result::ok)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_owned()))
        .collect();
    let kelvin =
        KELVIN_LINE.captures(text).ok().flatten().and_then(|c| c.get(1).and_then(|m| m.as_str().parse::<i64>().ok()));
    NightLight {
        enabled: text.contains(ON_MARKER),
        temperature: kelvin.unwrap_or(DEFAULT_KELVIN),
        start: times.get(1).cloned().unwrap_or_else(|| DEFAULT_START.to_owned()),
        end: times.first().cloned().unwrap_or_else(|| DEFAULT_END.to_owned()),
    }
}

/// The schedule file for `light`.
#[must_use]
pub fn render(light: &NightLight) -> String {
    format!(
        "# Written by NeoDesk Settings (Display > Night light). Change it there.\n# neodesk: {}\n\
         profile {{\n    time = {}\n    identity = true\n}}\n\
         profile {{\n    time = {}\n    temperature = {}\n}}\n",
        if light.enabled { "on" } else { "off" },
        light.end,
        light.start,
        light.temperature
    )
}
