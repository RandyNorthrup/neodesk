// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live pointer, touchpad, and keyboard input preferences loaded from Settings
//! (`$XDG_STATE_HOME/neodesk/hyprland-settings.json`) and applied directly to `libinput` and XKB.

use std::fs;
use std::path::Path;

use neodesk_core::compositor::hyprland_settings::STATE_FILE;
use neodesk_core::paths;
use serde_json::Value;

/// Pointer acceleration curve sent to `libinput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerAccelProfile {
    /// Dynamic speed-based pointer acceleration (`"adaptive"`).
    Adaptive,
    /// Constant 1:1 linear motion with zero acceleration (`"flat"`).
    Flat,
}

/// Complete live input preferences owned by `neodesk-comp`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent OS input toggles mapped 1:1 from Settings
pub struct InputPreferences {
    /// Enable tap-to-click on touchpads (`input.touchpad.tap_to_click`).
    pub tap_to_click: bool,
    /// Enable natural (reverse) scrolling on touchpads (`input.touchpad.natural_scroll`).
    pub natural_scroll: bool,
    /// Disable touchpad while typing (`input.touchpad.disable_while_typing`).
    pub disable_while_typing: bool,
    /// Pointer speed / sensitivity in `[-1.0, 1.0]` (`input.sensitivity`).
    pub pointer_speed: f64,
    /// Pointer acceleration profile (`input.accel_profile`).
    pub accel_profile: PointerAccelProfile,
    /// Whether 3-finger horizontal swipes switch workspaces.
    pub workspace_swipe: bool,
    /// Key repeat rate in repeats/second (`input.repeat_rate`).
    pub repeat_rate: i32,
    /// Key repeat delay in milliseconds (`input.repeat_delay`).
    pub repeat_delay: i32,
    /// Comma-separated XKB layout codes (`input.kb_layout`, empty = system default).
    pub kb_layout: String,
    /// Comma-separated XKB options (`input.kb_options`).
    pub kb_options: String,
}

impl Default for InputPreferences {
    fn default() -> Self {
        Self {
            tap_to_click: true,
            natural_scroll: true,
            disable_while_typing: true,
            pointer_speed: 0.0,
            accel_profile: PointerAccelProfile::Adaptive,
            workspace_swipe: true,
            repeat_rate: 25,
            repeat_delay: 600,
            kb_layout: String::new(),
            kb_options: String::new(),
        }
    }
}

impl InputPreferences {
    /// Load persisted input preferences from `$XDG_STATE_HOME/neodesk/hyprland-settings.json`,
    /// falling back cleanly to [`Self::default`] when absent or unreadable.
    #[must_use]
    pub fn load_or_default() -> Self {
        let Ok(dirs) = paths::resolve() else {
            return Self::default();
        };
        Self::load_from(&dirs.state_home.join(paths::APP_NAME).join(STATE_FILE))
    }

    /// Load preferences from an explicit JSON file path.
    #[must_use]
    pub fn load_from(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse_json(&text)
    }

    /// Parse Settings' persisted JSON document into [`InputPreferences`].
    #[must_use]
    pub fn parse_json(text: &str) -> Self {
        let mut prefs = Self::default();
        let Ok(root) = serde_json::from_str::<Value>(text) else {
            return prefs;
        };
        let input = root.get("config").and_then(|c| c.get("input"));
        if let Some(input) = input {
            if let Some(tp) = input.get("touchpad") {
                if let Some(v) = tp.get("tap_to_click").and_then(Value::as_bool) {
                    prefs.tap_to_click = v;
                }
                if let Some(v) = tp.get("natural_scroll").and_then(Value::as_bool) {
                    prefs.natural_scroll = v;
                }
                if let Some(v) = tp.get("disable_while_typing").and_then(Value::as_bool) {
                    prefs.disable_while_typing = v;
                }
            }
            if let Some(v) = input.get("sensitivity").and_then(Value::as_f64)
                && v.is_finite()
            {
                prefs.pointer_speed = v.clamp(-1.0, 1.0);
            }
            if let Some(profile) = input.get("accel_profile").and_then(Value::as_str) {
                prefs.accel_profile = match profile.trim().to_ascii_lowercase().as_str() {
                    "flat" => PointerAccelProfile::Flat,
                    _ => PointerAccelProfile::Adaptive,
                };
            }
            if let Some(rate) = input.get("repeat_rate").and_then(Value::as_i64)
                && let Ok(clamped) = i32::try_from(rate.clamp(1, 200))
            {
                prefs.repeat_rate = clamped;
            }
            if let Some(delay) = input.get("repeat_delay").and_then(Value::as_i64)
                && let Ok(clamped) = i32::try_from(delay.clamp(100, 2000))
            {
                prefs.repeat_delay = clamped;
            }
            if let Some(layout) = input.get("kb_layout").and_then(Value::as_str) {
                layout.trim().clone_into(&mut prefs.kb_layout);
            }
            if let Some(opts) = input.get("kb_options").and_then(Value::as_str) {
                opts.trim().clone_into(&mut prefs.kb_options);
            }
        }
        // If Settings explicitly saved a `gestures` array, honor whether a 3-finger horizontal workspace swipe is listed.
        if let Some(gestures) = root.get("gestures").and_then(Value::as_array) {
            prefs.workspace_swipe = gestures.iter().any(|g| {
                g.get("action").and_then(Value::as_str) == Some("workspace")
                    && g.get("fingers").and_then(Value::as_u64) == Some(3)
            });
        }
        prefs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pointer_touchpad_and_keyboard_options_from_settings_json() {
        let json = r#"{
            "config": {
                "input": {
                    "sensitivity": 0.6,
                    "accel_profile": "flat",
                    "repeat_rate": 45,
                    "repeat_delay": 250,
                    "kb_layout": "us,de",
                    "kb_options": "ctrl:swapcaps",
                    "touchpad": {
                        "tap_to_click": false,
                        "natural_scroll": false,
                        "disable_while_typing": false
                    }
                }
            },
            "gestures": []
        }"#;
        let p = InputPreferences::parse_json(json);
        assert!(!p.tap_to_click);
        assert!(!p.natural_scroll);
        assert!(!p.disable_while_typing);
        assert!((p.pointer_speed - 0.6).abs() < 1e-9);
        assert_eq!(p.accel_profile, PointerAccelProfile::Flat);
        assert!(!p.workspace_swipe);
        assert_eq!(p.repeat_rate, 45);
        assert_eq!(p.repeat_delay, 250);
        assert_eq!(p.kb_layout, "us,de");
        assert_eq!(p.kb_options, "ctrl:swapcaps");
    }

    #[test]
    fn clamps_out_of_range_speed_and_falls_back_cleanly() {
        let p = InputPreferences::parse_json(r#"{"config":{"input":{"sensitivity":9.5,"accel_profile":"unknown"}}}"#);
        assert!((p.pointer_speed - 1.0).abs() < 1e-9);
        assert_eq!(p.accel_profile, PointerAccelProfile::Adaptive);
        assert!(p.tap_to_click);
        assert!(p.natural_scroll);
        assert!(p.disable_while_typing);
    }
}
