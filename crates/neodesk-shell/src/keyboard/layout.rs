//! On-screen keyboard layout rows, evdev scancodes, and sticky Shift/Caps/Ctrl/Alt state machine.

/// XKB modifier mask for Shift.
pub const MOD_SHIFT: u32 = 1;
/// XKB modifier mask for Control.
pub const MOD_CTRL: u32 = 4;
/// XKB modifier mask for Alt (Mod1).
pub const MOD_ALT: u32 = 8;

/// Active keyboard layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layer {
    /// QWERTY letters.
    #[default]
    Letters,
    /// Digits and punctuation symbols.
    Symbols,
}

/// Shift state supporting one-shot Shift and double-tap Caps Lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShiftMode {
    /// Lowercase.
    #[default]
    Off,
    /// Uppercase for the next key only.
    Once,
    /// Uppercase until Shift is tapped again.
    Locked,
}

/// Logical key cap in a keyboard row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySpec {
    /// Regular character key (`evdev` code, needs Shift on US layout, visible label, accessible name).
    Char {
        /// Linux evdev keycode.
        code: u32,
        /// Whether US layout requires Shift for this symbol.
        shifted: bool,
        /// Visible label when unshifted (letters auto-uppercase when Shift/Caps is active).
        label: &'static str,
        /// Accessible label.
        accessible: &'static str,
    },
    /// Non-character special key (Backspace, Enter, Space, Arrows, Tab, Esc).
    Special {
        /// Linux evdev keycode.
        code: u32,
        /// Visible label.
        label: &'static str,
        /// Accessible label.
        accessible: &'static str,
        /// Relative horizontal weight (10 = normal key, 15 = 1.5x, 45 = spacebar).
        weight: u8,
    },
    /// Toggle Shift / Caps Lock.
    Shift,
    /// Toggle Letters / Symbols layer.
    ToggleSymbols,
    /// Sticky Control modifier.
    Ctrl,
    /// Sticky Alt modifier.
    Alt,
    /// Dismiss the on-screen keyboard.
    Hide,
}

/// Output event emitted by [`KeyboardState::press`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// Emit a virtual key tap (`evdev` keycode + active XKB modifier mask).
    Send {
        /// Linux evdev keycode.
        code: u32,
        /// Combined XKB modifier bitmask (`MOD_SHIFT | MOD_CTRL | MOD_ALT`).
        modifiers: u32,
    },
    /// Re-render key caps (layer or modifier state changed).
    Refresh,
    /// Close the on-screen keyboard surface.
    Hide,
}

const fn ch(code: u32, label: &'static str, accessible: &'static str) -> KeySpec {
    KeySpec::Char { code, shifted: false, label, accessible }
}

const fn sym(code: u32, shifted: bool, label: &'static str, accessible: &'static str) -> KeySpec {
    KeySpec::Char { code, shifted, label, accessible }
}

const fn sp(code: u32, label: &'static str, accessible: &'static str, weight: u8) -> KeySpec {
    KeySpec::Special { code, label, accessible, weight }
}

/// QWERTY letter rows.
pub const LETTER_ROWS: [&[KeySpec]; 4] = [
    &[
        ch(16, "q", "Key q"),
        ch(17, "w", "Key w"),
        ch(18, "e", "Key e"),
        ch(19, "r", "Key r"),
        ch(20, "t", "Key t"),
        ch(21, "y", "Key y"),
        ch(22, "u", "Key u"),
        ch(23, "i", "Key i"),
        ch(24, "o", "Key o"),
        ch(25, "p", "Key p"),
        sp(14, "⌫", "Backspace", 15),
    ],
    &[
        ch(30, "a", "Key a"),
        ch(31, "s", "Key s"),
        ch(32, "d", "Key d"),
        ch(33, "f", "Key f"),
        ch(34, "g", "Key g"),
        ch(35, "h", "Key h"),
        ch(36, "j", "Key j"),
        ch(37, "k", "Key k"),
        ch(38, "l", "Key l"),
        sp(28, "↵", "Return", 18),
    ],
    &[
        KeySpec::Shift,
        ch(44, "z", "Key z"),
        ch(45, "x", "Key x"),
        ch(46, "c", "Key c"),
        ch(47, "v", "Key v"),
        ch(48, "b", "Key b"),
        ch(49, "n", "Key n"),
        ch(50, "m", "Key m"),
        ch(51, ",", "Comma"),
        ch(52, ".", "Period"),
        KeySpec::Shift,
    ],
    &[
        KeySpec::ToggleSymbols,
        KeySpec::Ctrl,
        KeySpec::Alt,
        sp(57, "Space", "Space", 42),
        sp(105, "←", "Left arrow", 10),
        sp(103, "↑", "Up arrow", 10),
        sp(108, "↓", "Down arrow", 10),
        sp(106, "→", "Right arrow", 10),
        KeySpec::Hide,
    ],
];

