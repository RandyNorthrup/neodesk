// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live mouse, smooth-scrolling, touchpad, touchscreen, smart pencil / stylus, and keyboard input
//! preferences loaded from Settings (`$XDG_STATE_HOME/neodesk/hyprland-settings.json`) and applied
//! directly to `libinput`, `SmoothScroller`, `TouchGestureTracker`, `zwp_tablet_manager_v2`, and XKB.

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

/// Physical touchpad click-button behaviour sent to `libinput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchpadClickMethod {
    /// Multi-finger click anywhere on the trackpad (2-finger = right click, 3-finger = middle click).
    Clickfinger,
    /// Dedicated bottom-left / bottom-right click zones.
    ButtonAreas,
}

/// Stylus / smart pencil pressure response curve applied before forwarding `zwp_tablet_tool_v2::pressure`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabletPressureCurve {
    /// Light touch reaches higher pressure quickly (`p^0.65`).
    Soft,
    /// Direct 1:1 hardware pressure (`p`).
    Linear,
    /// Requires firmer strokes for full pressure (`p^1.55`).
    Firm,
}

impl TabletPressureCurve {
    /// Map a normalised `[0.0, 1.0]` stylus pressure value through this curve.
    #[must_use]
    pub fn apply(self, raw: f64) -> f64 {
        let clamped = raw.clamp(0.0, 1.0);
        match self {
            Self::Soft => clamped.powf(0.65),
            Self::Linear => clamped,
            Self::Firm => clamped.powf(1.55),
        }
    }
}

/// Complete live input preferences owned by `neodesk-comp`.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent OS input toggles mapped 1:1 from Settings
pub struct InputPreferences {
    /// Enable silky 120 Hz mouse-wheel smooth scrolling (`input.smooth_scroll`, ON by default).
    pub smooth_scroll: bool,
    /// Enable natural (reverse) scrolling on discrete mice (`input.mouse.natural_scroll`).
    pub mouse_natural_scroll: bool,
    /// Swap primary/secondary buttons on mice (`input.left_handed`).
    pub mouse_left_handed: bool,
    /// Enable tap-to-click on touchpads (`input.touchpad.tap_to_click`).
    pub tap_to_click: bool,
    /// Enable natural (reverse) scrolling on touchpads (`input.touchpad.natural_scroll`).
    pub natural_scroll: bool,
    /// Disable touchpad while typing (`input.touchpad.disable_while_typing`).
    pub disable_while_typing: bool,
    /// Touchpad physical click method (`input.touchpad.click_method`).
    pub touchpad_click_method: TouchpadClickMethod,
    /// Touchpad continuous scroll speed multiplier in `[0.25, 3.0]` (`input.touchpad.scroll_factor`).
    pub touchpad_scroll_factor: f64,
    /// Pointer speed / sensitivity in `[-1.0, 1.0]` (`input.sensitivity`).
    pub pointer_speed: f64,
    /// Pointer acceleration profile (`input.accel_profile`).
    pub accel_profile: PointerAccelProfile,
    /// Whether 3-finger horizontal swipes switch workspaces.
    pub workspace_swipe: bool,
    /// Enable touchscreen edge & multi-finger gestures (`input.touchscreen.gestures`).
    pub touch_gestures_enabled: bool,
    /// Automatically show the On-Screen Keyboard on touch text fields (`input.touchscreen.auto_osk`).
    pub touch_auto_osk: bool,
    /// Synthesize right-click on 550 ms touchscreen long-press (`input.touchscreen.long_press_right_click`).
    pub touch_long_press_right_click: bool,
    /// Optional explicit output name for touchscreens (`input.touchscreen.output`, empty = auto).
    pub touch_output: String,
    /// Rotate drawing tablet / smart pencil 180° for left-handed use (`input.tablet.left_handed`).
    pub tablet_left_handed: bool,
    /// Optional explicit output name for drawing tablets / smart pencils (`input.tablet.output`, empty = auto).
    pub tablet_output: String,
    /// Stylus / smart pencil pressure response curve (`input.tablet.pressure_curve`).
    pub tablet_pressure_curve: TabletPressureCurve,
    /// Forward stylus tilt axes to Wayland drawing apps (`input.tablet.tilt_enabled`).
    pub tablet_tilt_enabled: bool,
    /// Key repeat rate in repeats/second (`input.repeat_rate`).
    pub repeat_rate: i32,
    /// Key repeat delay in milliseconds (`input.repeat_delay`).
    pub repeat_delay: i32,
    /// Comma-separated XKB layout codes (`input.kb_layout`, empty = system default).
    pub kb_layout: String,
    /// Comma-separated XKB options (`input.kb_options`).
    pub kb_options: String,
    /// Screen magnifier zoom factor (`cursor.zoom_factor`, `1.0..=3.0`, `1.0` = off).
    pub magnifier_zoom: f64,
    /// Accessibility Sticky Keys (`input.accessibility.sticky_keys`).
    pub sticky_keys: bool,
    /// Accessibility Slow Keys (`input.accessibility.slow_keys`).
    pub slow_keys: bool,
    /// Accessibility Slow Keys hold interval in ms (`input.accessibility.slow_keys_delay_ms`).
    pub slow_keys_delay_ms: u32,
    /// Accessibility Bounce Keys (`input.accessibility.bounce_keys`).
    pub bounce_keys: bool,
    /// Accessibility Bounce Keys minimum repeat gap in ms (`input.accessibility.bounce_keys_delay_ms`).
    pub bounce_keys_delay_ms: u32,
}

