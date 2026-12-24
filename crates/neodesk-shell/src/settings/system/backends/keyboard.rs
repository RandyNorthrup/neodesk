// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Keyboard and touchpad through Hyprland's input options, and the keyboard shortcut editor
//! (`neodesk.settings.backends.keyboard`).
//!
//! Values NeoDesk sets live in the Hyprland settings store (applied at once, saved for later sessions); other
//! values are read from the running Hyprland. Shortcuts the user wrote in hyprland.lua are never edited there:
//! changing or removing one takes its key combination away (`hl.unbind`) in NeoDesk's file, which loads last, and
//! Reset gives it back.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::compositor::hyprland_settings::{Bind, Gesture, Store};
use neodesk_core::{pyrepr, pyvalue};
use serde_json::Value;

use crate::settings::controls::{Res, SettingError, fmt_g};

/// XKB's list of layouts and options.
pub const EVDEV_LST: &str = "/usr/share/X11/xkb/rules/evdev.lst";
/// What Caps Lock can do.
pub const CAPS: [(&str, &str); 5] = [
    ("", "Caps Lock"),
    ("caps:escape", "Escape"),
    ("ctrl:nocaps", "Control"),
    ("caps:backspace", "Backspace"),
    ("caps:none", "Nothing"),
];
/// Which key composes accented letters.
pub const COMPOSE: [(&str, &str); 4] =
    [("", "None"), ("compose:ralt", "Right Alt"), ("compose:rctrl", "Right Ctrl"), ("compose:menu", "Menu")];
/// Which keys switch the layout.
pub const SWITCH: [(&str, &str); 5] = [
    ("", "None"),
    ("grp:win_space_toggle", "Super+Space"),
    ("grp:alt_shift_toggle", "Alt+Shift"),
    ("grp:ctrl_space_toggle", "Ctrl+Space"),
    ("grp:caps_toggle", "Caps Lock"),
];
/// Pointer acceleration profiles.
pub const ACCEL: [(&str, &str); 2] = [("adaptive", "Adaptive"), ("flat", "Flat (none)")];
/// Trackpad physical click methods.
pub const TOUCHPAD_CLICK_METHODS: [(&str, &str); 2] =
    [("clickfinger", "Two-finger click"), ("button_areas", "Bottom-right corner")];
/// Smart pencil / drawing tablet pressure response curves.
pub const PRESSURE_CURVES: [(&str, &str); 3] =
    [("soft", "Soft (lighter touch)"), ("linear", "Linear (balanced)"), ("firm", "Firm (heavier press)")];
/// The numeric input options Settings changes, with the range it accepts (Hyprland itself checks none of them).
pub const NUMBERS: [(&[&str], (f64, f64)); 4] = [
    (&["input", "repeat_delay"], (100.0, 1000.0)), // ms before a held key repeats
    (&["input", "repeat_rate"], (10.0, 80.0)),     // repeats per second
    (&["input", "sensitivity"], (-1.0, 1.0)),      // pointer speed; libinput's range
    (&["input", "touchpad", "scroll_factor"], (0.25, 3.0)), // trackpad scroll speed multiplier
];
/// The most layouts one can use.
pub const MAX_LAYOUTS: usize = 4;
/// The layout when none is set.
pub const DEFAULT_LAYOUT: (&str, &str) = ("us", "English (US)");
const WORKSPACE_FINGERS: i64 = 3;
/// What a binding that is neither a command nor a Hyprland action does, as the page shows it.
const LUA: &str = "Lua";

/// NeoDesk's workspace swipe: three fingers sideways.
#[must_use]
pub fn workspace_swipe_gesture() -> Gesture {
    Gesture { fingers: WORKSPACE_FINGERS, direction: "horizontal".to_owned(), action: "workspace".to_owned() }
}

