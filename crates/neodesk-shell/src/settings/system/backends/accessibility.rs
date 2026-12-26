// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Accessibility backend for `Settings → Accessibility`: text scaling, high contrast, cursor size, screen reader,
//! reduced motion, and on-screen keyboard launcher.

use std::process::{Command, Stdio};
use std::rc::Rc;

use neodesk_core::compositor::hyprland_settings::Store as CompSettingsStore;
use neodesk_core::compositor::neodesk::NeoDeskComp;
use neodesk_core::config::Value as ConfigValue;
use serde_json::Value as JsonValue;

use crate::settings::context::Desktop;
use crate::settings::controls::{Res, SettingError};
use crate::settings::interface::{Interface, SCHEMA};

const A11Y_INTERFACE_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
const A11Y_APPS_SCHEMA: &str = "org.gnome.desktop.a11y.applications";
const A11Y_KEYBOARD_SCHEMA: &str = "org.gnome.desktop.a11y.keyboard";
const HYPRCTL: &str = "hyprctl";

/// Valid global text scale factors.
pub const TEXT_SCALES: &[(&str, &str)] = &[
    ("1.0", "100% (Default)"),
    ("1.25", "125% (Large)"),
    ("1.5", "150% (Larger)"),
    ("1.75", "175%"),
    ("2.0", "200% (Extra large)"),
];

/// Valid cursor sizes in logical pixels.
pub const CURSOR_SIZES: &[(&str, &str)] =
    &[("24", "24 px (Default)"), ("32", "32 px (Medium)"), ("48", "48 px (Large)")];

/// Valid Hyprland screen magnifier zoom factors (`cursor:zoom_factor`).
pub const MAGNIFIER_LEVELS: &[(&str, &str)] =
    &[("1.0", "Off (1×)"), ("1.5", "1.5×"), ("2.0", "2×"), ("2.5", "2.5×"), ("3.0", "3×")];

/// Normalize a raw text scaling factor float into the closest supported option string.
#[must_use]
pub fn nearest_text_scale(factor: f64) -> &'static str {
    nearest_bucket(factor, TEXT_SCALES, "1.0")
}

/// Normalize a raw Hyprland `cursor:zoom_factor` into the closest supported magnifier option string.
#[must_use]
pub fn nearest_magnifier_level(factor: f64) -> &'static str {
    nearest_bucket(factor, MAGNIFIER_LEVELS, "1.0")
}

