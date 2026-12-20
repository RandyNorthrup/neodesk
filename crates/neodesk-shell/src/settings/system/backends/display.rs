// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Displays: monitor layout through the compositor (with automatic revert), brightness, and native Night Light
//! (`neodesk.settings.backends.display`).
//!
//! Monitor changes are applied at once and saved through the Hyprland settings store; the page asks to keep them
//! and reverts after [`REVERT_S`] seconds otherwise. Brightness goes through logind (no root needed); Night Light
//! writes `$XDG_CONFIG_HOME/neodesk/night-light.toml`, followed live by [`crate::night_light::NightLightManager`].

use std::path::{Path, PathBuf};

use neodesk_core::compositor::{CompositorError, Mode, Monitor, MonitorConfig};
pub use neodesk_services::night_light::{
    CONFIG_FILE as SUNSET_FILE, DEFAULT_END, DEFAULT_KELVIN, DEFAULT_START, MAX_KELVIN, MIN_KELVIN,
    NightLightConfig as NightLight,
};
use serde_json::{Map, Value};

use super::Light;
use crate::settings::controls::{Res, SettingError, fmt_g};

/// Seconds a monitor change waits to be kept.
pub const REVERT_S: u64 = 15;
/// The scales offered.
pub const SCALES: [f64; 8] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0];
/// The rotations offered (`wl_output` transforms).
pub const TRANSFORMS: [(i64, &str); 4] =
    [(0, "Landscape (Normal)"), (1, "Portrait (90°)"), (2, "Landscape (Flipped 180°)"), (3, "Portrait (270°)")];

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
    if monitor.primary {
        fields.insert("primary".to_owned(), Value::Bool(true));
    }
    fields
}

/// A Python float as a JSON value (a non-finite one, which no screen reports, as 0).
#[must_use]
pub fn float(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::from(0), Value::Number)
}

/// Parse a `WxH@RR.RR` mode string into a [`Mode`] (`"preferred"` yields `None`).
fn parse_mode_field(raw: &str) -> Result<Option<Mode>, String> {
    if raw == "preferred" {
        return Ok(None);
    }
    let bad = || format!("invalid display mode '{raw}'");
    let (size, hz) = raw.split_once('@').ok_or_else(bad)?;
    let (w, h) = size.split_once('x').ok_or_else(bad)?;
    let width = w.parse::<i64>().map_err(|_| bad())?;
    let height = h.parse::<i64>().map_err(|_| bad())?;
    let refresh_hz = hz.parse::<f64>().map_err(|_| bad())?;
    Ok(Some(Mode { width, height, refresh_hz }))
}

/// Parse an `XxY` position string (including negative coordinates) (`"auto"` yields `None`).
fn parse_position_field(raw: &str) -> Result<Option<(i64, i64)>, String> {
    if raw == "auto" {
        return Ok(None);
    }
    let bad = || format!("invalid display position '{raw}'");
    let (x, y) = raw.split_once('x').ok_or_else(bad)?;
    let x = x.parse::<i64>().map_err(|_| bad())?;
    let y = y.parse::<i64>().map_err(|_| bad())?;
    Ok(Some((x, y)))
}