/// Digits & symbols rows.
pub const SYMBOL_ROWS: [&[KeySpec]; 4] = [
    &[
        sym(2, false, "1", "Digit 1"),
        sym(3, false, "2", "Digit 2"),
        sym(4, false, "3", "Digit 3"),
        sym(5, false, "4", "Digit 4"),
        sym(6, false, "5", "Digit 5"),
        sym(7, false, "6", "Digit 6"),
        sym(8, false, "7", "Digit 7"),
        sym(9, false, "8", "Digit 8"),
        sym(10, false, "9", "Digit 9"),
        sym(11, false, "0", "Digit 0"),
        sp(14, "⌫", "Backspace", 15),
    ],
    &[
        sym(3, true, "@", "At sign"),
        sym(4, true, "#", "Hash"),
        sym(5, true, "$", "Dollar"),
        sym(6, true, "%", "Percent"),
        sym(8, true, "&", "Ampersand"),
        sym(9, true, "*", "Asterisk"),
        sym(12, false, "-", "Hyphen"),
        sym(13, false, "=", "Equals"),
        sym(10, true, "(", "Left parenthesis"),
        sym(11, true, ")", "Right parenthesis"),
        sp(28, "↵", "Return", 18),
    ],
    &[
        sp(1, "Esc", "Escape", 13),
        sym(2, true, "!", "Exclamation mark"),
        sym(53, true, "?", "Question mark"),
        sym(53, false, "/", "Slash"),
        sym(39, true, ":", "Colon"),
        sym(39, false, ";", "Semicolon"),
        sym(40, false, "'", "Apostrophe"),
        sym(40, true, "\"", "Quote"),
        sym(12, true, "_", "Underscore"),
        sym(13, true, "+", "Plus"),
        sp(15, "Tab", "Tab", 13),
    ],
    &[
        KeySpec::ToggleSymbols,
        KeySpec::Ctrl,
        KeySpec::Alt,
        sp(57, "Space", "Space", 42),
        sp(105, "←", "Left arrow", 10),
        sp(103, "↑", "Up arrow", 10),
        sp(108, "↓", "Down arrow", 10),
        sp(106, "→", "Right arrow", 10),
        KeySpec::Hide,
    ],
];

/// Stateful on-screen keyboard controller.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeyboardState {
    /// Active key layer (`Letters` or `Symbols`).
    pub layer: Layer,
    /// Current Shift / Caps Lock mode.
    pub shift: ShiftMode,
    /// Sticky Ctrl latch.
    pub ctrl: bool,
    /// Sticky Alt latch.
    pub alt: bool,
}

impl KeyboardState {
    /// Rows for the active layer.
    #[must_use]
    pub const fn rows(&self) -> [&'static [KeySpec]; 4] {
        match self.layer {
            Layer::Letters => LETTER_ROWS,
            Layer::Symbols => SYMBOL_ROWS,
        }
    }

    /// Display label for `spec` accounting for active Shift/Caps/Layer state.
    #[must_use]
    pub fn display_label(&self, spec: KeySpec) -> String {
        match spec {
            KeySpec::Char { label, .. } => {
                if self.layer == Layer::Letters && self.shift != ShiftMode::Off {
                    label.to_ascii_uppercase()
                } else {
                    label.to_owned()
                }
            }
            KeySpec::Special { label, .. } => label.to_owned(),
            KeySpec::Shift => match self.shift {
                ShiftMode::Off | ShiftMode::Once => "⇧".to_owned(),
                ShiftMode::Locked => "⇪".to_owned(),
            },
            KeySpec::ToggleSymbols => match self.layer {
                Layer::Letters => "?123".to_owned(),
                Layer::Symbols => "ABC".to_owned(),
            },
            KeySpec::Ctrl => "Ctrl".to_owned(),
            KeySpec::Alt => "Alt".to_owned(),
            KeySpec::Hide => "✕".to_owned(),
        }
    }