#[allow(clippy::unwrap_used)] // literal patterns, checked by the tests
static KEYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:((SUPER|SHIFT|CTRL|CONTROL|ALT|MOD[1-5])\s*\+\s*)*[A-Za-z0-9_]{1,24})$").unwrap()
});
#[allow(clippy::unwrap_used)]
static BIND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*hl\.bind\(\s*"([^"]+)"\s*,\s*(.+?)\)\s*(?:--.*)?$"#).unwrap());
#[allow(clippy::unwrap_used)]
static EXEC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"hl\.dsp\.exec_cmd\(\s*"((?:[^"\\]|\\.)*)"\s*\)"#).unwrap());
#[allow(clippy::unwrap_used)]
static DISPATCHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"hl\.dsp\.(\w+)").unwrap());

/// The groups of XKB options, by name.
#[must_use]
pub fn group_options(name: &str) -> &'static [(&'static str, &'static str)] {
    match name {
        "caps" => &CAPS,
        "compose" => &COMPOSE,
        _ => &SWITCH,
    }
}

/// The range Settings accepts for a numeric option.
#[must_use]
pub fn number_range(path: &[&str]) -> (f64, f64) {
    NUMBERS.iter().find(|(p, _)| *p == path).map_or((f64::MIN, f64::MAX), |(_, range)| *range)
}

/// (code, name) of every keyboard layout XKB's list `lst` holds.
#[must_use]
pub fn layouts(lst: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(lst) else {
        return vec![(DEFAULT_LAYOUT.0.to_owned(), DEFAULT_LAYOUT.1.to_owned())];
    };
    let mut found = Vec::new();
    let mut inside = false;
    for line in pyrepr::splitlines(&text) {
        if line.starts_with("! ") {
            inside = pyrepr::strip(line) == "! layout";
        } else if inside && !pyrepr::strip(line).is_empty() {
            let stripped = pyrepr::strip(line);
            let (code, name) = stripped.split_once(' ').unwrap_or((stripped, ""));
            found.push((code.to_owned(), pyrepr::strip(name).to_owned()));
        }
    }
    found
}

/// A key binding: who made it, the keys, and what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    /// The keys, normalised.
    pub keys: String,
    /// A command line, or the name of a Hyprland action ("focus", "close"…).
    pub action: String,
    /// Set for bindings that run a command (those can be changed).
    pub command: Option<String>,
    /// Written in hyprland.lua (false: made in NeoDesk).
    pub yours: bool,
}

/// A JSON string literal's text decoded (None: not valid JSON, e.g. a Lua-only escape such as `\'`).
fn json_text(escaped: &str) -> Option<String> {
    serde_json::from_str::<String>(&format!("\"{escaped}\"")).ok()
}

/// Bindings written in hyprland.lua (one `hl.bind` per line).
///
/// A command whose escapes JSON does not know (Lua's `\'`, `\065`…) is shown as a Lua binding: removable, not
/// editable (the reference crashed reading it).
#[must_use]
pub fn user_shortcuts(text: &str) -> Vec<Shortcut> {
    let mut found = Vec::new();
    for line in pyrepr::splitlines(text) {
        let Ok(Some(matched)) = BIND.captures(line) else { continue };
        let (Some(keys), Some(target)) = (matched.get(1), matched.get(2)) else { continue };
        let target = target.as_str();
        let exec = EXEC.captures(target).ok().flatten().and_then(|c| c.get(1).map(|m| m.as_str().to_owned()));
        let (action, command) = if let Some(escaped) = exec {
            match json_text(&escaped) {
                Some(text) => (text.clone(), Some(text)),
                None => (LUA.to_owned(), None),
            }
        } else {
            let dispatcher = DISPATCHER.captures(target).ok().flatten().and_then(|c| c.get(1));
            (dispatcher.map_or(LUA, |m| m.as_str()).to_owned(), None)
        };
        found.push(Shortcut { keys: normal(keys.as_str()), action, command, yours: true });
    }
    found
}

/// Modifiers and single-letter keys in capitals (Hyprland matches letters either way).
///
/// Key names such as Return keep their spelling, which XKB needs.
#[must_use]
pub fn normal(keys: &str) -> String {
    let parts: Vec<&str> = keys.split('+').map(pyrepr::strip).collect();
    let Some((key, mods)) = parts.split_last() else { return String::new() };
    let mut out: Vec<String> = mods.iter().map(|m| m.to_uppercase()).collect();
    out.push(if key.chars().count() == 1 { key.to_uppercase() } else { (*key).to_owned() });
    out.join(" + ")
}

