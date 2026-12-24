// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Keyboard & touchpad page: layout, key repeat, touchpad, pointer; XKB options and shortcuts
//! (`neodesk.settings.pages.keyboard`).
//!
//! Advanced: several layouts and the switch key, Caps Lock and Compose, keyboard backlight, touchpad behaviour,
//! gestures and the keyboard shortcut editor.

use std::rc::Rc;

use indexmap::IndexMap;
use neodesk_core::devices::{DeviceCategory, DeviceControl, DeviceEntry, DeviceHealth, InputKind};
use neodesk_core::pyrepr;
use neodesk_core::pyvalue;
use serde_json::Value;

use crate::settings::controls::build::{action, choice, items, rows, slider, toggle};
use crate::settings::controls::{
    Control, Options, PageSpec, Res, Row, RowAction, Section, SettingError, always, get, options, round_to, set,
};
use crate::settings::system::backends::Light;
use crate::settings::system::backends::keyboard::{
    self as kb, ACCEL, CAPS, COMPOSE, Keyboard, PRESSURE_CURVES, SWITCH, Shortcut, TOUCHPAD_CLICK_METHODS, number_range,
};

/// The Add row's hint.
pub const ADD_HINT: &str = "SUPER + B = firefox";
const REPEAT_DELAY: [&str; 2] = ["input", "repeat_delay"];
const REPEAT_RATE: [&str; 2] = ["input", "repeat_rate"];
const SENSITIVITY: [&str; 2] = ["input", "sensitivity"];
const TOUCHPAD_SCROLL_FACTOR: [&str; 3] = ["input", "touchpad", "scroll_factor"];
const DELAY_STEP: f64 = 50.0;
const RATE_STEP: f64 = 5.0;
const SPEED_STEP: f64 = 0.1;
const SCROLL_SPEED_STEP: f64 = 0.25;
const LIGHT_STEP: f64 = 5.0;
const DEFAULT_DELAY: f64 = 600.0;
const DEFAULT_RATE: f64 = 25.0;
const DEFAULT_SCROLL_FACTOR: f64 = 1.0;
const PERCENT: f64 = 100.0;

/// Live connected-device and display hooks injected into [`KeyboardPage`].
pub struct DeviceSources {
    /// Scan currently connected human input devices (mice, trackpads, touchscreens, smart pencils, keyboards).
    pub connected_inputs: Rc<dyn Fn() -> Vec<DeviceEntry>>,
    /// Connected display choices (`("", "Automatic (Primary display)")` plus compositor outputs).
    pub monitors: Rc<dyn Fn() -> Options>,
    /// Launch NeoDesk Device Manager (`neodesk devices open`).
    pub open_device_manager: Rc<dyn Fn() -> Res<Option<String>>>,
}

impl Default for DeviceSources {
    fn default() -> Self {
        Self {
            connected_inputs: Rc::new(default_test_inputs),
            monitors: Rc::new(|| vec![(String::new(), "Automatic (Primary display)".to_owned())]),
            open_device_manager: Rc::new(|| Ok(Some("Opened Device Manager".to_owned()))),
        }
    }
}

fn synthetic_input(id: &str, name: &str, kind: InputKind, caps: &[&str]) -> DeviceEntry {
    DeviceEntry {
        id: id.to_owned(),
        name: name.to_owned(),
        manufacturer: "Generic".to_owned(),
        category: match kind {
            InputKind::Keyboard => DeviceCategory::Keyboards,
            InputKind::Mouse | InputKind::Touchpad => DeviceCategory::MiceAndTrackpads,
            InputKind::Touchscreen | InputKind::Stylus => DeviceCategory::TouchAndStylus,
            InputKind::GameController => DeviceCategory::UsbAndThunderbolt,
        },
        input_kind: Some(kind),
        bus: "HID".to_owned(),
        location: id.to_owned(),
        driver: None,
        driver_version: None,
        health: DeviceHealth::Working,
        hidden: false,
        hardware_ids: Vec::new(),
        sysfs_path: String::new(),
        capabilities: caps.iter().map(|c| (*c).to_owned()).collect(),
        resources: Vec::new(),
        details: Vec::new(),
        control: DeviceControl::default(),
    }
}

fn default_test_inputs() -> Vec<DeviceEntry> {
    vec![
        synthetic_input("input:mouse0", "USB Optical Mouse", InputKind::Mouse, &["Scroll wheel"]),
        synthetic_input("input:pad0", "Built-in Trackpad", InputKind::Touchpad, &["Multi-touch"]),
    ]
}

/// `keys = command` as typed in the Add row.
///
/// # Errors
/// There is no `=`.
pub fn parse_new(text: &str) -> Res<(String, String)> {
    let Some((keys, command)) = text.split_once('=') else {
        return Err(SettingError(format!("type the keys, '=', then the command, e.g. {ADD_HINT}")));
    };
    Ok((pyrepr::strip(keys).to_owned(), pyrepr::strip(command).to_owned()))
}

/// Python's `int(value)` of a slider's value: toward zero.
#[allow(clippy::cast_possible_truncation)] // the sliders' ranges are small
fn whole(value: f64) -> Value {
    Value::from(value.trunc() as i64)
}

