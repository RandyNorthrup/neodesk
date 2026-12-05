//! Accessibility backend for `Settings → Accessibility`: text scaling, high contrast, cursor size, screen reader,
//! reduced motion, and on-screen keyboard launcher.

use std::process::Command;
use std::rc::Rc;

use neodesk_core::config::Value as ConfigValue;

use crate::settings::context::Desktop;
use crate::settings::controls::{Res, SettingError};
use crate::settings::interface::{Interface, SCHEMA};

const A11Y_INTERFACE_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
const A11Y_APPS_SCHEMA: &str = "org.gnome.desktop.a11y.applications";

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

/// Normalize a raw text scaling factor float into the closest supported option string.
#[must_use]
pub fn nearest_text_scale(factor: f64) -> &'static str {
    let mut best = "1.0";
    let mut best_dist = f64::INFINITY;
    for &(key, _) in TEXT_SCALES {
        if let Ok(val) = key.parse::<f64>() {
            let dist = (factor - val).abs();
            if dist < best_dist {
                best_dist = dist;
                best = key;
            }
        }
    }
    best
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
}

/// Production Accessibility backend using `GSettings` + NeoDesk config.
pub struct RealAccessibility {
    desktop: Rc<Desktop>,
    interface: Interface,
    a11y_iface: Interface,
    a11y_apps: Interface,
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
        }
    }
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
}