/// A key combination like `SUPER + SHIFT + T`, normalised.
///
/// # Errors
/// It is not one.
pub fn check_keys(keys: &str) -> Res<String> {
    if !KEYS.is_match(pyrepr::strip(keys)).unwrap_or(false) {
        return Err(SettingError(format!("{} is not a key combination like SUPER + T", pyrepr::string(keys))));
    }
    Ok(normal(keys))
}

/// Asks the running Hyprland for an option (`input:kb_layout`); None when unknown.
pub type ReadOption = Rc<dyn Fn(&str) -> Option<Value>>;

/// Input options, layouts, gestures and shortcuts for Settings.
pub struct Keyboard {
    store: Rc<RefCell<Store>>,
    read_option: ReadOption,
    /// The user's hyprland.lua.
    pub hyprland_lua: PathBuf,
    /// XKB's list.
    pub lst: PathBuf,
}

fn failed(err: impl std::fmt::Display) -> SettingError {
    SettingError(err.to_string())
}

impl Keyboard {
    /// `read_option` asks the running Hyprland; `hyprland_lua` is the user's file.
    #[must_use]
    pub fn new(store: Rc<RefCell<Store>>, read_option: ReadOption, hyprland_lua: &Path, lst: &Path) -> Self {
        Self { store, read_option, hyprland_lua: hyprland_lua.to_path_buf(), lst: lst.to_path_buf() }
    }

    /// An input option: NeoDesk's value, else the running Hyprland's.
    #[must_use]
    pub fn get(&self, path: &[&str]) -> Option<Value> {
        let mine = self.store.borrow().option(path);
        mine.or_else(|| (self.read_option)(&path.join(":")))
    }

    /// Read a boolean input option, falling back to `default` when neither NeoDesk nor the compositor has set it.
    #[must_use]
    pub fn bool_option(&self, path: &[&str], default: bool) -> bool {
        self.get(path).map_or(default, |v| pyvalue::truthy(&v))
    }

    /// Change an input option now and for later sessions.
    ///
    /// # Errors
    /// Hyprland refused it, or it could not be saved.
    pub fn set(&self, path: &[&str], value: Value) -> Res<()> {
        self.store.borrow_mut().set_option(path, value).map_err(failed)
    }

    /// Change a numeric input option (one of [`NUMBERS`]) within its range.
    ///
    /// # Errors
    /// Out of range, or as [`Self::set`].
    pub fn set_number(&self, path: &[&str], value: &Value) -> Res<()> {
        let (low, high) = number_range(path);
        let number = value.as_f64().unwrap_or(f64::NAN);
        if !(low <= number && number <= high) {
            let name = path.last().map_or_else(String::new, |n| n.replace('_', " "));
            return Err(SettingError(format!("{name} is {} to {}, not {}", fmt_g(low), fmt_g(high), fmt_g(number))));
        }
        self.set(path, value.clone())
    }

    /// Pointer acceleration: one of [`ACCEL`].
    ///
    /// # Errors
    /// Not a profile, or as [`Self::set`].
    pub fn set_accel_profile(&self, profile: &str) -> Res<()> {
        if !ACCEL.iter().any(|(k, _)| *k == profile) {
            return Err(SettingError(format!("{} is not a pointer acceleration profile", pyrepr::string(profile))));
        }
        self.set(&["input", "accel_profile"], Value::String(profile.to_owned()))
    }

    /// Trackpad physical click method: one of [`TOUCHPAD_CLICK_METHODS`].
    ///
    /// # Errors
    /// Not a valid click method, or as [`Self::set`].
    pub fn set_touchpad_click_method(&self, method: &str) -> Res<()> {
        if !TOUCHPAD_CLICK_METHODS.iter().any(|(k, _)| *k == method) {
            return Err(SettingError(format!("{} is not a trackpad click method", pyrepr::string(method))));
        }
        self.set(&["input", "touchpad", "click_method"], Value::String(method.to_owned()))
    }