/// The page's settings and their backends.
pub struct KeyboardPage {
    kb: Rc<Keyboard>,
    light: Rc<dyn Light>,
    layout_names: IndexMap<String, String>,
    devices: DeviceSources,
}

impl KeyboardPage {
    /// `light` is the keyboard backlight (absent on most desktops).
    #[must_use]
    pub fn new(keyboard: Keyboard, light: Rc<dyn Light>) -> Rc<Self> {
        Self::with_devices(keyboard, light, DeviceSources::default())
    }

    /// Construct with live connected-hardware discovery, display output choices, and Device Manager launcher.
    #[must_use]
    pub fn with_devices(keyboard: Keyboard, light: Rc<dyn Light>, devices: DeviceSources) -> Rc<Self> {
        let layout_names = kb::layouts(&keyboard.lst).into_iter().collect();
        Rc::new(Self { kb: Rc::new(keyboard), light, layout_names, devices })
    }

    /// The backend.
    #[must_use]
    pub fn keyboard(&self) -> &Keyboard {
        &self.kb
    }

    /// A numeric input option (`default` when Hyprland reports none).
    #[must_use]
    pub fn number(&self, path: &[&str], default: f64) -> f64 {
        match self.kb.get(path) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
            _ => default,
        }
    }

    /// A switch for a boolean input option (defaulting to `false` when unset).
    fn option(&self, label: &str, path: &'static [&'static str], description: &str) -> Control {
        self.option_default(label, path, false, description)
    }

    /// A switch for a boolean input option with an explicit default when unset (e.g. `smooth_scroll = true`).
    fn option_default(&self, label: &str, path: &'static [&'static str], default: bool, description: &str) -> Control {
        let (reading, writing) = (Rc::clone(&self.kb), Rc::clone(&self.kb));
        toggle(
            label,
            always(move || reading.bool_option(path, default)),
            set(move |on: bool| writing.set(path, Value::Bool(on))),
            description,
        )
    }

    /// Connected human input devices shown live in Settings (`H236`).
    #[must_use]
    pub fn connected_input_rows(&self) -> Vec<Row> {
        (self.devices.connected_inputs)()
            .into_iter()
            .map(|dev| {
                let kind = dev.input_kind.map_or("Input device", InputKind::label);
                let icon = dev.input_kind.map_or("input-mouse-symbolic", InputKind::icon);
                let mut parts = vec![kind.to_owned()];
                if !dev.manufacturer.is_empty() && dev.manufacturer != "Generic" {
                    parts.push(dev.manufacturer.clone());
                }
                if !dev.capabilities.is_empty() {
                    parts.push(dev.capabilities.join(", "));
                }
                if let Some(drv) = &dev.driver {
                    parts.push(format!("Driver: {drv}"));
                }
                Row::new(&dev.name, &parts.join(" · "), Vec::new(), icon)
            })
            .collect()
    }

    /// Every layout, by name.
    #[must_use]
    pub fn layout_options(&self) -> Options {
        let mut found: Options = self.layout_names.iter().map(|(c, n)| (c.clone(), n.clone())).collect();
        found.sort_by_key(|(_, name)| name.to_lowercase());
        found
    }

    /// Use `code` first (others stay after it).
    ///
    /// # Errors
    /// As [`Keyboard::set_layouts`].
    pub fn set_first_layout(&self, code: &str) -> Res<()> {
        let mut codes = vec![code.to_owned()];
        codes.extend(self.kb.current_layouts().into_iter().filter(|c| c != code));
        self.kb.set_layouts(&codes)
    }

    /// Add a layout after the others.
    ///
    /// # Errors
    /// As [`Keyboard::set_layouts`].
    pub fn add_layout(&self, code: &str) -> Res<()> {
        let mut codes = self.kb.current_layouts();
        if !code.is_empty() && !codes.iter().any(|c| c == code) {
            codes.push(code.to_owned());
            return self.kb.set_layouts(&codes);
        }
        Ok(())
    }

    /// Every binding with what can be done to it.
    #[must_use]
    pub fn shortcut_rows(self: &Rc<Self>) -> Vec<Row> {
        let mut found = Vec::new();
        for shortcut in self.kb.shortcuts() {
            let mut actions = Vec::new();
            if let Some(command) = &shortcut.command {
                actions.push(self.edit_command(&shortcut, command));
                actions.push(self.edit_keys(&shortcut));
            }
            let (keyboard, keys) = (Rc::clone(&self.kb), shortcut.keys.clone());
            actions.push(RowAction::new("Remove", move || keyboard.remove_shortcut(&keys)).destructive());
            let detail =
                if shortcut.yours { shortcut.action.clone() } else { format!("{} (made in NeoDesk)", shortcut.action) };
            found.push(Row::new(&shortcut.keys, &detail, actions, "input-keyboard-symbolic"));
        }
        let page = Rc::clone(self);
        found.push(Row::new(
            "New shortcut",
            "",
            vec![RowAction::with_text("Add", ADD_HINT, move |text| page.add_shortcut(&text))],
            "",
        ));
        found
    }

    fn edit_command(&self, shortcut: &Shortcut, hint: &str) -> RowAction {
        let (keyboard, keys) = (Rc::clone(&self.kb), shortcut.keys.clone());
        RowAction::with_text("Command", hint, move |command| {
            keyboard.set_shortcut(&keys, &command, Some(&keys))?;
            Ok(format!("{keys} now runs {}", pyrepr::strip(&command)))
        })
    }

    fn edit_keys(&self, shortcut: &Shortcut) -> RowAction {
        let keyboard = Rc::clone(&self.kb);
        let shortcut = shortcut.clone();
        RowAction::with_text("Keys", "New keys, e.g. SUPER + B", move |keys| {
            keyboard.set_shortcut(&keys, shortcut.command.as_deref().unwrap_or_default(), Some(&shortcut.keys))?;
            Ok(format!("{} moved to {}", shortcut.action, kb::check_keys(&keys)?))
        })
    }

    /// Add `keys = command`.
    ///
    /// # Errors
    /// Not `keys = command`, or as [`Keyboard::set_shortcut`].
    pub fn add_shortcut(&self, text: &str) -> Res<String> {
        let (keys, command) = parse_new(text)?;
        self.kb.set_shortcut(&keys, &command, None)?;
        Ok(format!("{} runs {command}", kb::check_keys(&keys)?))
    }

    /// Your bindings NeoDesk changed or removed, with Reset.
    #[must_use]
    pub fn changed_rows(&self) -> Vec<Row> {
        self.kb
            .changed()
            .into_iter()
            .map(|keys| {
                let (keyboard, reset) = (Rc::clone(&self.kb), keys.clone());
                Row::new(
                    &keys,
                    "Changed in NeoDesk",
                    vec![RowAction::new("Reset", move || keyboard.reset_shortcut(&reset))],
                    "",
                )
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)] // the slider's own arguments (controls::build::slider), plus its option
    fn number_slider(
        self: &Rc<Self>,
        label: &str,
        path: &'static [&'static str],
        step: f64,
        default: f64,
        convert: fn(f64) -> Value,
        unit: &str,
        description: &str,
    ) -> Control {
        let (low, high) = number_range(path);
        let (reading, writing) = (Rc::clone(self), Rc::clone(&self.kb));
        slider(
            label,
            low,
            high,
            step,
            always(move || reading.number(path, default)),
            set(move |value: f64| writing.set_number(path, &convert(value))),
            unit,
            description,
        )
    }

    /// Basic settings — hardware-adaptive (`H238`): only shows sections and controls for devices
    /// actually connected to this system so Settings stays clean and clutter-free.
    #[must_use]
    #[allow(clippy::too_many_lines)] // builds only the sections applicable to live connected input hardware
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let inputs = (self.devices.connected_inputs)();
        let has_mouse = inputs.iter().any(|d| d.input_kind == Some(InputKind::Mouse));
        let has_trackpad = inputs.iter().any(|d| d.input_kind == Some(InputKind::Touchpad));
        let has_touchscreen = inputs.iter().any(|d| d.input_kind == Some(InputKind::Touchscreen));
        let has_stylus = inputs.iter().any(|d| d.input_kind == Some(InputKind::Stylus));
        let multi_monitor = (self.devices.monitors)().len() > 2;

        let mut sections = Vec::new();

        let connected = Rc::clone(self);
        let open_dm = Rc::clone(&self.devices.open_device_manager);
        let mut device_controls = Vec::new();
        if !inputs.is_empty() {
            device_controls.push(rows(
                "Detected devices",
                always(move || connected.connected_input_rows()),
                "No input devices detected",
                "Currently connected mice, trackpads, touchscreens, smart pencils, and keyboards",
            ));
        }
        device_controls.push(action(
            "Open Device Manager",
            Rc::new(move || open_dm()),
            "Inspect all hardware devices, drivers, hardware IDs, and system resources",
            false,
        ));
        sections.push(Section::new("Connected input devices", device_controls));

        if has_mouse {
            sections.push(Section::new(
                "Mouse",
                vec![
                    self.option_default(
                        "Smooth scrolling",
                        &["input", "smooth_scroll"],
                        true,
                        "Glide smoothly when scrolling with a mouse wheel",
                    ),
                    self.option(
                        "Natural scrolling (mouse)",
                        &["input", "natural_scroll"],
                        "Reverse scroll wheel direction to match touchscreens",
                    ),
                    self.number_slider(
                        "Pointer speed",
                        &SENSITIVITY,
                        SPEED_STEP,
                        0.0,
                        |v| crate::settings::system::backends::display::float(round_to(v, 1)),
                        "",
                        "",
                    ),
                    self.option(
                        "Left-handed mouse",
                        &["input", "left_handed"],
                        "Swap primary and secondary mouse buttons",
                    ),
                ],
            ));
        }

        if has_trackpad {
            let (click_get, click_set) = (Rc::clone(&self.kb), Rc::clone(&self.kb));
            let mut pad_controls = vec![
                self.option(
                    "Natural scrolling",
                    &["input", "touchpad", "natural_scroll"],
                    "Content moves with your fingers",
                ),
                self.option("Tap to click", &["input", "touchpad", "tap_to_click"], ""),
                choice(
                    "Click method",
                    always(|| options(&TOUCHPAD_CLICK_METHODS)),
                    always(move || {
                        click_get
                            .get(&["input", "touchpad", "click_method"])
                            .filter(pyvalue::truthy)
                            .map_or_else(|| TOUCHPAD_CLICK_METHODS[0].0.to_owned(), |v| pyvalue::to_str(&v))
                    }),
                    set(move |method: String| click_set.set_touchpad_click_method(&method)),
                    "How physical trackpad presses right-click",
                ),
                self.number_slider(
                    "Scroll speed",
                    &TOUCHPAD_SCROLL_FACTOR,
                    SCROLL_SPEED_STEP,
                    DEFAULT_SCROLL_FACTOR,
                    |v| crate::settings::system::backends::display::float(round_to(v, 2)),
                    "x",
                    "Two-finger trackpad scroll speed multiplier",
                ),
            ];
            if !has_mouse {
                pad_controls.push(self.number_slider(
                    "Pointer speed",
                    &SENSITIVITY,
                    SPEED_STEP,
                    0.0,
                    |v| crate::settings::system::backends::display::float(round_to(v, 1)),
                    "",
                    "",
                ));
            }
            sections.push(Section::new("Trackpad", pad_controls));
        }

        if has_touchscreen {
            let mut touch_controls = vec![
                self.option_default(
                    "Touchscreen gestures",
                    &["input", "touchscreen", "gestures_enabled"],
                    true,
                    "Enable multi-touch gestures on connected touch displays",
                ),
                self.option_default(
                    "Auto on-screen keyboard",
                    &["input", "touchscreen", "auto_osk"],
                    true,
                    "Show the NeoDesk on-screen keyboard when tapping a text field",
                ),
                self.option_default(
                    "Long-press to right-click",
                    &["input", "touchscreen", "long_press_right_click"],
                    true,
                    "Hold a finger on screen to open context menus",
                ),
            ];
            if multi_monitor {
                let (touch_mons, touch_out_get, touch_out_set) =
                    (Rc::clone(&self.devices.monitors), Rc::clone(&self.kb), Rc::clone(&self.kb));
                touch_controls.push(choice(
                    "Touch display",
                    always(move || touch_mons()),
                    always(move || {
                        touch_out_get
                            .get(&["input", "touchscreen", "output"])
                            .filter(pyvalue::truthy)
                            .map_or_else(String::new, |v| pyvalue::to_str(&v))
                    }),
                    set(move |out: String| touch_out_set.set_mapped_output("touchscreen", &out)),
                    "Bind touch input to a specific monitor when multiple displays are connected",
                ));
            }
            sections.push(Section::new("Touchscreen", touch_controls));
        }

        if has_stylus {
            let (pen_curve_get, pen_curve_set) = (Rc::clone(&self.kb), Rc::clone(&self.kb));
            let mut stylus_controls = vec![
                choice(
                    "Pressure curve",
                    always(|| options(&PRESSURE_CURVES)),
                    always(move || {
                        pen_curve_get
                            .get(&["input", "tablet", "pressure_curve"])
                            .filter(pyvalue::truthy)
                            .map_or_else(|| "linear".to_owned(), |v| pyvalue::to_str(&v))
                    }),
                    set(move |curve: String| pen_curve_set.set_tablet_pressure_curve(&curve)),
                    "Stylus tip pressure sensitivity response",
                ),
                self.option_default(
                    "Tilt & angle sensing",
                    &["input", "tablet", "tilt_enabled"],
                    true,
                    "Forward smart pencil tilt and angle data to drawing apps",
                ),
                self.option(
                    "Left-handed orientation",
                    &["input", "tablet", "left_handed"],
                    "Rotate drawing tablet coordinates 180° for left-handed use",
                ),
            ];
            if multi_monitor {
                let (pen_mons, pen_out_get, pen_out_set) =
                    (Rc::clone(&self.devices.monitors), Rc::clone(&self.kb), Rc::clone(&self.kb));
                stylus_controls.push(choice(
                    "Mapped display",
                    always(move || pen_mons()),
                    always(move || {
                        pen_out_get
                            .get(&["input", "tablet", "output"])
                            .filter(pyvalue::truthy)
                            .map_or_else(String::new, |v| pyvalue::to_str(&v))
                    }),
                    set(move |out: String| pen_out_set.set_mapped_output("tablet", &out)),
                    "Monitor region mapped to your stylus or drawing tablet",
                ));
            }
            sections.push(Section::new("Smart pencil & drawing tablet", stylus_controls));
        }

        let (listing, first, choosing) = (Rc::clone(self), Rc::clone(&self.kb), Rc::clone(self));
        sections.push(Section::new(
            "Keyboard",
            vec![
                choice(
                    "Layout",
                    always(move || listing.layout_options()),
                    get(move || {
                        first
                            .current_layouts()
                            .into_iter()
                            .next()
                            .ok_or_else(|| SettingError::new("list index out of range"))
                    }),
                    set(move |code: String| choosing.set_first_layout(&code)),
                    "",
                ),
                self.number_slider(
                    "Repeat delay",
                    &REPEAT_DELAY,
                    DELAY_STEP,
                    DEFAULT_DELAY,
                    whole,
                    " ms",
                    "How long to hold a key before it repeats",
                ),
                self.number_slider("Repeat rate", &REPEAT_RATE, RATE_STEP, DEFAULT_RATE, whole, " per second", ""),
            ],
        ));
        sections
    }

    fn group_choice(
        &self,
        label: &str,
        name: &'static str,
        choices: &'static [(&'static str, &'static str)],
        description: &str,
    ) -> Control {
        let (reading, writing) = (Rc::clone(&self.kb), Rc::clone(&self.kb));
        choice(
            label,
            always(move || options(choices)),
            always(move || reading.group(name)),
            set(move |option: String| writing.set_group(name, &option)),
            description,
        )
    }

    /// Advanced settings.
    #[must_use]
    #[allow(clippy::too_many_lines)] // composes Layouts, hardware-adaptive Touchpad/Pointer, and Keyboard shortcuts
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let mut layouts = {
            let (current, setting, naming, listing, adding) =
                (Rc::clone(&self.kb), Rc::clone(&self.kb), Rc::clone(self), Rc::clone(self), Rc::clone(self));
            vec![
                items(
                    "Layouts in use",
                    always(move || current.current_layouts()),
                    set(move |codes: Vec<String>| setting.set_layouts(&codes)),
                    Some(Rc::new(move |code: &str| {
                        Ok(naming.layout_names.get(code).cloned().unwrap_or_else(|| code.to_owned()))
                    })),
                    true,
                    "The first is used when you log in",
                ),
                choice(
                    "Add a layout",
                    always(move || {
                        let mut found = options(&[("", "—")]);
                        found.extend(listing.layout_options());
                        found
                    }),
                    always(String::new),
                    set(move |code: String| adding.add_layout(&code)),
                    "",
                ),
                self.group_choice("Switch layout with", "switch", &SWITCH, ""),
                self.group_choice("Caps Lock acts as", "caps", &CAPS, ""),
                self.group_choice("Compose key", "compose", &COMPOSE, "Type accented letters: Compose, then ' and e"),
            ]
        };
        if self.light.device().is_some() {
            let (reading, writing) = (Rc::clone(&self.light), Rc::clone(&self.light));
            layouts.push(slider(
                "Keyboard backlight",
                0.0,
                PERCENT,
                LIGHT_STEP,
                #[allow(clippy::cast_precision_loss)] // a percentage
                always(move || reading.percent().map_or(0.0, |p| p as f64)),
                set(move |percent: f64| writing.set_percent(percent)),
                " %",
                "",
            ));
        }
        let inputs = (self.devices.connected_inputs)();
        let has_mouse = inputs.iter().any(|d| d.input_kind == Some(InputKind::Mouse));
        let has_trackpad = inputs.iter().any(|d| d.input_kind == Some(InputKind::Touchpad));
        let (swipe, swiping, accel, accelerating) =
            (Rc::clone(&self.kb), Rc::clone(&self.kb), Rc::clone(&self.kb), Rc::clone(&self.kb));
        let (shortcuts, changed) = (Rc::clone(self), Rc::clone(self));
        let mut sections = vec![Section::new("Layouts", layouts)];
        let accel_control = choice(
            "Pointer acceleration",
            always(|| options(&ACCEL)),
            always(move || {
                accel
                    .get(&["input", "accel_profile"])
                    .filter(pyvalue::truthy)
                    .map_or_else(|| ACCEL[0].0.to_owned(), |v| pyvalue::to_str(&v))
            }),
            set(move |profile: String| accelerating.set_accel_profile(&profile)),
            "",
        );
        if has_trackpad {
            sections.push(Section::new(
                "Touchpad",
                vec![
                    self.option_default(
                        "Disable while typing",
                        &["input", "touchpad", "disable_while_typing"],
                        true,
                        "",
                    ),
                    toggle(
                        "Swipe three fingers to switch workspaces",
                        always(move || swipe.workspace_swipe()),
                        set(move |on: bool| swiping.set_workspace_swipe(on)),
                        "",
                    ),
                    accel_control,
                ],
            ));
        } else if has_mouse {
            sections.push(Section::new("Pointer", vec![accel_control]));
        }
        sections.push(Section::new(
            "Keyboard shortcuts",
            vec![
                rows(
                    "Shortcuts",
                    always(move || shortcuts.shortcut_rows()),
                    "No shortcuts",
                    "Shortcuts in hyprland.lua stay there: changing one overrides it, and Reset gives it back",
                ),
                rows(
                    "Changed shortcuts",
                    always(move || changed.changed_rows()),
                    "None of your shortcuts are changed",
                    "",
                ),
            ],
        ));
        sections
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "keyboard",
            "Keyboard & touchpad",
            "input-keyboard-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fmt::Write as _;

    use neodesk_services::backlight::Backlight;
    use serde_json::json;

    use super::*;
    use crate::settings::structure;
    use crate::settings::system::backends::test_support::{Found, Hypr, LST, NoBus, USER_LUA, desktop, hypr, write};

    struct Setup {
        hypr: Hypr,
        page: Rc<KeyboardPage>,
        _home: tempfile::TempDir,
    }

    fn setup_with(running: &[(&str, Value)], light: bool, devices: DeviceSources) -> Setup {
        let (desktop, _received, home) = desktop();
        let hypr = hypr(&desktop.dirs, USER_LUA);
        let lst = home.path().join("evdev.lst");
        write(&lst, LST);
        let leds = home.path().join("leds");
        if light {
            write(&leds.join("apple::kbd_backlight").join("max_brightness"), "255");
            write(&leds.join("apple::kbd_backlight").join("brightness"), "51");
        }
        let running: HashMap<String, Value> = running.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
        let lua = hypr.store.borrow().hyprland_lua();
        let keyboard =
            Keyboard::new(Rc::clone(&hypr.store), Rc::new(move |name: &str| running.get(name).cloned()), &lua, &lst);
        let page = KeyboardPage::with_devices(
            keyboard,
            Rc::new(Backlight::new("leds", &leds, "kbd_backlight", NoBus, 0)),
            devices,
        );
        Setup { hypr, page, _home: home }
    }

    fn setup(running: &[(&str, Value)], light: bool) -> Setup {
        setup_with(running, light, DeviceSources::default())
    }

    fn found(setup: &Setup) -> Found {
        Found::of([setup.page.basic(), setup.page.advanced()].concat())
    }

    /// The Lua that sets one nested input option in the running Hyprland, as the store sends it.
    fn option_lua(path: &str, value: &str) -> String {
        let parts: Vec<&str> = path.split(':').collect();
        let (key, tables) = parts.split_last().unwrap();
        let mut opening = String::new();
        let mut closing = String::new();
        for (depth, name) in tables.iter().enumerate() {
            let _ = writeln!(opening, "{}{name} = {{", "    ".repeat(depth + 1));
        }
        for depth in (1..=tables.len()).rev() {
            let _ = writeln!(closing, "{}}},", "    ".repeat(depth));
        }
        format!("hl.config({{\n{opening}{}{key} = {value},\n{closing}}})", "    ".repeat(tables.len() + 1))
    }

    fn applied(setup: &Setup) -> Vec<String> {
        setup.hypr.applied.lock().unwrap().clone()
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let s = setup(&[], false);
        assert_eq!(structure::render(&s.page.spec()), structure::golden("keyboard"));
    }

    #[test]
    fn layouts_repeat_touchpad_and_backlight() {
        let s = setup(&[("input:kb_layout", json!("us")), ("input:kb_options", json!("ctrl:swapcaps"))], true);
        let found = found(&s);
        let names = |pairs: &[(&str, &str)]| -> Options { options(pairs) };
        assert_eq!(
            (found.choice("Layout").options)().unwrap(),
            names(&[("us", "English (US)"), ("fr", "French"), ("de", "German")])
        );
        (found.choice("Add a layout").set)("de".to_owned()).unwrap();
        (found.choice("Layout").set)("de".to_owned()).unwrap();
        assert_eq!((found.items("Layouts in use").get)().unwrap(), ["de", "us"]);
        assert_eq!((found.items("Layouts in use").describe.as_ref().unwrap())("de").unwrap(), "German");
        (found.items("Layouts in use").set)(vec!["us".to_owned()]).unwrap();
        (found.slider("Repeat delay").set)(250.7).unwrap();
        (found.toggle("Natural scrolling").set)(true).unwrap();
        (found.slider("Pointer speed").set)(0.34).unwrap();
        assert!(((found.slider("Repeat delay").get)().unwrap() - 250.0).abs() < f64::EPSILON);
        assert!((found.toggle("Natural scrolling").get)().unwrap());
        assert!(((found.slider("Pointer speed").get)().unwrap() - 0.3).abs() < f64::EPSILON);
        (found.choice("Caps Lock acts as").set)("caps:escape".to_owned()).unwrap();
        assert_eq!((found.choice("Caps Lock acts as").get)().unwrap(), "caps:escape");
        assert!(((found.slider("Keyboard backlight").get)().unwrap() - 20.0).abs() < f64::EPSILON);
        (found.toggle("Swipe three fingers to switch workspaces").set)(true).unwrap();
        assert!((found.toggle("Swipe three fingers to switch workspaces").get)().unwrap());
        assert!(!Found::of(setup(&[], false).page.advanced()).has("Keyboard backlight"), "no light: no slider");
    }

    #[test]
    fn shortcut_rows_edit_add_and_reset() {
        let s = setup(&[], false);
        let rows = |s: &Setup| -> HashMap<String, Row> {
            let found = Found::of(s.page.advanced());
            (found.rows("Shortcuts").rows)().unwrap().into_iter().map(|r| (r.title.clone(), r)).collect()
        };
        let found = rows(&s);
        let labels: Vec<&str> = found["SUPER + R"].actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Command", "Keys", "Remove"]);
        let only: Vec<&str> = found["SUPER + left"].actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(only, ["Remove"], "not a command: only removable");
        assert_eq!(
            (found["SUPER + R"].actions[0].run)("evince".to_owned()).unwrap().as_deref(),
            Some("SUPER + R now runs evince")
        );
        let found = rows(&s);
        assert_eq!(found["SUPER + R"].detail, "evince (made in NeoDesk)");
        let moved = (found["SUPER + R"].actions[1].run)("super + o".to_owned()).unwrap();
        assert_eq!(moved.as_deref(), Some("evince moved to SUPER + O"));
        let add = &found["New shortcut"].actions[0];
        assert_eq!((add.run)("SUPER + B = firefox".to_owned()).unwrap().as_deref(), Some("SUPER + B runs firefox"));
        assert_eq!(
            (add.run)("SUPER + B firefox".to_owned()),
            Err(SettingError::new("type the keys, '=', then the command, e.g. SUPER + B = firefox"))
        );
        let changed = (Found::of(s.page.advanced()).rows("Changed shortcuts").rows)().unwrap();
        assert_eq!(changed.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["SUPER + R"]);
        assert_eq!(
            (changed[0].actions[0].run)(String::new()).unwrap().as_deref(),
            Some("SUPER + R is back as you wrote it")
        );
    }

    #[test]
    fn tap_to_click_and_repeat_rate_follow_hyprland_and_reach_it() {
        let s = setup(&[("input:touchpad:tap_to_click", json!(true)), ("input:repeat_rate", json!(30))], false);
        let found = found(&s);
        assert!((found.toggle("Tap to click").get)().unwrap());
        assert!(((found.slider("Repeat rate").get)().unwrap() - 30.0).abs() < f64::EPSILON, "what Hyprland has");
        (found.toggle("Tap to click").set)(false).unwrap();
        (found.slider("Repeat rate").set)(45.0).unwrap();
        let sent = applied(&s);
        assert_eq!(
            sent[sent.len() - 2..],
            [option_lua("input:touchpad:tap_to_click", "false"), option_lua("input:repeat_rate", "45")]
        );
        for bad in [5.0, 81.0] {
            let refused = (found.slider("Repeat rate").set)(bad).unwrap_err();
            assert!(refused.0.starts_with("repeat rate is 10 to 80, not "), "{refused}");
        }
        assert_eq!(applied(&s).len(), sent.len(), "a rejected rate is not sent to Hyprland");
        let generated = std::fs::read_to_string(s.hypr.store.borrow().lua_path()).unwrap();
        assert!(generated.contains("tap_to_click = false") && generated.contains("repeat_rate = 45"));
    }

    #[test]
    fn the_switch_key_typing_and_acceleration_reach_hyprland_and_bad_values_do_not() {
        let s = setup(&[("input:kb_options", json!("ctrl:swapcaps")), ("input:accel_profile", json!("flat"))], false);
        let found = found(&s);
        assert_eq!((found.choice("Pointer acceleration").get)().unwrap(), "flat", "what Hyprland has");
        assert_eq!((found.choice("Switch layout with").get)().unwrap(), "");
        (found.choice("Switch layout with").set)("grp:alt_shift_toggle".to_owned()).unwrap();
        assert_eq!(
            applied(&s).last().unwrap(),
            &option_lua("input:kb_options", "\"ctrl:swapcaps,grp:alt_shift_toggle\"")
        );
        (found.choice("Switch layout with").set)("grp:win_space_toggle".to_owned()).unwrap();
        assert_eq!(
            applied(&s).last().unwrap(),
            &option_lua("input:kb_options", "\"ctrl:swapcaps,grp:win_space_toggle\"")
        );
        (found.toggle("Disable while typing").set)(false).unwrap();
        assert_eq!(applied(&s).last().unwrap(), &option_lua("input:touchpad:disable_while_typing", "false"));
        (found.choice("Pointer acceleration").set)("adaptive".to_owned()).unwrap();
        assert_eq!(applied(&s).last().unwrap(), &option_lua("input:accel_profile", "\"adaptive\""));
        let count = applied(&s).len();
        for (label, bad, why) in [
            ("Switch layout with", "grp:bogus", "'grp:bogus' is not a choice here"),
            ("Switch layout with", "caps:escape", "'caps:escape' is not a choice here"),
            ("Pointer acceleration", "custom", "'custom' is not a pointer acceleration profile"),
            ("Pointer acceleration", "", "'' is not a pointer acceleration profile"),
        ] {
            assert_eq!((found.choice(label).set)(bad.to_owned()), Err(SettingError::new(why)));
        }
        assert_eq!(applied(&s).len(), count, "nothing rejected reaches Hyprland");
    }

    #[test]
    fn smooth_scroll_defaults_on_and_integrated_device_settings_persist() {
        let all_devices = DeviceSources {
            connected_inputs: Rc::new(|| {
                vec![
                    synthetic_input("input:mouse0", "USB Optical Mouse", InputKind::Mouse, &["Scroll wheel"]),
                    synthetic_input("input:pad0", "Precision Trackpad", InputKind::Touchpad, &["Multi-touch"]),
                    synthetic_input("input:touch0", "Built-in Touchscreen", InputKind::Touchscreen, &["Multi-touch"]),
                    synthetic_input("input:pen0", "Smart Pencil Pro", InputKind::Stylus, &["Pressure", "Tilt"]),
                ]
            }),
            monitors: Rc::new(|| {
                vec![
                    (String::new(), "Automatic (Primary display)".to_owned()),
                    ("eDP-1".to_owned(), "eDP-1 (Built-in)".to_owned()),
                    ("DP-1".to_owned(), "DP-1 (External)".to_owned()),
                ]
            }),
            ..DeviceSources::default()
        };
        let s = setup_with(&[], false, all_devices);
        let found = found(&s);
        // Smooth scrolling MUST be ON by default out of the box (H235).
        assert!((found.toggle("Smooth scrolling").get)().unwrap(), "smooth scrolling should default ON");
        (found.toggle("Smooth scrolling").set)(false).unwrap();
        assert!(!(found.toggle("Smooth scrolling").get)().unwrap());
        assert_eq!(applied(&s).last().unwrap(), &option_lua("input:smooth_scroll", "false"));
        (found.toggle("Smooth scrolling").set)(true).unwrap();
        assert!((found.toggle("Smooth scrolling").get)().unwrap());

        // Trackpad click method & scroll speed, touchscreen defaults, smart pencil pressure curve & tilt (H236).
        assert_eq!((found.choice("Click method").get)().unwrap(), "clickfinger");
        (found.choice("Click method").set)("button_areas".to_owned()).unwrap();
        assert_eq!((found.choice("Click method").get)().unwrap(), "button_areas");
        (found.slider("Scroll speed").set)(1.75).unwrap();
        assert!(((found.slider("Scroll speed").get)().unwrap() - 1.75).abs() < f64::EPSILON);

        assert!((found.toggle("Touchscreen gestures").get)().unwrap());
        assert!((found.toggle("Auto on-screen keyboard").get)().unwrap());
        assert!((found.toggle("Long-press to right-click").get)().unwrap());
        assert!(found.has("Touch display"), "multi-monitor setup shows Touch display mapping");
        (found.toggle("Auto on-screen keyboard").set)(false).unwrap();
        assert_eq!(applied(&s).last().unwrap(), &option_lua("input:touchscreen:auto_osk", "false"));

        assert_eq!((found.choice("Pressure curve").get)().unwrap(), "linear");
        (found.choice("Pressure curve").set)("soft".to_owned()).unwrap();
        assert_eq!((found.choice("Pressure curve").get)().unwrap(), "soft");
        assert!((found.toggle("Tilt & angle sensing").get)().unwrap());
        assert!(found.has("Mapped display"), "multi-monitor setup shows Mapped display");
        (found.toggle("Left-handed orientation").set)(true).unwrap();
        assert_eq!(applied(&s).last().unwrap(), &option_lua("input:tablet:left_handed", "true"));
    }

    #[test]
    fn hides_unconnected_device_sections_and_single_monitor_mapping_clutter() {
        // Desktop with Mouse + Keyboard only: Trackpad, Touchscreen, and Smart Pencil MUST be hidden (H238).
        let desktop_only = setup_with(
            &[],
            false,
            DeviceSources {
                connected_inputs: Rc::new(|| {
                    vec![
                        synthetic_input("input:mouse0", "USB Mouse", InputKind::Mouse, &[]),
                        synthetic_input("input:kbd0", "USB Keyboard", InputKind::Keyboard, &[]),
                    ]
                }),
                ..DeviceSources::default()
            },
        );
        let f_desk = found(&desktop_only);
        assert!(f_desk.has("Smooth scrolling"));
        assert!(f_desk.has("Pointer speed"));
        assert!(f_desk.has("Pointer acceleration"));
        assert!(!f_desk.has("Tap to click"), "desktop without trackpad hides Trackpad");
        assert!(!f_desk.has("Disable while typing"), "desktop without trackpad hides advanced Touchpad");
        assert!(!f_desk.has("Touchscreen gestures"), "no touchscreen connected");
        assert!(!f_desk.has("Pressure curve"), "no smart pencil connected");

        // Laptop with Trackpad only (no external mouse): hides Mouse wheel toggles, keeps Pointer speed on Trackpad.
        let pad_only = setup_with(
            &[],
            false,
            DeviceSources {
                connected_inputs: Rc::new(|| {
                    vec![synthetic_input("input:pad0", "Internal Trackpad", InputKind::Touchpad, &["Multi-touch"])]
                }),
                ..DeviceSources::default()
            },
        );
        let f_pad = found(&pad_only);
        assert!(f_pad.has("Tap to click"));
        assert!(f_pad.has("Pointer speed"));
        assert!(!f_pad.has("Smooth scrolling"), "no mouse connected");
        assert!(!f_pad.has("Touchscreen gestures"));
        assert!(!f_pad.has("Pressure curve"));

        // Single-monitor touchscreen hides redundant "Touch display" monitor selector.
        let single_touch = setup_with(
            &[],
            false,
            DeviceSources {
                connected_inputs: Rc::new(|| {
                    vec![synthetic_input("input:touch0", "Built-in Touch", InputKind::Touchscreen, &[])]
                }),
                monitors: Rc::new(|| {
                    vec![
                        (String::new(), "Automatic (Primary display)".to_owned()),
                        ("eDP-1".to_owned(), "eDP-1".to_owned()),
                    ]
                }),
                ..DeviceSources::default()
            },
        );
        let f_touch = found(&single_touch);
        assert!(f_touch.has("Touchscreen gestures"));
        assert!(!f_touch.has("Touch display"), "single monitor must not show redundant display selector");
    }
}