fn nearest_bucket(value: f64, buckets: &[(&'static str, &str)], fallback: &'static str) -> &'static str {
    let mut best = fallback;
    let mut best_dist = f64::INFINITY;
    for &(key, _) in buckets {
        if let Ok(val) = key.parse::<f64>() {
            let dist = (value - val).abs();
            if dist < best_dist {
                best_dist = dist;
                best = key;
            }
        }
    }
    best
}

fn parse_hypr_zoom_json(json: &str) -> Option<f64> {
    let parsed: serde_json::Value = serde_json::from_str(json).ok()?;
    parsed.get("float").and_then(serde_json::Value::as_f64)
}

/// Backend operations for `Settings → Accessibility`.
pub trait AccessibilityBackend {
    /// Current text scale factor key (`"1.0"`, `"1.25"`, ...).
    ///
    /// # Errors
    /// Schema unavailable.
    fn text_scale(&self) -> Res<String>;
    /// Apply global text scale factor.
    ///
    /// # Errors
    /// Invalid factor or write failed.
    fn set_text_scale(&self, value: &str) -> Res<()>;
    /// Whether high-contrast accessibility mode is enabled.
    ///
    /// # Errors
    /// Schema unavailable.
    fn high_contrast(&self) -> Res<bool>;
    /// Toggle high-contrast mode.
    ///
    /// # Errors
    /// Write failed.
    fn set_high_contrast(&self, on: bool) -> Res<()>;
    /// Current cursor size key (`"24"`, `"32"`, `"48"`).
    ///
    /// # Errors
    /// Schema unavailable.
    fn cursor_size(&self) -> Res<String>;
    /// Set cursor size.
    ///
    /// # Errors
    /// Invalid size or write failed.
    fn set_cursor_size(&self, size: &str) -> Res<()>;
    /// Whether screen reader (Orca) is enabled.
    ///
    /// # Errors
    /// Schema unavailable.
    fn screen_reader(&self) -> Res<bool>;
    /// Toggle screen reader.
    ///
    /// # Errors
    /// Write failed.
    fn set_screen_reader(&self, on: bool) -> Res<()>;
    /// Whether NeoDesk reduced motion is active (`animations != "full"`).
    ///
    /// # Errors
    /// Config load failed.
    fn reduced_motion(&self) -> Res<bool>;
    /// Toggle reduced motion in `config.toml`.
    ///
    /// # Errors
    /// Config save failed.
    fn set_reduced_motion(&self, on: bool) -> Res<()>;
    /// Toggle NeoDesk's native On-Screen Keyboard (`neodesk keyboard`).
    ///
    /// # Errors
    /// Failed to spawn `neodesk keyboard`.
    fn toggle_on_screen_keyboard(&self) -> Res<String>;
    /// Current screen magnifier zoom factor key (`"1.0"`, `"1.5"`, `"2.0"`, `"2.5"`, `"3.0"`).
    ///
    /// # Errors
    /// Compositor query failed.
    fn magnifier_zoom(&self) -> Res<String>;
    /// Apply screen magnifier zoom factor (`1.0..=3.0`).
    ///
    /// # Errors
    /// Invalid factor or compositor rejected the change.
    fn set_magnifier_zoom(&self, value: &str) -> Res<()>;
    /// Whether Sticky Keys (`org.gnome.desktop.a11y.keyboard stickykeys-enable`) is enabled.
    ///
    /// # Errors
    /// Schema unavailable.
    fn sticky_keys(&self) -> Res<bool>;
    /// Toggle Sticky Keys.
    ///
    /// # Errors
    /// Write failed.
    fn set_sticky_keys(&self, on: bool) -> Res<()>;
    /// Whether Slow Keys (`org.gnome.desktop.a11y.keyboard slowkeys-enable`) is enabled.
    ///
    /// # Errors
    /// Schema unavailable.
    fn slow_keys(&self) -> Res<bool>;
    /// Toggle Slow Keys.
    ///
    /// # Errors
    /// Write failed.
    fn set_slow_keys(&self, on: bool) -> Res<()>;
    /// Whether Bounce Keys (`org.gnome.desktop.a11y.keyboard bouncekeys-enable`) is enabled.
    ///
    /// # Errors
    /// Schema unavailable.
    fn bounce_keys(&self) -> Res<bool>;
    /// Toggle Bounce Keys.
    ///
    /// # Errors
    /// Write failed.
    fn set_bounce_keys(&self, on: bool) -> Res<()>;
}

/// Production Accessibility backend using `GSettings`, Hyprland IPC, and NeoDesk config.
pub struct RealAccessibility {
    desktop: Rc<Desktop>,
    interface: Interface,
    a11y_iface: Interface,
    a11y_apps: Interface,
    a11y_keyboard: Interface,
}

impl RealAccessibility {
    /// Construct the production backend wired to `desktop`.
    #[must_use]
    pub fn new(desktop: Rc<Desktop>) -> Self {
        Self {
            desktop,
            interface: Interface::new(SCHEMA),
            a11y_iface: Interface::new(A11Y_INTERFACE_SCHEMA),
            a11y_apps: Interface::new(A11Y_APPS_SCHEMA),
            a11y_keyboard: Interface::new(A11Y_KEYBOARD_SCHEMA),
        }
    }

    fn comp_store(&self) -> CompSettingsStore {
        CompSettingsStore::new_neodesk(
            self.desktop.dirs.clone(),
            Box::new(|| if let Some(comp) = NeoDeskComp::from_env() { comp.reload_config() } else { Ok(()) }),
        )
    }

    fn set_comp_option(&self, path: &[&str], value: JsonValue) -> Res<()> {
        let mut store = self.comp_store();
        store.set_option(path, value).map_err(|err| SettingError(err.to_string()))?;
        store.reload().map_err(|err| SettingError(err.to_string()))
    }
}

fn control_screen_reader_process(on: bool) -> Res<()> {
    if on {
        let mut cmd = Command::new("orca");
        cmd.arg("--replace").env("GTK_A11Y", "atspi").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        cmd.spawn().map_err(|err| {
            SettingError(format!(
                "could not start screen reader (orca): {err} — install the 'orca' and 'speech-dispatcher' packages"
            ))
        })?;
    } else {
        let uid = nix::unistd::Uid::current().as_raw().to_string();
        let _ = Command::new("pkill")
            .args(["-x", "-u", &uid, "orca"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(())
}

impl AccessibilityBackend for RealAccessibility {
    fn text_scale(&self) -> Res<String> {
        let raw = self.interface.get_number("text-scaling-factor").unwrap_or(1.0);
        Ok(nearest_text_scale(raw).to_owned())
    }

    fn set_text_scale(&self, value: &str) -> Res<()> {
        let factor: f64 = value.parse().map_err(|_| SettingError(format!("invalid text scale factor {value:?}")))?;
        if !(0.75..=3.0).contains(&factor) {
            return Err(SettingError::new("text scale must be between 0.75 and 3.0"));
        }
        self.interface.set_number("text-scaling-factor", factor)
    }

    fn high_contrast(&self) -> Res<bool> {
        Ok(self.a11y_iface.get_bool("high-contrast").unwrap_or(false))
    }

    fn set_high_contrast(&self, on: bool) -> Res<()> {
        self.a11y_iface.set_bool("high-contrast", on)
    }

    fn cursor_size(&self) -> Res<String> {
        let px = self.interface.get_int("cursor-size").unwrap_or(24);
        let chosen = if px >= 40 {
            "48"
        } else if px >= 28 {
            "32"
        } else {
            "24"
        };
        Ok(chosen.to_owned())
    }

    fn set_cursor_size(&self, size: &str) -> Res<()> {
        let px: i32 = size.parse().map_err(|_| SettingError(format!("invalid cursor size {size:?}")))?;
        if !matches!(px, 24 | 32 | 48) {
            return Err(SettingError::new("cursor size must be 24, 32, or 48"));
        }
        self.interface.set_int("cursor-size", px)
    }

    fn screen_reader(&self) -> Res<bool> {
        Ok(self.a11y_apps.get_bool("screen-reader-enabled").unwrap_or(false))
    }

    fn set_screen_reader(&self, on: bool) -> Res<()> {
        control_screen_reader_process(on)?;
        let _ = self.interface.set_bool("toolkit-accessibility", on);
        self.a11y_apps.set_bool("screen-reader-enabled", on)
    }

    fn reduced_motion(&self) -> Res<bool> {
        let cfg = self.desktop.load()?;
        Ok(cfg.appearance.animations != "full")
    }

    fn set_reduced_motion(&self, on: bool) -> Res<()> {
        let level = if on { "reduced" } else { "full" };
        self.desktop.set_config("appearance", "animations", &ConfigValue::Str(level.to_owned()))
    }

    fn toggle_on_screen_keyboard(&self) -> Res<String> {
        Command::new("neodesk")
            .arg("keyboard")
            .spawn()
            .map_err(|err| SettingError(format!("could not toggle on-screen keyboard: {err}")))?;
        Ok("Toggled on-screen keyboard".to_owned())
    }

    fn magnifier_zoom(&self) -> Res<String> {
        if let Some(zoom) = self.comp_store().option(&["cursor", "zoom_factor"]).and_then(|v| v.as_f64()) {
            return Ok(nearest_magnifier_level(zoom).to_owned());
        }
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
            && let Ok(out) = Command::new(HYPRCTL).args(["-j", "getoption", "cursor:zoom_factor"]).output()
            && out.status.success()
            && let Some(zoom) = parse_hypr_zoom_json(&String::from_utf8_lossy(&out.stdout))
        {
            return Ok(nearest_magnifier_level(zoom).to_owned());
        }
        Ok("1.0".to_owned())
    }

    fn set_magnifier_zoom(&self, value: &str) -> Res<()> {
        let factor: f64 = value.parse().map_err(|_| SettingError(format!("invalid magnifier factor {value:?}")))?;
        if !(1.0..=3.0).contains(&factor) {
            return Err(SettingError::new("magnifier zoom must be between 1.0 and 3.0"));
        }
        self.set_comp_option(&["cursor", "zoom_factor"], JsonValue::from(factor))?;
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            let status = Command::new(HYPRCTL)
                .args(["keyword", "cursor:zoom_factor", &format!("{factor:.2}")])
                .status()
                .map_err(|err| SettingError(format!("could not run hyprctl: {err}")))?;
            if !status.success() {
                return Err(SettingError::new("compositor rejected cursor:zoom_factor"));
            }
        }
        Ok(())
    }

    fn sticky_keys(&self) -> Res<bool> {
        if let Some(on) = self.comp_store().option(&["input", "accessibility", "sticky_keys"]).and_then(|v| v.as_bool())
        {
            return Ok(on);
        }
        Ok(self.a11y_keyboard.get_bool("stickykeys-enable").unwrap_or(false))
    }

    fn set_sticky_keys(&self, on: bool) -> Res<()> {
        self.set_comp_option(&["input", "accessibility", "sticky_keys"], JsonValue::from(on))?;
        let _ = self.a11y_keyboard.set_bool("stickykeys-enable", on);
        Ok(())
    }

    fn slow_keys(&self) -> Res<bool> {
        if let Some(on) = self.comp_store().option(&["input", "accessibility", "slow_keys"]).and_then(|v| v.as_bool()) {
            return Ok(on);
        }
        Ok(self.a11y_keyboard.get_bool("slowkeys-enable").unwrap_or(false))
    }

    fn set_slow_keys(&self, on: bool) -> Res<()> {
        self.set_comp_option(&["input", "accessibility", "slow_keys"], JsonValue::from(on))?;
        let _ = self.a11y_keyboard.set_bool("slowkeys-enable", on);
        Ok(())
    }

    fn bounce_keys(&self) -> Res<bool> {
        if let Some(on) = self.comp_store().option(&["input", "accessibility", "bounce_keys"]).and_then(|v| v.as_bool())
        {
            return Ok(on);
        }
        Ok(self.a11y_keyboard.get_bool("bouncekeys-enable").unwrap_or(false))
    }

    fn set_bounce_keys(&self, on: bool) -> Res<()> {
        self.set_comp_option(&["input", "accessibility", "bounce_keys"], JsonValue::from(on))?;
        let _ = self.a11y_keyboard.set_bool("bouncekeys-enable", on);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_text_scale_snaps_to_supported_bucket() {
        assert_eq!(nearest_text_scale(1.0), "1.0");
        assert_eq!(nearest_text_scale(1.24), "1.25");
        assert_eq!(nearest_text_scale(1.6), "1.5");
        assert_eq!(nearest_text_scale(2.5), "2.0");
    }

    #[test]
    fn nearest_magnifier_and_hypr_json_parser_work() {
        assert_eq!(nearest_magnifier_level(1.0), "1.0");
        assert_eq!(nearest_magnifier_level(1.4), "1.5");
        assert_eq!(nearest_magnifier_level(2.1), "2.0");
        assert_eq!(nearest_magnifier_level(4.0), "3.0");
        assert_eq!(parse_hypr_zoom_json(r#"{"option":"cursor:zoom_factor","float":2.0}"#), Some(2.0));
        assert_eq!(parse_hypr_zoom_json("not json"), None);
    }
}