impl Default for InputPreferences {
    fn default() -> Self {
        Self {
            smooth_scroll: true,
            mouse_natural_scroll: false,
            mouse_left_handed: false,
            tap_to_click: true,
            natural_scroll: true,
            disable_while_typing: true,
            touchpad_click_method: TouchpadClickMethod::Clickfinger,
            touchpad_scroll_factor: 1.0,
            pointer_speed: 0.0,
            accel_profile: PointerAccelProfile::Adaptive,
            workspace_swipe: true,
            touch_gestures_enabled: true,
            touch_auto_osk: true,
            touch_long_press_right_click: true,
            touch_output: String::new(),
            tablet_left_handed: false,
            tablet_output: String::new(),
            tablet_pressure_curve: TabletPressureCurve::Linear,
            tablet_tilt_enabled: true,
            repeat_rate: 25,
            repeat_delay: 600,
            kb_layout: String::new(),
            kb_options: String::new(),
            magnifier_zoom: 1.0,
            sticky_keys: false,
            slow_keys: false,
            slow_keys_delay_ms: 300,
            bounce_keys: false,
            bounce_keys_delay_ms: 300,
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
        if let Some(input) = root.get("config").and_then(|c| c.get("input")) {
            prefs.parse_input_section(input);
        }
        if let Some(cursor) = root.get("config").and_then(|c| c.get("cursor"))
            && let Some(zoom) = cursor.get("zoom_factor").and_then(Value::as_f64)
            && zoom.is_finite()
        {
            prefs.magnifier_zoom = zoom.clamp(1.0, 3.0);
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

    fn parse_input_section(&mut self, input: &Value) {
        if let Some(v) = input.get("smooth_scroll").and_then(Value::as_bool) {
            self.smooth_scroll = v;
        }
        if let Some(v) = input.get("left_handed").and_then(Value::as_bool) {
            self.mouse_left_handed = v;
        }
        if let Some(v) = input.get("natural_scroll").and_then(Value::as_bool) {
            self.mouse_natural_scroll = v;
        }
        if let Some(mouse) = input.get("mouse")
            && let Some(v) = mouse.get("natural_scroll").and_then(Value::as_bool)
        {
            self.mouse_natural_scroll = v;
        }
        if let Some(tp) = input.get("touchpad") {
            self.parse_touchpad_section(tp);
        }
        if let Some(ts) = input.get("touchscreen") {
            self.parse_touchscreen_section(ts);
        }
        if let Some(tab) = input.get("tablet") {
            self.parse_tablet_section(tab);
        }
        if let Some(a11y) = input.get("accessibility") {
            self.parse_accessibility_section(a11y);
        }
        if let Some(v) = input.get("sensitivity").and_then(Value::as_f64)
            && v.is_finite()
        {
            self.pointer_speed = v.clamp(-1.0, 1.0);
        }
        if let Some(profile) = input.get("accel_profile").and_then(Value::as_str) {
            self.accel_profile = match profile.trim().to_ascii_lowercase().as_str() {
                "flat" => PointerAccelProfile::Flat,
                _ => PointerAccelProfile::Adaptive,
            };
        }
        if let Some(rate) = input.get("repeat_rate").and_then(Value::as_i64)
            && let Ok(clamped) = i32::try_from(rate.clamp(1, 200))
        {
            self.repeat_rate = clamped;
        }
        if let Some(delay) = input.get("repeat_delay").and_then(Value::as_i64)
            && let Ok(clamped) = i32::try_from(delay.clamp(100, 2000))
        {
            self.repeat_delay = clamped;
        }
        if let Some(layout) = input.get("kb_layout").and_then(Value::as_str) {
            layout.trim().clone_into(&mut self.kb_layout);
        }
        if let Some(opts) = input.get("kb_options").and_then(Value::as_str) {
            opts.trim().clone_into(&mut self.kb_options);
        }
    }

    fn parse_accessibility_section(&mut self, a11y: &Value) {
        if let Some(v) = a11y.get("sticky_keys").and_then(Value::as_bool) {
            self.sticky_keys = v;
        }
        if let Some(v) = a11y.get("slow_keys").and_then(Value::as_bool) {
            self.slow_keys = v;
        }
        if let Some(ms) = a11y.get("slow_keys_delay_ms").and_then(Value::as_u64)
            && let Ok(clamped) = u32::try_from(ms.clamp(50, 2000))
        {
            self.slow_keys_delay_ms = clamped;
        }
        if let Some(v) = a11y.get("bounce_keys").and_then(Value::as_bool) {
            self.bounce_keys = v;
        }
        if let Some(ms) = a11y.get("bounce_keys_delay_ms").and_then(Value::as_u64)
            && let Ok(clamped) = u32::try_from(ms.clamp(50, 2000))
        {
            self.bounce_keys_delay_ms = clamped;
        }
    }

    fn parse_touchpad_section(&mut self, tp: &Value) {
        if let Some(v) = tp.get("tap_to_click").and_then(Value::as_bool) {
            self.tap_to_click = v;
        }
        if let Some(v) = tp.get("natural_scroll").and_then(Value::as_bool) {
            self.natural_scroll = v;
        }
        if let Some(v) = tp.get("disable_while_typing").and_then(Value::as_bool) {
            self.disable_while_typing = v;
        }
        if let Some(method) = tp.get("click_method").and_then(Value::as_str) {
            self.touchpad_click_method = match method.trim().to_ascii_lowercase().as_str() {
                "button_areas" | "areas" => TouchpadClickMethod::ButtonAreas,
                _ => TouchpadClickMethod::Clickfinger,
            };
        }
        if let Some(v) = tp.get("scroll_factor").and_then(Value::as_f64)
            && v.is_finite()
        {
            self.touchpad_scroll_factor = v.clamp(0.25, 3.0);
        }
    }

    fn parse_touchscreen_section(&mut self, ts: &Value) {
        if let Some(v) = ts.get("gestures_enabled").or_else(|| ts.get("gestures")).and_then(Value::as_bool) {
            self.touch_gestures_enabled = v;
        }
        if let Some(v) = ts.get("auto_osk").and_then(Value::as_bool) {
            self.touch_auto_osk = v;
        }
        if let Some(v) = ts.get("long_press_right_click").and_then(Value::as_bool) {
            self.touch_long_press_right_click = v;
        }
        if let Some(out) = ts.get("output").and_then(Value::as_str) {
            out.trim().clone_into(&mut self.touch_output);
        }
    }

    fn parse_tablet_section(&mut self, tab: &Value) {
        if let Some(v) = tab.get("left_handed").and_then(Value::as_bool) {
            self.tablet_left_handed = v;
        }
        if let Some(v) = tab.get("tilt_enabled").and_then(Value::as_bool) {
            self.tablet_tilt_enabled = v;
        }
        if let Some(out) = tab.get("output").and_then(Value::as_str) {
            out.trim().clone_into(&mut self.tablet_output);
        }
        if let Some(curve) = tab.get("pressure_curve").and_then(Value::as_str) {
            self.tablet_pressure_curve = match curve.trim().to_ascii_lowercase().as_str() {
                "soft" => TabletPressureCurve::Soft,
                "firm" => TabletPressureCurve::Firm,
                _ => TabletPressureCurve::Linear,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_scroll_is_enabled_by_default() {
        let p = InputPreferences::default();
        assert!(p.smooth_scroll);
        assert!(p.touch_gestures_enabled);
        assert!(p.touch_auto_osk);
        assert!(p.touch_long_press_right_click);
        assert!(p.tablet_tilt_enabled);
        assert_eq!(p.tablet_pressure_curve, TabletPressureCurve::Linear);
        assert_eq!(p.touchpad_click_method, TouchpadClickMethod::Clickfinger);
        assert!((p.touchpad_scroll_factor - 1.0).abs() < 1e-9);
    }

    #[test]
    fn parses_pointer_touchpad_touchscreen_tablet_and_keyboard_options() {
        let json = r#"{
            "config": {
                "input": {
                    "smooth_scroll": false,
                    "left_handed": true,
                    "sensitivity": 0.6,
                    "accel_profile": "flat",
                    "repeat_rate": 45,
                    "repeat_delay": 250,
                    "kb_layout": "us,de",
                    "kb_options": "ctrl:swapcaps",
                    "mouse": {
                        "natural_scroll": true
                    },
                    "touchpad": {
                        "tap_to_click": false,
                        "natural_scroll": false,
                        "disable_while_typing": false,
                        "click_method": "button_areas",
                        "scroll_factor": 1.6
                    },
                    "touchscreen": {
                        "gestures": false,
                        "auto_osk": false,
                        "long_press_right_click": false,
                        "output": "eDP-1"
                    },
                    "tablet": {
                        "left_handed": true,
                        "output": "DP-1",
                        "pressure_curve": "soft",
                        "tilt_enabled": false
                    }
                }
            },
            "gestures": []
        }"#;
        let p = InputPreferences::parse_json(json);
        assert!(!p.smooth_scroll);
        assert!(p.mouse_left_handed);
        assert!(p.mouse_natural_scroll);
        assert!(!p.tap_to_click);
        assert!(!p.natural_scroll);
        assert!(!p.disable_while_typing);
        assert_eq!(p.touchpad_click_method, TouchpadClickMethod::ButtonAreas);
        assert!((p.touchpad_scroll_factor - 1.6).abs() < 1e-9);
        assert!((p.pointer_speed - 0.6).abs() < 1e-9);
        assert_eq!(p.accel_profile, PointerAccelProfile::Flat);
        assert!(!p.workspace_swipe);
        assert!(!p.touch_gestures_enabled);
        assert!(!p.touch_auto_osk);
        assert!(!p.touch_long_press_right_click);
        assert_eq!(p.touch_output, "eDP-1");
        assert!(p.tablet_left_handed);
        assert_eq!(p.tablet_output, "DP-1");
        assert_eq!(p.tablet_pressure_curve, TabletPressureCurve::Soft);
        assert!(!p.tablet_tilt_enabled);
        assert_eq!(p.repeat_rate, 45);
        assert_eq!(p.repeat_delay, 250);
        assert_eq!(p.kb_layout, "us,de");
        assert_eq!(p.kb_options, "ctrl:swapcaps");
    }

    #[test]
    fn clamps_out_of_range_values_and_applies_pressure_curves() {
        let p = InputPreferences::parse_json(
            r#"{"config":{"input":{"sensitivity":9.5,"accel_profile":"unknown","touchpad":{"scroll_factor":99.0}}}}"#,
        );
        assert!((p.pointer_speed - 1.0).abs() < 1e-9);
        assert!((p.touchpad_scroll_factor - 3.0).abs() < 1e-9);
        assert_eq!(p.accel_profile, PointerAccelProfile::Adaptive);
        assert!(p.smooth_scroll);
        assert!(TabletPressureCurve::Soft.apply(0.5) > 0.5);
        assert!((TabletPressureCurve::Linear.apply(0.5) - 0.5).abs() < 1e-9);
        assert!(TabletPressureCurve::Firm.apply(0.5) < 0.5);
    }

    #[test]
    fn parses_accessibility_magnifier_and_keyboard_filter_options() {
        let p = InputPreferences::parse_json(
            r#"{
                "config": {
                    "cursor": { "zoom_factor": 2.5 },
                    "input": {
                        "accessibility": {
                            "sticky_keys": true,
                            "slow_keys": true,
                            "slow_keys_delay_ms": 450,
                            "bounce_keys": true,
                            "bounce_keys_delay_ms": 180
                        }
                    }
                }
            }"#,
        );
        assert!((p.magnifier_zoom - 2.5).abs() < 1e-9);
        assert!(p.sticky_keys);
        assert!(p.slow_keys);
        assert_eq!(p.slow_keys_delay_ms, 450);
        assert!(p.bounce_keys);
        assert_eq!(p.bounce_keys_delay_ms, 180);

        let clamped = InputPreferences::parse_json(
            r#"{"config":{"cursor":{"zoom_factor":99.0},"input":{"accessibility":{"slow_keys_delay_ms":5,"bounce_keys_delay_ms":9999}}}}"#,
        );
        assert!((clamped.magnifier_zoom - 3.0).abs() < 1e-9);
        assert_eq!(clamped.slow_keys_delay_ms, 50);
        assert_eq!(clamped.bounce_keys_delay_ms, 2000);
    }
}