/// Convert Settings' `hl.monitor` fields for `name` into a compositor-neutral [`MonitorConfig`].
///
/// # Errors
/// Returns a descriptive error if a field carries an unexpected type or malformed mode/position syntax.
pub fn monitor_config_from_fields(name: &str, fields: &Fields) -> Result<MonitorConfig, String> {
    if fields.get("disabled") == Some(&Value::Bool(true)) {
        return Ok(MonitorConfig {
            name: name.to_owned(),
            enabled: false,
            mode: None,
            position: None,
            scale: None,
            transform: None,
            vrr: None,
            mirror_of: None,
            primary: Some(false),
        });
    }
    let mode = match fields.get("mode") {
        None => None,
        Some(Value::String(raw)) => parse_mode_field(raw)?,
        Some(other) => return Err(format!("invalid display mode {}", neodesk_core::pyvalue::to_str(other))),
    };
    let position = match fields.get("position") {
        None => None,
        Some(Value::String(raw)) => parse_position_field(raw)?,
        Some(other) => return Err(format!("invalid display position {}", neodesk_core::pyvalue::to_str(other))),
    };
    let scale = match fields.get("scale") {
        None => None,
        Some(value) => Some(
            number_of(value)
                .ok_or_else(|| format!("invalid display scale {}", neodesk_core::pyvalue::to_str(value)))?,
        ),
    };
    let transform = match fields.get("transform") {
        None => None,
        Some(Value::Number(n)) => Some(n.as_i64().ok_or_else(|| format!("invalid display rotation {n}"))?),
        Some(other) => return Err(format!("invalid display rotation {}", neodesk_core::pyvalue::to_str(other))),
    };
    let vrr = match fields.get("vrr") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => Some(n.as_i64().unwrap_or(0) != 0),
        Some(other) => return Err(format!("invalid VRR setting {}", neodesk_core::pyvalue::to_str(other))),
    };
    let mirror_of = match fields.get("mirror") {
        None => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => return Err(format!("invalid mirror target {}", neodesk_core::pyvalue::to_str(other))),
    };
    let primary = match fields.get("primary") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(other) => return Err(format!("invalid primary setting {}", neodesk_core::pyvalue::to_str(other))),
    };
    Ok(MonitorConfig {
        name: name.to_owned(),
        enabled: true,
        mode,
        position,
        scale,
        transform,
        vrr,
        mirror_of,
        primary,
    })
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
        if changes.get("primary") == Some(&Value::Bool(true)) && !monitor.enabled {
            return Err(SettingError::new("a disabled screen cannot be the primary display"));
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

    /// The output whose backlight Brightness changes (None: no output has one NeoDesk can change).
    ///
    /// A raw backlight belongs to the connector whose sysfs folder holds it; any other kind (ACPI, firmware,
    /// platform) to the built-in screen. An external screen's brightness is its own (its buttons, DDC/CI).
    ///
    /// # Errors
    /// The compositor did not answer.
    pub fn backlit_screen(&self) -> Res<Option<String>> {
        let Some(device) = self.screen_light.device() else { return Ok(None) };
        let names: Vec<String> = self.monitors()?.into_iter().map(|m| m.name).collect();
        Ok(backlit_screen(&device, &names))
    }
}

/// The kernel's connectors of a screen built into the computer (a backlight not a connector's own lights it).
pub const BUILT_IN_CONNECTORS: [&str; 3] = ["eDP", "LVDS", "DSI"];

/// Which of the outputs `names` the backlight `device` (its sysfs folder) lights.
#[must_use]
pub fn backlit_screen(device: &Path, names: &[String]) -> Option<String> {
    let real = std::fs::canonicalize(device).unwrap_or_else(|_| device.to_path_buf());
    let folder = real.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
    match folder.as_deref().and_then(connector_of) {
        Some(connector) => names.iter().find(|name| *name == connector).cloned(),
        None => names.iter().find(|name| BUILT_IN_CONNECTORS.iter().any(|kind| name.starts_with(kind))).cloned(),
    }
}

/// The connector a DRM connector's sysfs folder is ("card1-eDP-1": "eDP-1"); a raw backlight sits inside it.
fn connector_of(folder: &str) -> Option<&str> {
    let (card, connector) = folder.split_once('-')?;
    let number = card.strip_prefix("card")?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) && !connector.is_empty()).then_some(connector)
}

/// Reads and writes NeoDesk's native Night Light schedule (`$XDG_CONFIG_HOME/neodesk/night-light.toml`).
pub struct Sunset {
    /// Path to `night-light.toml`.
    pub path: PathBuf,
}

impl Sunset {
    /// Open `$XDG_CONFIG_HOME/neodesk/night-light.toml`.
    #[must_use]
    pub fn new(config_home: &Path) -> Self {
        Self { path: config_home.join("neodesk").join(SUNSET_FILE) }
    }

    /// The current settings (defaults when NeoDesk has not written them yet).
    #[must_use]
    pub fn read(&self) -> NightLight {
        NightLight::read_file(&self.path).unwrap_or_default()
    }