    /// Accessible name for `spec`.
    #[must_use]
    pub const fn accessible_name(&self, spec: KeySpec) -> &'static str {
        match spec {
            KeySpec::Char { accessible, .. } | KeySpec::Special { accessible, .. } => accessible,
            KeySpec::Shift => match self.shift {
                ShiftMode::Locked => "Caps Lock",
                ShiftMode::Off | ShiftMode::Once => "Shift",
            },
            KeySpec::ToggleSymbols => match self.layer {
                Layer::Letters => "Symbols",
                Layer::Symbols => "Letters",
            },
            KeySpec::Ctrl => "Control",
            KeySpec::Alt => "Alt",
            KeySpec::Hide => "Hide keyboard",
        }
    }

    /// Process a tap on `spec`, updating sticky modifiers/layers and returning the resulting [`KeyAction`].
    pub fn press(&mut self, spec: KeySpec) -> KeyAction {
        match spec {
            KeySpec::Shift => {
                self.shift = match self.shift {
                    ShiftMode::Off => ShiftMode::Once,
                    ShiftMode::Once => ShiftMode::Locked,
                    ShiftMode::Locked => ShiftMode::Off,
                };
                KeyAction::Refresh
            }
            KeySpec::ToggleSymbols => {
                self.layer = match self.layer {
                    Layer::Letters => Layer::Symbols,
                    Layer::Symbols => Layer::Letters,
                };
                if self.shift == ShiftMode::Once {
                    self.shift = ShiftMode::Off;
                }
                KeyAction::Refresh
            }
            KeySpec::Ctrl => {
                self.ctrl = !self.ctrl;
                KeyAction::Refresh
            }
            KeySpec::Alt => {
                self.alt = !self.alt;
                KeyAction::Refresh
            }
            KeySpec::Hide => KeyAction::Hide,
            KeySpec::Char { code, shifted, .. } => {
                let mut mods = self.sticky_mods();
                if shifted || (self.layer == Layer::Letters && self.shift != ShiftMode::Off) {
                    mods |= MOD_SHIFT;
                }
                self.consume_one_shots();
                KeyAction::Send { code, modifiers: mods }
            }
            KeySpec::Special { code, .. } => {
                let mut mods = self.sticky_mods();
                if self.shift != ShiftMode::Off {
                    mods |= MOD_SHIFT;
                }
                self.consume_one_shots();
                KeyAction::Send { code, modifiers: mods }
            }
        }
    }

    const fn sticky_mods(&self) -> u32 {
        let mut mods = 0;
        if self.ctrl {
            mods |= MOD_CTRL;
        }
        if self.alt {
            mods |= MOD_ALT;
        }
        mods
    }

    fn consume_one_shots(&mut self) {
        if self.shift == ShiftMode::Once {
            self.shift = ShiftMode::Off;
        }
        self.ctrl = false;
        self.alt = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_one_shot_and_caps_lock_behave_cleanly() {
        let mut kb = KeyboardState::default();
        assert_eq!(kb.press(KeySpec::Shift), KeyAction::Refresh);
        assert_eq!(kb.shift, ShiftMode::Once);
        assert_eq!(kb.display_label(ch(30, "a", "Key a")), "A");
        assert_eq!(kb.press(ch(30, "a", "Key a")), KeyAction::Send { code: 30, modifiers: MOD_SHIFT });
        assert_eq!(kb.shift, ShiftMode::Off, "one-shot shift clears after a character");
        assert_eq!(kb.press(ch(30, "a", "Key a")), KeyAction::Send { code: 30, modifiers: 0 });

        // Double tap locks Caps.
        kb.press(KeySpec::Shift);
        kb.press(KeySpec::Shift);
        assert_eq!(kb.shift, ShiftMode::Locked);
        assert_eq!(kb.press(ch(30, "a", "Key a")), KeyAction::Send { code: 30, modifiers: MOD_SHIFT });
        assert_eq!(kb.shift, ShiftMode::Locked, "caps lock stays active");
    }

    #[test]
    fn sticky_modifiers_latch_and_release_after_key() {
        let mut kb = KeyboardState::default();
        assert_eq!(kb.press(KeySpec::Ctrl), KeyAction::Refresh);
        assert!(kb.ctrl);
        assert_eq!(kb.press(ch(46, "c", "Key c")), KeyAction::Send { code: 46, modifiers: MOD_CTRL });
        assert!(!kb.ctrl, "sticky Ctrl clears after emitting Ctrl+C");

        assert_eq!(kb.press(KeySpec::ToggleSymbols), KeyAction::Refresh);
        assert_eq!(kb.layer, Layer::Symbols);
        assert_eq!(kb.press(sym(3, true, "@", "At sign")), KeyAction::Send { code: 3, modifiers: MOD_SHIFT });
    }
}