    /// Smart pencil / drawing tablet pressure curve: one of [`PRESSURE_CURVES`].
    ///
    /// # Errors
    /// Not a valid pressure curve, or as [`Self::set`].
    pub fn set_tablet_pressure_curve(&self, curve: &str) -> Res<()> {
        if !PRESSURE_CURVES.iter().any(|(k, _)| *k == curve) {
            return Err(SettingError(format!("{} is not a stylus pressure curve", pyrepr::string(curve))));
        }
        self.set(&["input", "tablet", "pressure_curve"], Value::String(curve.to_owned()))
    }

    /// Map a touchscreen (`"touchscreen"`) or drawing tablet (`"tablet"`) to a specific display output (`""` = Auto).
    ///
    /// # Errors
    /// Unsupported input section, or as [`Self::set`].
    pub fn set_mapped_output(&self, section: &str, output: &str) -> Res<()> {
        if !matches!(section, "touchscreen" | "tablet") {
            return Err(SettingError(format!("{} cannot be mapped to a display", pyrepr::string(section))));
        }
        self.set(&["input", section, "output"], Value::String(output.to_owned()))
    }

    fn text_option(&self, path: &[&str], default: &str) -> String {
        self.get(path).filter(pyvalue::truthy).map_or_else(|| default.to_owned(), |v| pyvalue::to_str(&v))
    }

    /// Layout codes in order (the first is used at start).
    #[must_use]
    pub fn current_layouts(&self) -> Vec<String> {
        let value = self.text_option(&["input", "kb_layout"], DEFAULT_LAYOUT.0);
        value.split(',').filter(|c| !c.is_empty()).map(str::to_owned).collect()
    }

    /// Use these layouts, the first by default.
    ///
    /// # Errors
    /// Unknown layouts, none or too many, or as [`Self::set`].
    pub fn set_layouts(&self, codes: &[String]) -> Res<()> {
        let known: Vec<String> = layouts(&self.lst).into_iter().map(|(code, _)| code).collect();
        let unknown: Vec<&str> = codes.iter().filter(|c| !known.contains(c)).map(String::as_str).collect();
        if !unknown.is_empty() || codes.is_empty() || codes.len() > MAX_LAYOUTS {
            let mut message = format!("choose 1 to {MAX_LAYOUTS} known layouts");
            if !unknown.is_empty() {
                let _ = write!(message, " ({} unknown)", unknown.join(", "));
            }
            return Err(SettingError(message));
        }
        self.set(&["input", "kb_layout"], Value::String(codes.join(",")))
    }

    /// The XKB options in use.
    #[must_use]
    pub fn xkb_options(&self) -> Vec<String> {
        let value = self.text_option(&["input", "kb_options"], "");
        value.split(',').filter(|o| !o.is_empty()).map(str::to_owned).collect()
    }

    /// The option chosen in one group (caps, compose, switch), "" for none.
    #[must_use]
    pub fn group(&self, name: &str) -> String {
        let options = group_options(name);
        self.xkb_options().into_iter().find(|o| options.iter().any(|(k, _)| k == o)).unwrap_or_default()
    }

    /// Choose one option of a group, keeping every other XKB option.
    ///
    /// # Errors
    /// Not an option of the group, or as [`Self::set`].
    pub fn set_group(&self, name: &str, option: &str) -> Res<()> {
        let options = group_options(name);
        if !options.iter().any(|(k, _)| *k == option) {
            return Err(SettingError(format!("{} is not a choice here", pyrepr::string(option))));
        }
        let mut kept: Vec<String> =
            self.xkb_options().into_iter().filter(|o| !options.iter().any(|(k, _)| k == o)).collect();
        if !option.is_empty() {
            kept.push(option.to_owned());
        }
        self.set(&["input", "kb_options"], Value::String(kept.join(",")))
    }

    /// Whether three fingers sideways switch workspaces (NeoDesk's gesture).
    #[must_use]
    pub fn workspace_swipe(&self) -> bool {
        self.store.borrow().settings.gestures.contains(&workspace_swipe_gesture())
    }