    /// Validate and atomically save `light` (applied live by [`crate::night_light::NightLightManager`]).
    ///
    /// # Errors
    /// A value out of range or a file that cannot be written.
    pub fn write(&self, light: &NightLight) -> Res<()> {
        NightLight::write_file(&self.path, light).map_err(SettingError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(folder: &Path) -> PathBuf {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("max_brightness"), "400\n").unwrap();
        folder.to_path_buf()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn the_backlight_belongs_to_its_connector_or_else_to_the_built_in_screen() {
        let root = tempfile::tempdir().unwrap();
        let firmware = light(&root.path().join("firmware").join("acpi_video0"));
        let laptop_and_acer = names(&["eDP-1", "DP-1"]);
        assert_eq!(backlit_screen(&firmware, &laptop_and_acer), Some("eDP-1".to_owned()));
        assert_eq!(backlit_screen(&firmware, &names(&["DP-1", "HDMI-A-1"])), None, "no built-in screen");
        assert_eq!(backlit_screen(&firmware, &names(&["LVDS-1"])), Some("LVDS-1".to_owned()));
        let raw = light(&root.path().join("devices").join("card1").join("card1-eDP-2").join("intel_backlight"));
        std::fs::create_dir_all(root.path().join("class")).unwrap();
        let listed = root.path().join("class").join("intel_backlight");
        std::os::unix::fs::symlink(&raw, &listed).unwrap();
        assert_eq!(backlit_screen(&listed, &names(&["eDP-1", "eDP-2"])), Some("eDP-2".to_owned()), "its own connector");
        assert_eq!(backlit_screen(&listed, &names(&["eDP-1"])), None, "its screen is not here");
        let not_a_card = light(&root.path().join("cardx-eDP-2").join("panel"));
        assert_eq!(backlit_screen(&not_a_card, &names(&["eDP-1", "eDP-2"])), Some("eDP-1".to_owned()));
    }

    #[test]
    fn monitor_fields_convert_to_native_monitor_config_and_reject_malformed_values() {
        let mut fields = Fields::new();
        fields.insert("mode".to_owned(), Value::String("3440x1440@100.00".to_owned()));
        fields.insert("position".to_owned(), Value::String("-1280x200".to_owned()));
        fields.insert("scale".to_owned(), float(1.25));
        fields.insert("transform".to_owned(), Value::from(1));
        fields.insert("vrr".to_owned(), Value::from(1));
        fields.insert("mirror".to_owned(), Value::String("eDP-1".to_owned()));
        fields.insert("primary".to_owned(), Value::Bool(true));

        let cfg = monitor_config_from_fields("DP-4", &fields).expect("valid fields");
        assert_eq!(
            cfg,
            MonitorConfig {
                name: "DP-4".to_owned(),
                enabled: true,
                mode: Some(Mode { width: 3440, height: 1440, refresh_hz: 100.0 }),
                position: Some((-1280, 200)),
                scale: Some(1.25),
                transform: Some(1),
                vrr: Some(true),
                mirror_of: Some("eDP-1".to_owned()),
                primary: Some(true),
            }
        );

        let mut disabled = Fields::new();
        disabled.insert("disabled".to_owned(), Value::Bool(true));
        let off = monitor_config_from_fields("DP-4", &disabled).expect("disabled");
        assert!(!off.enabled);

        let mut auto = Fields::new();
        auto.insert("mode".to_owned(), Value::String("preferred".to_owned()));
        auto.insert("position".to_owned(), Value::String("auto".to_owned()));
        let auto_cfg = monitor_config_from_fields("DP-4", &auto).expect("preferred/auto");
        assert!(auto_cfg.enabled && auto_cfg.mode.is_none() && auto_cfg.position.is_none());

        let mut bad_mode = Fields::new();
        bad_mode.insert("mode".to_owned(), Value::String("not-a-mode".to_owned()));
        assert!(monitor_config_from_fields("DP-4", &bad_mode).is_err());

        let mut bad_pos = Fields::new();
        bad_pos.insert("position".to_owned(), Value::String("left".to_owned()));
        assert!(monitor_config_from_fields("DP-4", &bad_pos).is_err());
    }
}