    /// Turn the workspace swipe on or off.
    ///
    /// # Errors
    /// It could not be saved, or Hyprland did not reload.
    pub fn set_workspace_swipe(&self, on: bool) -> Res<()> {
        let swipe = workspace_swipe_gesture();
        let mut gestures: Vec<Gesture> =
            self.store.borrow().settings.gestures.iter().filter(|g| **g != swipe).cloned().collect();
        if on {
            gestures.push(swipe);
        }
        self.store.borrow_mut().set_gestures(gestures).map_err(failed)
    }

    fn yours(&self) -> Vec<Shortcut> {
        std::fs::read_to_string(&self.hyprland_lua).map_or_default(|text| user_shortcuts(&text))
    }

    fn mine(&self) -> (Vec<Bind>, Vec<String>) {
        let store = self.store.borrow();
        (store.settings.shortcuts.clone(), store.settings.unbinds.clone())
    }

    /// Every binding in effect: yours (unless taken away) and NeoDesk's, by keys.
    #[must_use]
    pub fn shortcuts(&self) -> Vec<Shortcut> {
        let (binds, unbinds) = self.mine();
        let mut all: Vec<Shortcut> = self.yours().into_iter().filter(|s| !unbinds.contains(&s.keys)).collect();
        all.extend(binds.into_iter().map(|b| Shortcut {
            keys: b.keys,
            action: b.command.clone(),
            command: Some(b.command),
            yours: false,
        }));
        all.sort_by(|a, b| a.keys.cmp(&b.keys));
        all
    }

    /// Your bindings NeoDesk has taken away or replaced (Reset gives them back).
    #[must_use]
    pub fn changed(&self) -> Vec<String> {
        let unbinds = self.mine().1;
        self.yours().into_iter().map(|s| s.keys).filter(|k| unbinds.contains(k)).collect()
    }

    fn set_shortcuts(&self, binds: Vec<Bind>, unbinds: &[String]) -> Res<()> {
        self.store.borrow_mut().set_shortcuts(binds, unbinds).map_err(failed)
    }

    /// Bind `keys` to run `command` (`replacing`: the binding being edited, whose keys may change).
    ///
    /// # Errors
    /// Not a key combination, not a one-line command, or the shortcuts could not be saved.
    pub fn set_shortcut(&self, keys: &str, command: &str, replacing: Option<&str>) -> Res<()> {
        let keys = check_keys(keys)?;
        if pyrepr::strip(command).is_empty() || command.contains('\n') {
            return Err(SettingError::new("the command is one line"));
        }
        let (binds, mut unbinds) = self.mine();
        let yours: Vec<String> = self.yours().into_iter().map(|s| s.keys).collect();
        let old = match replacing.filter(|r| !r.is_empty()) {
            Some(replacing) => Some(check_keys(replacing)?),
            None => None,
        };
        let mut binds: Vec<Bind> =
            binds.into_iter().filter(|b| b.keys != keys && Some(&b.keys) != old.as_ref()).collect();
        for taken in [Some(&keys), old.as_ref()].into_iter().flatten() {
            if yours.contains(taken) {
                unbinds.push(taken.clone());
            }
        }
        binds.push(Bind { keys: keys.clone(), command: pyrepr::strip(command).to_owned(), release: false });
        self.set_shortcuts(binds, &unbinds)
    }

    /// Stop a binding (yours is taken away; NeoDesk's is deleted).
    ///
    /// # Errors
    /// The shortcuts could not be saved.
    pub fn remove_shortcut(&self, keys: &str) -> Res<String> {
        let (binds, mut unbinds) = self.mine();
        if self.yours().iter().any(|s| s.keys == keys) {
            unbinds.push(keys.to_owned());
        }
        self.set_shortcuts(binds.into_iter().filter(|b| b.keys != keys).collect(), &unbinds)?;
        Ok(format!("{keys} removed"))
    }

    /// Give back your own binding for `keys`.
    ///
    /// # Errors
    /// The shortcuts could not be saved.
    pub fn reset_shortcut(&self, keys: &str) -> Res<String> {
        let (binds, unbinds) = self.mine();
        let unbinds: Vec<String> = unbinds.into_iter().filter(|k| k != keys).collect();
        self.set_shortcuts(binds.into_iter().filter(|b| b.keys != keys).collect(), &unbinds)?;
        Ok(format!("{keys} is back as you wrote it"))
    }
}
