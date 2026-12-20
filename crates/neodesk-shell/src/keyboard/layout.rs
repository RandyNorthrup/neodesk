// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! On-screen keyboard 5-row layouts (Letters, Symbols + Numpad, Fn + Quick Edit), evdev scancodes,
//! and sticky Shift/Caps/Ctrl/Alt/Super state machine.

/// XKB modifier mask for Shift.
pub const MOD_SHIFT: u32 = 1;
/// XKB modifier mask for Control.
pub const MOD_CTRL: u32 = 4;
/// XKB modifier mask for Alt (`Mod1`).
pub const MOD_ALT: u32 = 8;
/// XKB modifier mask for Super (`Mod4`).
pub const MOD_SUPER: u32 = 64;

/// Total grid weight units per landscape keyboard row (all rows sum to this exact value so keys align cleanly).
pub const ROW_UNITS: i32 = 150;
/// Total grid weight units per portrait/compact keyboard row (10 ergonomic columns).
pub const PORTRAIT_ROW_UNITS: i32 = 100;

/// Responsive structural layout chosen from the keyboard window's live dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardFormFactor {
    /// Wide desktop 5-row QWERTY (`14` keys/row, [`ROW_UNITS`]).
    #[default]
    Landscape,
    /// Compact 5-row 10-column QWERTY ([`PORTRAIT_ROW_UNITS`]) for narrow windows.
    Portrait,
    /// Tall 6-row 10-column QWERTY + desktop modifier/arrow utility row ([`PORTRAIT_ROW_UNITS`]) for portrait screens
    /// and Left/Right side-tiled splits.
    PortraitTall,
}

impl KeyboardFormFactor {
    /// Minimum window width (logical px) required for the wide 14-column landscape layout.
    pub const LANDSCAPE_MIN_WIDTH: i32 = 760;
    /// Minimum window height (logical px) required to include the 6th desktop utility row in portrait mode.
    pub const PORTRAIT_TALL_MIN_HEIGHT: i32 = 440;

    /// Choose the optimal structural layout for a keyboard surface of logical dimensions `(width, height)`.
    #[must_use]
    pub const fn for_dimensions(width: i32, height: i32) -> Self {
        if width <= 0 || height <= 0 {
            return Self::Landscape;
        }
        if width >= Self::LANDSCAPE_MIN_WIDTH && width >= height {
            Self::Landscape
        } else if height >= Self::PORTRAIT_TALL_MIN_HEIGHT {
            Self::PortraitTall
        } else {
            Self::Portrait
        }
    }

    /// Whether this form factor uses the 10-column portrait key grid.
    #[must_use]
    pub const fn is_portrait(self) -> bool {
        !matches!(self, Self::Landscape)
    }
}

/// Visual spacing and typography density adapted to live keyboard window dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardDensity {
    /// Narrow or short windows (`width < 700` or `height < 270`).
    Compact,
    /// Standard desktop keyboard dimensions.
    #[default]
    Regular,
    /// Large landscape keyboards (`width >= 1100` and `height >= 360`).
    Spacious,
}

impl KeyboardDensity {
    /// Choose the typography/spacing density class for logical window dimensions `(width, height)`.
    #[must_use]
    pub const fn for_dimensions(width: i32, height: i32) -> Self {
        if width <= 0 || height <= 0 {
            return Self::Regular;
        }
        if width < 700 || height < 270 {
            Self::Compact
        } else if width >= 1100 && height >= 360 {
            Self::Spacious
        } else {
            Self::Regular
        }
    }
}

/// Active alphabetic keyboard layout (physical US evdev keycodes matched per key so tapping any character types
/// that exact character on the standard US virtual keyboard keymap).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlphaLayout {
    /// Standard US QWERTY layout.
    #[default]
    Qwerty,
    /// French AZERTY layout.
    Azerty,
    /// German / Central European QWERTZ layout.
    Qwertz,
    /// Dvorak Simplified Keyboard layout.
    Dvorak,
    /// Colemak ergonomic layout.
    Colemak,
}

impl AlphaLayout {
    /// All supported layouts in picker display order.
    pub const ALL: [Self; 5] = [Self::Qwerty, Self::Azerty, Self::Qwertz, Self::Dvorak, Self::Colemak];

    /// Short display label shown in the OSK layout picker.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Qwerty => "QWERTY",
            Self::Azerty => "AZERTY",
            Self::Qwertz => "QWERTZ",
            Self::Dvorak => "Dvorak",
            Self::Colemak => "Colemak",
        }
    }

    /// Stable lowercase identifier persisted in `keyboard.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Qwerty => "qwerty",
            Self::Azerty => "azerty",
            Self::Qwertz => "qwertz",
            Self::Dvorak => "dvorak",
            Self::Colemak => "colemak",
        }
    }

    /// Parse a persisted layout name (case-insensitive).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "qwerty" => Some(Self::Qwerty),
            "azerty" => Some(Self::Azerty),
            "qwertz" => Some(Self::Qwertz),
            "dvorak" => Some(Self::Dvorak),
            "colemak" => Some(Self::Colemak),
            _ => None,
        }
    }
}

/// Active keyboard layer on the front face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layer {
    /// Full QWERTY letters + top number row.
    #[default]
    Letters,
    /// Extended punctuation symbols + right-side numpad.
    Symbols,
    /// `F1–F12`, navigation (`Home`/`End`/`PgUp`/`PgDn`/`Ins`), media & one-tap desktop edit shortcuts.
    Function,
}

impl Layer {
    /// Short pill label shown in the grip bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Letters => "ABC",
            Self::Symbols => "?123",
            Self::Function => "Fn",
        }
    }
}

/// Shift state supporting one-shot Shift and locked Caps Lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShiftMode {
    /// Lowercase.
    #[default]
    Off,
    /// Shifted for the next key only.
    Once,
    /// Uppercase/locked until Shift or Caps Lock is tapped again.
    Locked,
}

/// Logical key cap in a keyboard row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySpec {
    /// Regular character key (`evdev` code, whether US layout needs Shift, primary & optional shifted legend).
    Char {
        /// Linux evdev keycode.
        code: u32,
        /// Whether US layout requires Shift for this key on its own (e.g. `@` on the Symbols layer).
        shifted: bool,
        /// Visible label when unshifted (letters auto-uppercase when Shift/Caps is active).
        label: &'static str,
        /// Optional shifted label shown on the Letters layer when Shift is active (e.g. `1` -> `!`, `,` -> `<`).
        shifted_label: Option<&'static str>,
        /// Accessible label.
        accessible: &'static str,
        /// Horizontal grid weight (out of [`ROW_UNITS`]).
        weight: u8,
    },
    /// Non-character special key (Backspace, Enter, Space, Arrows, Tab, Esc, F1–F12, Nav, Media).
    Special {
        /// Linux evdev keycode.
        code: u32,
        /// Visible label.
        label: &'static str,
        /// Accessible label.
        accessible: &'static str,
        /// Horizontal grid weight (out of [`ROW_UNITS`]).
        weight: u8,
        /// Whether holding the key auto-repeats (Backspace, Space, Arrows, Del).
        repeatable: bool,
        /// Whether the key uses the primary theme accent (Return).
        accent: bool,
    },
    /// One-tap shortcut combo (e.g. Undo = `Ctrl+Z`, Copy = `Ctrl+C`, Paste = `Ctrl+V`).
    Combo {
        /// Linux evdev keycode.
        code: u32,
        /// Fixed XKB modifier bitmask emitted for this shortcut.
        modifiers: u32,
        /// Visible label.
        label: &'static str,
        /// Accessible label.
        accessible: &'static str,
        /// Horizontal grid weight (out of [`ROW_UNITS`]).
        weight: u8,
    },
    /// Toggle one-shot Shift / double-tap Caps Lock.
    Shift(u8),
    /// Dedicated Caps Lock toggle key.
    CapsLock(u8),
    /// Toggle Letters / Symbols layer.
    ToggleSymbols(u8),
    /// Toggle Function & Navigation layer.
    ToggleFunction(u8),
    /// Sticky Control modifier.
    Ctrl(u8),
    /// Sticky Super (`Mod4`) modifier.
    Super(u8),
    /// Sticky Alt (`Mod1`) modifier.
    Alt(u8),
    /// Flip the 3D card to reveal the Emoji & Symbol keyboard.
    FlipEmoji(u8),
    /// Dismiss the on-screen keyboard.
    Hide(u8),
}

impl KeySpec {
    /// Grid column span for this key cap (row sums equal [`ROW_UNITS`]).
    #[must_use]
    pub const fn weight(self) -> i32 {
        match self {
            Self::Char { weight, .. }
            | Self::Special { weight, .. }
            | Self::Combo { weight, .. }
            | Self::Shift(weight)
            | Self::CapsLock(weight)
            | Self::ToggleSymbols(weight)
            | Self::ToggleFunction(weight)
            | Self::Ctrl(weight)
            | Self::Super(weight)
            | Self::Alt(weight)
            | Self::FlipEmoji(weight)
            | Self::Hide(weight) => weight as i32,
        }
    }

    /// Whether press-and-hold should auto-repeat this key.
    #[must_use]
    pub const fn repeatable(self) -> bool {
        match self {
            Self::Char { .. } => true,
            Self::Special { repeatable, .. } => repeatable,
            _ => false,
        }
    }

    /// Whether this key renders as a secondary modifier/chrome cap.
    #[must_use]
    pub const fn is_modifier_style(self) -> bool {
        matches!(
            self,
            Self::Shift(_)
                | Self::CapsLock(_)
                | Self::ToggleSymbols(_)
                | Self::ToggleFunction(_)
                | Self::Ctrl(_)
                | Self::Super(_)
                | Self::Alt(_)
                | Self::FlipEmoji(_)
                | Self::Hide(_)
                | Self::Combo { .. }
        ) || matches!(self, Self::Special { accent: false, code, .. } if code != 57)
    }

    /// Whether this key renders in the primary theme accent color (`Return`).
    #[must_use]
    pub const fn is_accent_style(self) -> bool {
        matches!(self, Self::Special { accent: true, .. })
    }

    /// Primary Linux evdev scancode represented by this key cap, used to highlight physical key presses live.
    #[must_use]
    pub const fn evdev_code(self) -> Option<u32> {
        match self {
            Self::Char { code, .. } | Self::Special { code, .. } => Some(code),
            Self::Shift(_) => Some(42),
            Self::CapsLock(_) => Some(58),
            Self::Ctrl(_) => Some(29),
            Self::Super(_) => Some(125),
            Self::Alt(_) => Some(56),
            Self::Combo { .. }
            | Self::ToggleSymbols(_)
            | Self::ToggleFunction(_)
            | Self::FlipEmoji(_)
            | Self::Hide(_) => None,
        }
    }
}

/// Output event emitted by [`KeyboardState::press`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// Emit a virtual key tap (`evdev` keycode + active XKB modifier mask).
    Send {
        /// Linux evdev keycode.
        code: u32,
        /// Combined XKB modifier bitmask (`MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_SUPER`).
        modifiers: u32,
    },
    /// Re-render key caps (layer or modifier state changed).
    Refresh,
    /// Flip the 3D card between the keyboard face and the emoji face.
    FlipEmoji,
    /// Close the on-screen keyboard surface.
    Hide,
}

const fn letter(code: u32, label: &'static str, accessible: &'static str) -> KeySpec {
    KeySpec::Char { code, shifted: false, label, shifted_label: None, accessible, weight: 10 }
}

const fn dual(
    code: u32,
    label: &'static str,
    shifted_label: &'static str,
    accessible: &'static str,
    weight: u8,
) -> KeySpec {
    KeySpec::Char { code, shifted: false, label, shifted_label: Some(shifted_label), accessible, weight }
}

const fn sym(code: u32, shifted: bool, label: &'static str, accessible: &'static str, weight: u8) -> KeySpec {
    KeySpec::Char { code, shifted, label, shifted_label: None, accessible, weight }
}

const fn sp(code: u32, label: &'static str, accessible: &'static str, weight: u8, repeatable: bool) -> KeySpec {
    KeySpec::Special { code, label, accessible, weight, repeatable, accent: false }
}

const fn enter(weight: u8) -> KeySpec {
    KeySpec::Special { code: 28, label: "↵", accessible: "Return", weight, repeatable: false, accent: true }
}

const fn combo(code: u32, modifiers: u32, label: &'static str, accessible: &'static str, weight: u8) -> KeySpec {
    KeySpec::Combo { code, modifiers, label, accessible, weight }
}

const BOTTOM_LETTERS: &[KeySpec] = &[
    KeySpec::ToggleSymbols(14),
    KeySpec::ToggleFunction(10),
    KeySpec::Ctrl(12),
    KeySpec::Super(12),
    KeySpec::Alt(11),
    KeySpec::FlipEmoji(11),
    sp(57, "Space", "Space", 34, true),
    sp(105, "←", "Left arrow", 9, true),
    sp(103, "↑", "Up arrow", 9, true),
    sp(108, "↓", "Down arrow", 9, true),
    sp(106, "→", "Right arrow", 9, true),
    sp(111, "Del", "Delete", 10, true),
];

/// Full desktop 5-row QWERTY + number row layout (each row sums to [`ROW_UNITS`]).
pub const LETTER_ROWS: [&[KeySpec]; 5] = [
    &[
        sp(1, "Esc", "Escape", 10, false),
        dual(2, "1", "!", "Digit 1", 10),
        dual(3, "2", "@", "Digit 2", 10),
        dual(4, "3", "#", "Digit 3", 10),
        dual(5, "4", "$", "Digit 4", 10),
        dual(6, "5", "%", "Digit 5", 10),
        dual(7, "6", "^", "Digit 6", 10),
        dual(8, "7", "&", "Digit 7", 10),
        dual(9, "8", "*", "Digit 8", 10),
        dual(10, "9", "(", "Digit 9", 10),
        dual(11, "0", ")", "Digit 0", 10),
        dual(12, "-", "_", "Hyphen", 10),
        dual(13, "=", "+", "Equals", 10),
        sp(14, "⌫", "Backspace", 20, true),
    ],
    &[
        sp(15, "Tab", "Tab", 15, false),
        letter(16, "q", "Key q"),
        letter(17, "w", "Key w"),
        letter(18, "e", "Key e"),
        letter(19, "r", "Key r"),
        letter(20, "t", "Key t"),
        letter(21, "y", "Key y"),
        letter(22, "u", "Key u"),
        letter(23, "i", "Key i"),
        letter(24, "o", "Key o"),
        letter(25, "p", "Key p"),
        dual(26, "[", "{", "Left bracket", 11),
        dual(27, "]", "}", "Right bracket", 11),
        dual(43, "\\", "|", "Backslash", 13),
    ],
    &[
        KeySpec::CapsLock(18),
        letter(30, "a", "Key a"),
        letter(31, "s", "Key s"),
        letter(32, "d", "Key d"),
        letter(33, "f", "Key f"),
        letter(34, "g", "Key g"),
        letter(35, "h", "Key h"),
        letter(36, "j", "Key j"),
        letter(37, "k", "Key k"),
        letter(38, "l", "Key l"),
        dual(39, ";", ":", "Semicolon", 11),
        dual(40, "'", "\"", "Apostrophe", 11),
        enter(20),
    ],
    &[
        KeySpec::Shift(23),
        letter(44, "z", "Key z"),
        letter(45, "x", "Key x"),
        letter(46, "c", "Key c"),
        letter(47, "v", "Key v"),
        letter(48, "b", "Key b"),
        letter(49, "n", "Key n"),
        letter(50, "m", "Key m"),
        dual(51, ",", "<", "Comma", 11),
        dual(52, ".", ">", "Period", 11),
        dual(53, "/", "?", "Slash", 11),
        KeySpec::Shift(24),
    ],
    BOTTOM_LETTERS,
];

/// Full desktop 5-row AZERTY + number row layout (each row sums to [`ROW_UNITS`]).
pub const AZERTY_LETTER_ROWS: [&[KeySpec]; 5] = [
    LETTER_ROWS[0],
    &[
        sp(15, "Tab", "Tab", 15, false),
        letter(30, "a", "Key a"),
        letter(44, "z", "Key z"),
        letter(18, "e", "Key e"),
        letter(19, "r", "Key r"),
        letter(20, "t", "Key t"),
        letter(21, "y", "Key y"),
        letter(22, "u", "Key u"),
        letter(23, "i", "Key i"),
        letter(24, "o", "Key o"),
        letter(25, "p", "Key p"),
        dual(26, "[", "{", "Left bracket", 11),
        dual(27, "]", "}", "Right bracket", 11),
        dual(43, "\\", "|", "Backslash", 13),
    ],
    &[
        KeySpec::CapsLock(18),
        letter(16, "q", "Key q"),
        letter(31, "s", "Key s"),
        letter(32, "d", "Key d"),
        letter(33, "f", "Key f"),
        letter(34, "g", "Key g"),
        letter(35, "h", "Key h"),
        letter(36, "j", "Key j"),
        letter(37, "k", "Key k"),
        letter(38, "l", "Key l"),
        letter(50, "m", "Key m"),
        dual(40, "'", "\"", "Apostrophe", 12),
        enter(20),
    ],
    &[
        KeySpec::Shift(23),
        letter(17, "w", "Key w"),
        letter(45, "x", "Key x"),
        letter(46, "c", "Key c"),
        letter(47, "v", "Key v"),
        letter(48, "b", "Key b"),
        letter(49, "n", "Key n"),
        dual(51, ",", "<", "Comma", 11),
        dual(39, ";", ":", "Semicolon", 11),
        dual(52, ".", ">", "Period", 11),
        dual(53, "/", "?", "Slash", 10),
        KeySpec::Shift(24),
    ],
    BOTTOM_LETTERS,
];

/// Full desktop 5-row QWERTZ + number row layout (each row sums to [`ROW_UNITS`]).
pub const QWERTZ_LETTER_ROWS: [&[KeySpec]; 5] = [
    LETTER_ROWS[0],
    &[
        sp(15, "Tab", "Tab", 15, false),
        letter(16, "q", "Key q"),
        letter(17, "w", "Key w"),
        letter(18, "e", "Key e"),
        letter(19, "r", "Key r"),
        letter(20, "t", "Key t"),
        letter(44, "z", "Key z"),
        letter(22, "u", "Key u"),
        letter(23, "i", "Key i"),
        letter(24, "o", "Key o"),
        letter(25, "p", "Key p"),
        dual(26, "[", "{", "Left bracket", 11),
        dual(27, "]", "}", "Right bracket", 11),
        dual(43, "\\", "|", "Backslash", 13),
    ],
    LETTER_ROWS[2],
    &[
        KeySpec::Shift(23),
        letter(21, "y", "Key y"),
        letter(45, "x", "Key x"),
        letter(46, "c", "Key c"),
        letter(47, "v", "Key v"),
        letter(48, "b", "Key b"),
        letter(49, "n", "Key n"),
        letter(50, "m", "Key m"),
        dual(51, ",", "<", "Comma", 11),
        dual(52, ".", ">", "Period", 11),
        dual(53, "/", "?", "Slash", 11),
        KeySpec::Shift(24),
    ],
    BOTTOM_LETTERS,
];

/// Full desktop 5-row Dvorak Simplified Keyboard layout (each row sums to [`ROW_UNITS`]).
pub const DVORAK_LETTER_ROWS: [&[KeySpec]; 5] = [
    LETTER_ROWS[0],
    &[
        sp(15, "Tab", "Tab", 15, false),
        dual(40, "'", "\"", "Apostrophe", 10),
        dual(51, ",", "<", "Comma", 10),
        dual(52, ".", ">", "Period", 10),
        letter(25, "p", "Key p"),
        letter(21, "y", "Key y"),
        letter(33, "f", "Key f"),
        letter(34, "g", "Key g"),
        letter(46, "c", "Key c"),
        letter(19, "r", "Key r"),
        letter(38, "l", "Key l"),
        dual(53, "/", "?", "Slash", 11),
        dual(13, "=", "+", "Equals", 11),
        dual(43, "\\", "|", "Backslash", 13),
    ],
    &[
        KeySpec::CapsLock(18),
        letter(30, "a", "Key a"),
        letter(24, "o", "Key o"),
        letter(18, "e", "Key e"),
        letter(22, "u", "Key u"),
        letter(23, "i", "Key i"),
        letter(32, "d", "Key d"),
        letter(35, "h", "Key h"),
        letter(20, "t", "Key t"),
        letter(49, "n", "Key n"),
        letter(31, "s", "Key s"),
        dual(12, "-", "_", "Hyphen", 12),
        enter(20),
    ],
    &[
        KeySpec::Shift(23),
        dual(39, ";", ":", "Semicolon", 11),
        letter(16, "q", "Key q"),
        letter(36, "j", "Key j"),
        letter(37, "k", "Key k"),
        letter(45, "x", "Key x"),
        letter(48, "b", "Key b"),
        letter(50, "m", "Key m"),
        letter(17, "w", "Key w"),
        letter(47, "v", "Key v"),
        letter(44, "z", "Key z"),
        KeySpec::Shift(26),
    ],
    BOTTOM_LETTERS,
];

/// Full desktop 5-row Colemak ergonomic layout (each row sums to [`ROW_UNITS`]).
pub const COLEMAK_LETTER_ROWS: [&[KeySpec]; 5] = [
    LETTER_ROWS[0],
    &[
        sp(15, "Tab", "Tab", 15, false),
        letter(16, "q", "Key q"),
        letter(17, "w", "Key w"),
        letter(33, "f", "Key f"),
        letter(25, "p", "Key p"),
        letter(34, "g", "Key g"),
        letter(36, "j", "Key j"),
        letter(38, "l", "Key l"),
        letter(22, "u", "Key u"),
        letter(21, "y", "Key y"),
        dual(39, ";", ":", "Semicolon", 10),
        dual(26, "[", "{", "Left bracket", 11),
        dual(27, "]", "}", "Right bracket", 11),
        dual(43, "\\", "|", "Backslash", 13),
    ],
    &[
        KeySpec::CapsLock(18),
        letter(30, "a", "Key a"),
        letter(19, "r", "Key r"),
        letter(31, "s", "Key s"),
        letter(20, "t", "Key t"),
        letter(32, "d", "Key d"),
        letter(35, "h", "Key h"),
        letter(49, "n", "Key n"),
        letter(18, "e", "Key e"),
        letter(23, "i", "Key i"),
        letter(24, "o", "Key o"),
        dual(40, "'", "\"", "Apostrophe", 12),
        enter(20),
    ],
    &[
        KeySpec::Shift(23),
        letter(44, "z", "Key z"),
        letter(45, "x", "Key x"),
        letter(46, "c", "Key c"),
        letter(47, "v", "Key v"),
        letter(48, "b", "Key b"),
        letter(37, "k", "Key k"),
        letter(50, "m", "Key m"),
        dual(51, ",", "<", "Comma", 11),
        dual(52, ".", ">", "Period", 11),
        dual(53, "/", "?", "Slash", 11),
        KeySpec::Shift(24),
    ],
    BOTTOM_LETTERS,
];

/// Extended punctuation symbols + calculator-style right-side numpad (each row sums to [`ROW_UNITS`]).
pub const SYMBOL_ROWS: [&[KeySpec]; 5] = [
    &[
        sym(41, true, "~", "Tilde", 10),
        sym(2, true, "!", "Exclamation mark", 10),
        sym(3, true, "@", "At sign", 10),
        sym(4, true, "#", "Hash", 10),
        sym(5, true, "$", "Dollar", 10),
        sym(6, true, "%", "Percent", 10),
        sym(7, true, "^", "Caret", 10),
        sym(8, true, "&", "Ampersand", 10),
        sym(9, true, "*", "Asterisk", 10),
        sym(10, true, "(", "Left parenthesis", 10),
        sym(11, true, ")", "Right parenthesis", 10),
        sym(8, false, "7", "Numpad 7", 10),
        sym(9, false, "8", "Numpad 8", 10),
        sym(10, false, "9", "Numpad 9", 10),
        sp(14, "⌫", "Backspace", 10, true),
    ],
    &[
        sym(41, false, "`", "Grave accent", 10),
        sym(12, true, "_", "Underscore", 10),
        sym(13, true, "+", "Plus", 10),
        sym(26, true, "{", "Left brace", 10),
        sym(27, true, "}", "Right brace", 10),
        sym(43, true, "|", "Vertical bar", 10),
        sym(39, true, ":", "Colon", 10),
        sym(40, true, "\"", "Double quote", 10),
        sym(51, true, "<", "Less than", 10),
        sym(52, true, ">", "Greater than", 10),
        sym(53, true, "?", "Question mark", 10),
        sym(5, false, "4", "Numpad 4", 10),
        sym(6, false, "5", "Numpad 5", 10),
        sym(7, false, "6", "Numpad 6", 10),
        sym(12, false, "-", "Hyphen", 10),
    ],
    &[
        sp(15, "Tab", "Tab", 14, false),
        sym(13, false, "=", "Equals", 10),
        sym(26, false, "[", "Left bracket", 10),
        sym(27, false, "]", "Right bracket", 10),
        sym(43, false, "\\", "Backslash", 10),
        sym(39, false, ";", "Semicolon", 10),
        sym(40, false, "'", "Apostrophe", 10),
        sym(51, false, ",", "Comma", 10),
        sym(52, false, ".", "Period", 10),
        sym(53, false, "/", "Slash", 10),
        sym(2, false, "1", "Numpad 1", 10),
        sym(3, false, "2", "Numpad 2", 10),
        sym(4, false, "3", "Numpad 3", 10),
        enter(16),
    ],
    &[
        sp(1, "Esc", "Escape", 14, false),
        sp(102, "Home", "Home", 14, false),
        sp(107, "End", "End", 14, false),
        sp(104, "PgUp", "Page Up", 14, true),
        sp(109, "PgDn", "Page Down", 14, true),
        sp(110, "Ins", "Insert", 12, false),
        combo(44, MOD_CTRL, "Undo", "Undo (Ctrl+Z)", 14),
        combo(46, MOD_CTRL, "Copy", "Copy (Ctrl+C)", 14),
        combo(47, MOD_CTRL, "Paste", "Paste (Ctrl+V)", 14),
        sym(11, false, "0", "Numpad 0", 16),
        sym(52, false, ".", "Decimal point", 10),
    ],
    BOTTOM_LETTERS,
];

/// Function keys (`F1–F12`), navigation, media, and quick desktop edit shortcuts (each row sums to [`ROW_UNITS`]).
pub const FUNCTION_ROWS: [&[KeySpec]; 5] = [
    &[
        sp(1, "Esc", "Escape", 10, false),
        sp(59, "F1", "Function 1", 10, false),
        sp(60, "F2", "Function 2", 10, false),
        sp(61, "F3", "Function 3", 10, false),
        sp(62, "F4", "Function 4", 10, false),
        sp(63, "F5", "Function 5", 10, false),
        sp(64, "F6", "Function 6", 10, false),
        sp(65, "F7", "Function 7", 10, false),
        sp(66, "F8", "Function 8", 10, false),
        sp(67, "F9", "Function 9", 10, false),
        sp(68, "F10", "Function 10", 10, false),
        sp(87, "F11", "Function 11", 10, false),
        sp(88, "F12", "Function 12", 10, false),
        sp(14, "⌫", "Backspace", 20, true),
    ],
    &[
        sp(110, "Ins", "Insert", 13, false),
        sp(102, "Home", "Home", 14, false),
        sp(104, "PgUp", "Page Up", 14, true),
        sp(99, "PrtSc", "Print Screen", 14, false),
        combo(44, MOD_CTRL, "Undo", "Undo (Ctrl+Z)", 15),
        combo(44, MOD_CTRL | MOD_SHIFT, "Redo", "Redo (Ctrl+Shift+Z)", 15),
        combo(45, MOD_CTRL, "Cut", "Cut (Ctrl+X)", 15),
        combo(46, MOD_CTRL, "Copy", "Copy (Ctrl+C)", 15),
        combo(47, MOD_CTRL, "Paste", "Paste (Ctrl+V)", 15),
        enter(20),
    ],
    &[
        sp(111, "Del", "Delete", 13, true),
        sp(107, "End", "End", 14, false),
        sp(109, "PgDn", "Page Down", 14, true),
        combo(30, MOD_CTRL, "All", "Select All (Ctrl+A)", 14),
        combo(33, MOD_CTRL, "Find", "Find (Ctrl+F)", 15),
        combo(31, MOD_CTRL, "Save", "Save (Ctrl+S)", 15),
        combo(20, MOD_CTRL, "New Tab", "New Tab (Ctrl+T)", 17),
        combo(17, MOD_CTRL, "Close", "Close Tab (Ctrl+W)", 15),
        sp(165, "⏮", "Previous track", 11, false),
        sp(164, "⏯", "Play or pause", 11, false),
        sp(163, "⏭", "Next track", 11, false),
    ],
    &[
        KeySpec::Shift(23),
        sp(114, "Vol −", "Volume down", 20, true),
        sp(113, "Mute", "Mute audio", 20, false),
        sp(115, "Vol +", "Volume up", 20, true),
        sp(224, "Bright −", "Brightness down", 22, true),
        sp(225, "Bright +", "Brightness up", 22, true),
        KeySpec::Shift(23),
    ],
    BOTTOM_LETTERS,
];

const PORTRAIT_BOTTOM: &[KeySpec] = &[
    KeySpec::ToggleSymbols(15),
    KeySpec::ToggleFunction(11),
    KeySpec::FlipEmoji(11),
    dual(51, ",", "<", "Comma", 9),
    sp(57, "Space", "Space", 30, true),
    dual(52, ".", ">", "Period", 9),
    enter(15),
];

const PORTRAIT_DESKTOP_UTILITY: &[KeySpec] = &[
    sp(1, "Esc", "Escape", 12, false),
    sp(15, "Tab", "Tab", 12, false),
    KeySpec::Ctrl(13),
    KeySpec::Super(14),
    KeySpec::Alt(13),
    sp(105, "←", "Left arrow", 9, true),
    sp(103, "↑", "Up arrow", 9, true),
    sp(108, "↓", "Down arrow", 9, true),
    sp(106, "→", "Right arrow", 9, true),
];

const PORTRAIT_DIGITS_ROW: &[KeySpec] = &[
    dual(2, "1", "!", "Digit 1", 10),
    dual(3, "2", "@", "Digit 2", 10),
    dual(4, "3", "#", "Digit 3", 10),
    dual(5, "4", "$", "Digit 4", 10),
    dual(6, "5", "%", "Digit 5", 10),
    dual(7, "6", "^", "Digit 6", 10),
    dual(8, "7", "&", "Digit 7", 10),
    dual(9, "8", "*", "Digit 8", 10),
    dual(10, "9", "(", "Digit 9", 10),
    dual(11, "0", ")", "Digit 0", 10),
];

const PORTRAIT_QWERTY_ROW: &[KeySpec] = &[
    letter(16, "q", "Key q"),
    letter(17, "w", "Key w"),
    letter(18, "e", "Key e"),
    letter(19, "r", "Key r"),
    letter(20, "t", "Key t"),
    letter(21, "y", "Key y"),
    letter(22, "u", "Key u"),
    letter(23, "i", "Key i"),
    letter(24, "o", "Key o"),
    letter(25, "p", "Key p"),
];

const PORTRAIT_HOME_ROW: &[KeySpec] = &[
    letter(30, "a", "Key a"),
    letter(31, "s", "Key s"),
    letter(32, "d", "Key d"),
    letter(33, "f", "Key f"),
    letter(34, "g", "Key g"),
    letter(35, "h", "Key h"),
    letter(36, "j", "Key j"),
    letter(37, "k", "Key k"),
    letter(38, "l", "Key l"),
    dual(40, "'", "\"", "Apostrophe", 10),
];

const PORTRAIT_LOWER_ROW: &[KeySpec] = &[
    KeySpec::Shift(15),
    letter(44, "z", "Key z"),
    letter(45, "x", "Key x"),
    letter(46, "c", "Key c"),
    letter(47, "v", "Key v"),
    letter(48, "b", "Key b"),
    letter(49, "n", "Key n"),
    letter(50, "m", "Key m"),
    sp(14, "⌫", "Backspace", 15, true),
];

/// Compact 5-row 10-column portrait QWERTY layout (each row sums to [`PORTRAIT_ROW_UNITS`]).
pub const PORTRAIT_LETTER_ROWS: [&[KeySpec]; 5] =
    [PORTRAIT_DIGITS_ROW, PORTRAIT_QWERTY_ROW, PORTRAIT_HOME_ROW, PORTRAIT_LOWER_ROW, PORTRAIT_BOTTOM];

/// Tall 6-row 10-column portrait QWERTY layout with desktop modifier/arrow utility row (each row sums to
/// [`PORTRAIT_ROW_UNITS`]).
pub const PORTRAIT_TALL_LETTER_ROWS: [&[KeySpec]; 6] = [
    PORTRAIT_DIGITS_ROW,
    PORTRAIT_QWERTY_ROW,
    PORTRAIT_HOME_ROW,
    PORTRAIT_LOWER_ROW,
    PORTRAIT_BOTTOM,
    PORTRAIT_DESKTOP_UTILITY,
];

const PORTRAIT_AZERTY_ROW_1: &[KeySpec] = &[
    letter(30, "a", "Key a"),
    letter(44, "z", "Key z"),
    letter(18, "e", "Key e"),
    letter(19, "r", "Key r"),
    letter(20, "t", "Key t"),
    letter(21, "y", "Key y"),
    letter(22, "u", "Key u"),
    letter(23, "i", "Key i"),
    letter(24, "o", "Key o"),
    letter(25, "p", "Key p"),
];
const PORTRAIT_AZERTY_ROW_2: &[KeySpec] = &[
    letter(16, "q", "Key q"),
    letter(31, "s", "Key s"),
    letter(32, "d", "Key d"),
    letter(33, "f", "Key f"),
    letter(34, "g", "Key g"),
    letter(35, "h", "Key h"),
    letter(36, "j", "Key j"),
    letter(37, "k", "Key k"),
    letter(38, "l", "Key l"),
    letter(50, "m", "Key m"),
];
const PORTRAIT_AZERTY_ROW_3: &[KeySpec] = &[
    KeySpec::Shift(15),
    letter(17, "w", "Key w"),
    letter(45, "x", "Key x"),
    letter(46, "c", "Key c"),
    letter(47, "v", "Key v"),
    letter(48, "b", "Key b"),
    letter(49, "n", "Key n"),
    dual(40, "'", "\"", "Apostrophe", 10),
    sp(14, "⌫", "Backspace", 15, true),
];
/// Compact 5-row portrait AZERTY layout.
pub const PORTRAIT_AZERTY_ROWS: [&[KeySpec]; 5] =
    [PORTRAIT_DIGITS_ROW, PORTRAIT_AZERTY_ROW_1, PORTRAIT_AZERTY_ROW_2, PORTRAIT_AZERTY_ROW_3, PORTRAIT_BOTTOM];
/// Tall 6-row portrait AZERTY layout.
pub const PORTRAIT_TALL_AZERTY_ROWS: [&[KeySpec]; 6] = [
    PORTRAIT_DIGITS_ROW,
    PORTRAIT_AZERTY_ROW_1,
    PORTRAIT_AZERTY_ROW_2,
    PORTRAIT_AZERTY_ROW_3,
    PORTRAIT_BOTTOM,
    PORTRAIT_DESKTOP_UTILITY,
];

const PORTRAIT_QWERTZ_ROW_1: &[KeySpec] = &[
    letter(16, "q", "Key q"),
    letter(17, "w", "Key w"),
    letter(18, "e", "Key e"),
    letter(19, "r", "Key r"),
    letter(20, "t", "Key t"),
    letter(44, "z", "Key z"),
    letter(22, "u", "Key u"),
    letter(23, "i", "Key i"),
    letter(24, "o", "Key o"),
    letter(25, "p", "Key p"),
];
const PORTRAIT_QWERTZ_ROW_3: &[KeySpec] = &[
    KeySpec::Shift(15),
    letter(21, "y", "Key y"),
    letter(45, "x", "Key x"),
    letter(46, "c", "Key c"),
    letter(47, "v", "Key v"),
    letter(48, "b", "Key b"),
    letter(49, "n", "Key n"),
    letter(50, "m", "Key m"),
    sp(14, "⌫", "Backspace", 15, true),
];
/// Compact 5-row portrait QWERTZ layout.
pub const PORTRAIT_QWERTZ_ROWS: [&[KeySpec]; 5] =
    [PORTRAIT_DIGITS_ROW, PORTRAIT_QWERTZ_ROW_1, PORTRAIT_HOME_ROW, PORTRAIT_QWERTZ_ROW_3, PORTRAIT_BOTTOM];
/// Tall 6-row portrait QWERTZ layout.
pub const PORTRAIT_TALL_QWERTZ_ROWS: [&[KeySpec]; 6] = [
    PORTRAIT_DIGITS_ROW,
    PORTRAIT_QWERTZ_ROW_1,
    PORTRAIT_HOME_ROW,
    PORTRAIT_QWERTZ_ROW_3,
    PORTRAIT_BOTTOM,
    PORTRAIT_DESKTOP_UTILITY,
];

const PORTRAIT_DVORAK_ROW_1: &[KeySpec] = &[
    dual(40, "'", "\"", "Apostrophe", 10),
    dual(51, ",", "<", "Comma", 10),
    dual(52, ".", ">", "Period", 10),
    letter(25, "p", "Key p"),
    letter(21, "y", "Key y"),
    letter(33, "f", "Key f"),
    letter(34, "g", "Key g"),
    letter(46, "c", "Key c"),
    letter(19, "r", "Key r"),
    letter(38, "l", "Key l"),
];
const PORTRAIT_DVORAK_ROW_2: &[KeySpec] = &[
    letter(30, "a", "Key a"),
    letter(24, "o", "Key o"),
    letter(18, "e", "Key e"),
    letter(22, "u", "Key u"),
    letter(23, "i", "Key i"),
    letter(32, "d", "Key d"),
    letter(35, "h", "Key h"),
    letter(20, "t", "Key t"),
    letter(49, "n", "Key n"),
    letter(31, "s", "Key s"),
];
const PORTRAIT_DVORAK_ROW_3: &[KeySpec] = &[
    KeySpec::Shift(11),
    KeySpec::Char { code: 16, shifted: false, label: "q", shifted_label: None, accessible: "Key q", weight: 9 },
    KeySpec::Char { code: 36, shifted: false, label: "j", shifted_label: None, accessible: "Key j", weight: 9 },
    KeySpec::Char { code: 37, shifted: false, label: "k", shifted_label: None, accessible: "Key k", weight: 9 },
    KeySpec::Char { code: 45, shifted: false, label: "x", shifted_label: None, accessible: "Key x", weight: 9 },
    KeySpec::Char { code: 48, shifted: false, label: "b", shifted_label: None, accessible: "Key b", weight: 9 },
    KeySpec::Char { code: 50, shifted: false, label: "m", shifted_label: None, accessible: "Key m", weight: 9 },
    KeySpec::Char { code: 17, shifted: false, label: "w", shifted_label: None, accessible: "Key w", weight: 9 },
    KeySpec::Char { code: 47, shifted: false, label: "v", shifted_label: None, accessible: "Key v", weight: 9 },
    KeySpec::Char { code: 44, shifted: false, label: "z", shifted_label: None, accessible: "Key z", weight: 9 },
    sp(14, "⌫", "Backspace", 8, true),
];
/// Compact 5-row portrait Dvorak layout.
pub const PORTRAIT_DVORAK_ROWS: [&[KeySpec]; 5] =
    [PORTRAIT_DIGITS_ROW, PORTRAIT_DVORAK_ROW_1, PORTRAIT_DVORAK_ROW_2, PORTRAIT_DVORAK_ROW_3, PORTRAIT_BOTTOM];
/// Tall 6-row portrait Dvorak layout.
pub const PORTRAIT_TALL_DVORAK_ROWS: [&[KeySpec]; 6] = [
    PORTRAIT_DIGITS_ROW,
    PORTRAIT_DVORAK_ROW_1,
    PORTRAIT_DVORAK_ROW_2,
    PORTRAIT_DVORAK_ROW_3,
    PORTRAIT_BOTTOM,
    PORTRAIT_DESKTOP_UTILITY,
];

const PORTRAIT_COLEMAK_ROW_1: &[KeySpec] = &[
    letter(16, "q", "Key q"),
    letter(17, "w", "Key w"),
    letter(33, "f", "Key f"),
    letter(25, "p", "Key p"),
    letter(34, "g", "Key g"),
    letter(36, "j", "Key j"),
    letter(38, "l", "Key l"),
    letter(22, "u", "Key u"),
    letter(21, "y", "Key y"),
    dual(39, ";", ":", "Semicolon", 10),
];
const PORTRAIT_COLEMAK_ROW_2: &[KeySpec] = &[
    letter(30, "a", "Key a"),
    letter(19, "r", "Key r"),
    letter(31, "s", "Key s"),
    letter(20, "t", "Key t"),
    letter(32, "d", "Key d"),
    letter(35, "h", "Key h"),
    letter(49, "n", "Key n"),
    letter(18, "e", "Key e"),
    letter(23, "i", "Key i"),
    letter(24, "o", "Key o"),
];
const PORTRAIT_COLEMAK_ROW_3: &[KeySpec] = &[
    KeySpec::Shift(15),
    letter(44, "z", "Key z"),
    letter(45, "x", "Key x"),
    letter(46, "c", "Key c"),
    letter(47, "v", "Key v"),
    letter(48, "b", "Key b"),
    letter(37, "k", "Key k"),
    letter(50, "m", "Key m"),
    sp(14, "⌫", "Backspace", 15, true),
];
/// Compact 5-row portrait Colemak layout.
pub const PORTRAIT_COLEMAK_ROWS: [&[KeySpec]; 5] =
    [PORTRAIT_DIGITS_ROW, PORTRAIT_COLEMAK_ROW_1, PORTRAIT_COLEMAK_ROW_2, PORTRAIT_COLEMAK_ROW_3, PORTRAIT_BOTTOM];
/// Tall 6-row portrait Colemak layout.
pub const PORTRAIT_TALL_COLEMAK_ROWS: [&[KeySpec]; 6] = [
    PORTRAIT_DIGITS_ROW,
    PORTRAIT_COLEMAK_ROW_1,
    PORTRAIT_COLEMAK_ROW_2,
    PORTRAIT_COLEMAK_ROW_3,
    PORTRAIT_BOTTOM,
    PORTRAIT_DESKTOP_UTILITY,
];

const PORTRAIT_SYM_ROW_1: &[KeySpec] = &[
    sym(2, true, "!", "Exclamation mark", 10),
    sym(3, true, "@", "At sign", 10),
    sym(4, true, "#", "Hash", 10),
    sym(5, true, "$", "Dollar", 10),
    sym(6, true, "%", "Percent", 10),
    sym(7, true, "^", "Caret", 10),
    sym(8, true, "&", "Ampersand", 10),
    sym(9, true, "*", "Asterisk", 10),
    sym(10, true, "(", "Left parenthesis", 10),
    sym(11, true, ")", "Right parenthesis", 10),
];

const PORTRAIT_SYM_ROW_2: &[KeySpec] = &[
    sym(12, false, "-", "Hyphen", 10),
    sym(12, true, "_", "Underscore", 10),
    sym(13, false, "=", "Equals", 10),
    sym(13, true, "+", "Plus", 10),
    sym(26, false, "[", "Left bracket", 10),
    sym(27, false, "]", "Right bracket", 10),
    sym(26, true, "{", "Left brace", 10),
    sym(27, true, "}", "Right brace", 10),
    sym(43, false, "\\", "Backslash", 10),
    sym(43, true, "|", "Vertical bar", 10),
];

const PORTRAIT_SYM_ROW_3: &[KeySpec] = &[
    sym(41, true, "~", "Tilde", 9),
    sym(41, false, "`", "Grave accent", 9),
    sym(39, false, ";", "Semicolon", 9),
    sym(39, true, ":", "Colon", 9),
    sym(40, true, "\"", "Double quote", 9),
    sym(51, true, "<", "Less than", 9),
    sym(52, true, ">", "Greater than", 9),
    sym(53, false, "/", "Slash", 9),
    sym(53, true, "?", "Question mark", 9),
    sp(14, "⌫", "Backspace", 19, true),
];

const PORTRAIT_EDIT_ROW: &[KeySpec] = &[
    combo(44, MOD_CTRL, "Undo", "Undo (Ctrl+Z)", 17),
    combo(44, MOD_CTRL | MOD_SHIFT, "Redo", "Redo (Ctrl+Shift+Z)", 17),
    combo(45, MOD_CTRL, "Cut", "Cut (Ctrl+X)", 15),
    combo(46, MOD_CTRL, "Copy", "Copy (Ctrl+C)", 17),
    combo(47, MOD_CTRL, "Paste", "Paste (Ctrl+V)", 18),
    sp(111, "Del", "Delete", 16, true),
];

/// Compact 5-row portrait Symbols layout (each row sums to [`PORTRAIT_ROW_UNITS`]).
pub const PORTRAIT_SYMBOL_ROWS: [&[KeySpec]; 5] =
    [PORTRAIT_DIGITS_ROW, PORTRAIT_SYM_ROW_1, PORTRAIT_SYM_ROW_2, PORTRAIT_SYM_ROW_3, PORTRAIT_BOTTOM];

/// Tall 6-row portrait Symbols + Quick Edit layout (each row sums to [`PORTRAIT_ROW_UNITS`]).
pub const PORTRAIT_TALL_SYMBOL_ROWS: [&[KeySpec]; 6] = [
    PORTRAIT_DIGITS_ROW,
    PORTRAIT_SYM_ROW_1,
    PORTRAIT_SYM_ROW_2,
    PORTRAIT_SYM_ROW_3,
    PORTRAIT_BOTTOM,
    PORTRAIT_EDIT_ROW,
];

const PORTRAIT_FN_ROW_0: &[KeySpec] = &[
    sp(59, "F1", "Function 1", 17, false),
    sp(60, "F2", "Function 2", 17, false),
    sp(61, "F3", "Function 3", 17, false),
    sp(62, "F4", "Function 4", 17, false),
    sp(63, "F5", "Function 5", 16, false),
    sp(64, "F6", "Function 6", 16, false),
];

const PORTRAIT_FN_ROW_1: &[KeySpec] = &[
    sp(65, "F7", "Function 7", 17, false),
    sp(66, "F8", "Function 8", 17, false),
    sp(67, "F9", "Function 9", 17, false),
    sp(68, "F10", "Function 10", 17, false),
    sp(87, "F11", "Function 11", 16, false),
    sp(88, "F12", "Function 12", 16, false),
];

const PORTRAIT_FN_ROW_2: &[KeySpec] = &[
    sp(102, "Home", "Home", 17, false),
    sp(107, "End", "End", 17, false),
    sp(104, "PgUp", "Page Up", 17, true),
    sp(109, "PgDn", "Page Down", 17, true),
    sp(110, "Ins", "Insert", 16, false),
    sp(111, "Del", "Delete", 16, true),
];

const PORTRAIT_FN_ROW_3: &[KeySpec] = &[
    combo(44, MOD_CTRL, "Undo", "Undo (Ctrl+Z)", 17),
    combo(44, MOD_CTRL | MOD_SHIFT, "Redo", "Redo (Ctrl+Shift+Z)", 17),
    combo(45, MOD_CTRL, "Cut", "Cut (Ctrl+X)", 15),
    combo(46, MOD_CTRL, "Copy", "Copy (Ctrl+C)", 17),
    combo(47, MOD_CTRL, "Paste", "Paste (Ctrl+V)", 17),
    sp(14, "⌫", "Backspace", 17, true),
];

/// Compact 5-row portrait Function & Quick Edit layout (each row sums to [`PORTRAIT_ROW_UNITS`]).
pub const PORTRAIT_FUNCTION_ROWS: [&[KeySpec]; 5] =
    [PORTRAIT_FN_ROW_0, PORTRAIT_FN_ROW_1, PORTRAIT_FN_ROW_2, PORTRAIT_FN_ROW_3, PORTRAIT_BOTTOM];

/// Tall 6-row portrait Function, Quick Edit & Desktop Modifiers layout (each row sums to [`PORTRAIT_ROW_UNITS`]).
pub const PORTRAIT_TALL_FUNCTION_ROWS: [&[KeySpec]; 6] = [
    PORTRAIT_FN_ROW_0,
    PORTRAIT_FN_ROW_1,
    PORTRAIT_FN_ROW_2,
    PORTRAIT_FN_ROW_3,
    PORTRAIT_BOTTOM,
    PORTRAIT_DESKTOP_UTILITY,
];

/// Stateful on-screen keyboard controller.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeyboardState {
    /// Active alphabetic key layout (`QWERTY`, `AZERTY`, `QWERTZ`, `Dvorak`, `Colemak`).
    pub alpha_layout: AlphaLayout,
    /// Active key layer (`Letters`, `Symbols`, or `Function`).
    pub layer: Layer,
    /// Current Shift / Caps Lock mode.
    pub shift: ShiftMode,
    /// Sticky Ctrl latch.
    pub ctrl: bool,
    /// Sticky Alt latch.
    pub alt: bool,
    /// Sticky Super (`Mod4`) latch.
    pub super_key: bool,
}

impl KeyboardState {
    /// Rows for the active layer in the standard wide landscape layout.
    #[must_use]
    pub const fn rows(&self) -> [&'static [KeySpec]; 5] {
        match self.layer {
            Layer::Letters => match self.alpha_layout {
                AlphaLayout::Qwerty => LETTER_ROWS,
                AlphaLayout::Azerty => AZERTY_LETTER_ROWS,
                AlphaLayout::Qwertz => QWERTZ_LETTER_ROWS,
                AlphaLayout::Dvorak => DVORAK_LETTER_ROWS,
                AlphaLayout::Colemak => COLEMAK_LETTER_ROWS,
            },
            Layer::Symbols => SYMBOL_ROWS,
            Layer::Function => FUNCTION_ROWS,
        }
    }

    /// Rows for the active layer adapted to `form` (`Landscape`, `Portrait`, or `PortraitTall`).
    #[must_use]
    pub const fn rows_for(&self, form: KeyboardFormFactor) -> &'static [&'static [KeySpec]] {
        match (form, self.layer) {
            (KeyboardFormFactor::Landscape, Layer::Letters) => match self.alpha_layout {
                AlphaLayout::Qwerty => &LETTER_ROWS,
                AlphaLayout::Azerty => &AZERTY_LETTER_ROWS,
                AlphaLayout::Qwertz => &QWERTZ_LETTER_ROWS,
                AlphaLayout::Dvorak => &DVORAK_LETTER_ROWS,
                AlphaLayout::Colemak => &COLEMAK_LETTER_ROWS,
            },
            (KeyboardFormFactor::Landscape, Layer::Symbols) => &SYMBOL_ROWS,
            (KeyboardFormFactor::Landscape, Layer::Function) => &FUNCTION_ROWS,
            (KeyboardFormFactor::Portrait, Layer::Letters) => match self.alpha_layout {
                AlphaLayout::Qwerty => &PORTRAIT_LETTER_ROWS,
                AlphaLayout::Azerty => &PORTRAIT_AZERTY_ROWS,
                AlphaLayout::Qwertz => &PORTRAIT_QWERTZ_ROWS,
                AlphaLayout::Dvorak => &PORTRAIT_DVORAK_ROWS,
                AlphaLayout::Colemak => &PORTRAIT_COLEMAK_ROWS,
            },
            (KeyboardFormFactor::Portrait, Layer::Symbols) => &PORTRAIT_SYMBOL_ROWS,
            (KeyboardFormFactor::Portrait, Layer::Function) => &PORTRAIT_FUNCTION_ROWS,
            (KeyboardFormFactor::PortraitTall, Layer::Letters) => match self.alpha_layout {
                AlphaLayout::Qwerty => &PORTRAIT_TALL_LETTER_ROWS,
                AlphaLayout::Azerty => &PORTRAIT_TALL_AZERTY_ROWS,
                AlphaLayout::Qwertz => &PORTRAIT_TALL_QWERTZ_ROWS,
                AlphaLayout::Dvorak => &PORTRAIT_TALL_DVORAK_ROWS,
                AlphaLayout::Colemak => &PORTRAIT_TALL_COLEMAK_ROWS,
            },
            (KeyboardFormFactor::PortraitTall, Layer::Symbols) => &PORTRAIT_TALL_SYMBOL_ROWS,
            (KeyboardFormFactor::PortraitTall, Layer::Function) => &PORTRAIT_TALL_FUNCTION_ROWS,
        }
    }

    /// Switch directly to `layer`, clearing one-shot shift.
    pub fn set_layer(&mut self, layer: Layer) {
        self.layer = layer;
        if matches!(self.shift, ShiftMode::Once) {
            self.shift = ShiftMode::Off;
        }
    }

    /// Clear all one-shot sticky modifiers (called when hiding the keyboard).
    pub fn reset_modifiers(&mut self) {
        if matches!(self.shift, ShiftMode::Once) {
            self.shift = ShiftMode::Off;
        }
        self.ctrl = false;
        self.alt = false;
        self.super_key = false;
    }

    /// Compact summary of currently latched modifiers (e.g. `"CAPS + CTRL"`), or `None` when none are active.
    #[must_use]
    pub fn active_modifier_badge(&self) -> Option<String> {
        let mut parts: Vec<&'static str> = Vec::with_capacity(4);
        match self.shift {
            ShiftMode::Off => {}
            ShiftMode::Once => parts.push("SHIFT"),
            ShiftMode::Locked => parts.push("CAPS"),
        }
        if self.ctrl {
            parts.push("CTRL");
        }
        if self.super_key {
            parts.push("SUPER");
        }
        if self.alt {
            parts.push("ALT");
        }
        (!parts.is_empty()).then(|| parts.join(" + "))
    }

    /// Display label for `spec` accounting for active Shift/Caps/Layer state in landscape mode.
    #[must_use]
    pub fn display_label(&self, spec: KeySpec) -> String {
        self.display_label_for(spec, KeyboardFormFactor::Landscape)
    }

    /// Display label for `spec` adapted to `form` (uses compact glyph legends on narrow portrait modifier keys).
    #[must_use]
    pub fn display_label_for(&self, spec: KeySpec, form: KeyboardFormFactor) -> String {
        match spec {
            KeySpec::Char { label, shifted_label, .. } => {
                if self.layer == Layer::Letters && self.shift != ShiftMode::Off {
                    if let Some(alt_label) = shifted_label {
                        return alt_label.to_owned();
                    }
                    label.to_ascii_uppercase()
                } else {
                    label.to_owned()
                }
            }
            KeySpec::Special { label, .. } | KeySpec::Combo { label, .. } => label.to_owned(),
            KeySpec::Shift(_) => match (form.is_portrait(), self.shift) {
                (true, ShiftMode::Off | ShiftMode::Once) => "⇧".to_owned(),
                (true, ShiftMode::Locked) => "⇪".to_owned(),
                (false, ShiftMode::Off | ShiftMode::Once) => "⇧ Shift".to_owned(),
                (false, ShiftMode::Locked) => "⇪ Caps".to_owned(),
            },
            KeySpec::CapsLock(_) => "⇪ Caps".to_owned(),
            KeySpec::ToggleSymbols(_) => match self.layer {
                Layer::Symbols => "ABC".to_owned(),
                Layer::Letters | Layer::Function => "?123".to_owned(),
            },
            KeySpec::ToggleFunction(_) => match self.layer {
                Layer::Function => "ABC".to_owned(),
                Layer::Letters | Layer::Symbols => "Fn".to_owned(),
            },
            KeySpec::Ctrl(_) => "Ctrl".to_owned(),
            KeySpec::Super(_) => "Super".to_owned(),
            KeySpec::Alt(_) => "Alt".to_owned(),
            KeySpec::FlipEmoji(_) => "😀".to_owned(),
            KeySpec::Hide(_) => "✕".to_owned(),
        }
    }

    /// Accessible name for `spec`.
    #[must_use]
    pub const fn accessible_name(&self, spec: KeySpec) -> &'static str {
        match spec {
            KeySpec::Char { accessible, .. }
            | KeySpec::Special { accessible, .. }
            | KeySpec::Combo { accessible, .. } => accessible,
            KeySpec::Shift(_) => match self.shift {
                ShiftMode::Locked => "Caps Lock",
                ShiftMode::Off | ShiftMode::Once => "Shift",
            },
            KeySpec::CapsLock(_) => "Caps Lock",
            KeySpec::ToggleSymbols(_) => match self.layer {
                Layer::Symbols => "Letters",
                Layer::Letters | Layer::Function => "Symbols",
            },
            KeySpec::ToggleFunction(_) => match self.layer {
                Layer::Function => "Letters",
                Layer::Letters | Layer::Symbols => "Function keys",
            },
            KeySpec::Ctrl(_) => "Control",
            KeySpec::Super(_) => "Super",
            KeySpec::Alt(_) => "Alt",
            KeySpec::FlipEmoji(_) => "Flip to emoji keyboard",
            KeySpec::Hide(_) => "Hide keyboard",
        }
    }

    /// Whether `spec` should render in its active/latched visual state.
    #[must_use]
    pub const fn is_active(&self, spec: KeySpec) -> bool {
        match spec {
            KeySpec::Shift(_) => !matches!(self.shift, ShiftMode::Off),
            KeySpec::CapsLock(_) => matches!(self.shift, ShiftMode::Locked),
            KeySpec::Ctrl(_) => self.ctrl,
            KeySpec::Super(_) => self.super_key,
            KeySpec::Alt(_) => self.alt,
            KeySpec::ToggleSymbols(_) => matches!(self.layer, Layer::Symbols),
            KeySpec::ToggleFunction(_) => matches!(self.layer, Layer::Function),
            _ => false,
        }
    }

    /// Process a tap on `spec`, updating sticky modifiers/layers and returning the resulting [`KeyAction`].
    pub fn press(&mut self, spec: KeySpec) -> KeyAction {
        match spec {
            KeySpec::Shift(_) => {
                self.shift = match self.shift {
                    ShiftMode::Off => ShiftMode::Once,
                    ShiftMode::Once => ShiftMode::Locked,
                    ShiftMode::Locked => ShiftMode::Off,
                };
                KeyAction::Refresh
            }
            KeySpec::CapsLock(_) => {
                self.shift = match self.shift {
                    ShiftMode::Locked => ShiftMode::Off,
                    ShiftMode::Off | ShiftMode::Once => ShiftMode::Locked,
                };
                KeyAction::Refresh
            }
            KeySpec::ToggleSymbols(_) => {
                let next = match self.layer {
                    Layer::Symbols => Layer::Letters,
                    Layer::Letters | Layer::Function => Layer::Symbols,
                };
                self.set_layer(next);
                KeyAction::Refresh
            }
            KeySpec::ToggleFunction(_) => {
                let next = match self.layer {
                    Layer::Function => Layer::Letters,
                    Layer::Letters | Layer::Symbols => Layer::Function,
                };
                self.set_layer(next);
                KeyAction::Refresh
            }
            KeySpec::Ctrl(_) => {
                self.ctrl = !self.ctrl;
                KeyAction::Refresh
            }
            KeySpec::Super(_) => {
                self.super_key = !self.super_key;
                KeyAction::Refresh
            }
            KeySpec::Alt(_) => {
                self.alt = !self.alt;
                KeyAction::Refresh
            }
            KeySpec::FlipEmoji(_) => KeyAction::FlipEmoji,
            KeySpec::Hide(_) => KeyAction::Hide,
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
            KeySpec::Combo { code, modifiers, .. } => {
                let mods = modifiers | self.sticky_mods();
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
        if self.super_key {
            mods |= MOD_SUPER;
        }
        mods
    }

    fn consume_one_shots(&mut self) {
        if self.shift == ShiftMode::Once {
            self.shift = ShiftMode::Off;
        }
        self.ctrl = false;
        self.alt = false;
        self.super_key = false;
    }
}

/// Normalize physical keyboard right-side modifiers and numpad Enter onto the canonical evdev scancodes shown on
/// the On-Screen Keyboard so pressing either physical Shift/Ctrl/Alt/Super/Enter highlights its on-screen key.
#[must_use]
pub const fn canonical_evdev_for_highlight(evdev: u32) -> u32 {
    match evdev {
        54 => 42,   // KEY_RIGHTSHIFT -> KEY_LEFTSHIFT
        97 => 29,   // KEY_RIGHTCTRL  -> KEY_LEFTCTRL
        100 => 56,  // KEY_RIGHTALT   -> KEY_LEFTALT
        126 => 125, // KEY_RIGHTMETA  -> KEY_LEFTMETA
        96 => 28,   // KEY_KPENTER    -> KEY_ENTER
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_one_shot_and_caps_lock_behave_cleanly() {
        let mut kb = KeyboardState::default();
        assert_eq!(kb.press(KeySpec::Shift(23)), KeyAction::Refresh);
        assert_eq!(kb.shift, ShiftMode::Once);
        assert_eq!(kb.display_label(letter(30, "a", "Key a")), "A");
        assert_eq!(kb.display_label(dual(2, "1", "!", "Digit 1", 10)), "!");
        assert_eq!(kb.press(letter(30, "a", "Key a")), KeyAction::Send { code: 30, modifiers: MOD_SHIFT });
        assert_eq!(kb.shift, ShiftMode::Off, "one-shot shift clears after a character");
        assert_eq!(kb.press(letter(30, "a", "Key a")), KeyAction::Send { code: 30, modifiers: 0 });

        // Double tap locks Caps.
        kb.press(KeySpec::Shift(23));
        kb.press(KeySpec::Shift(23));
        assert_eq!(kb.shift, ShiftMode::Locked);
        assert_eq!(kb.press(letter(30, "a", "Key a")), KeyAction::Send { code: 30, modifiers: MOD_SHIFT });
        assert_eq!(kb.shift, ShiftMode::Locked, "caps lock stays active");

        // Dedicated CapsLock toggles off directly.
        assert_eq!(kb.press(KeySpec::CapsLock(18)), KeyAction::Refresh);
        assert_eq!(kb.shift, ShiftMode::Off);
    }

    #[test]
    fn sticky_modifiers_latch_and_release_after_key() {
        let mut kb = KeyboardState::default();
        assert_eq!(kb.press(KeySpec::Ctrl(12)), KeyAction::Refresh);
        assert!(kb.ctrl);
        assert_eq!(kb.active_modifier_badge().as_deref(), Some("CTRL"));
        assert_eq!(kb.press(letter(46, "c", "Key c")), KeyAction::Send { code: 46, modifiers: MOD_CTRL });
        assert!(!kb.ctrl, "sticky Ctrl clears after emitting Ctrl+C");

        assert_eq!(kb.press(KeySpec::Super(12)), KeyAction::Refresh);
        assert_eq!(kb.active_modifier_badge().as_deref(), Some("SUPER"));
        assert_eq!(kb.press(letter(18, "e", "Key e")), KeyAction::Send { code: 18, modifiers: MOD_SUPER });
        assert!(!kb.super_key, "sticky Super clears after emitting Super+E");

        assert_eq!(kb.press(KeySpec::ToggleSymbols(14)), KeyAction::Refresh);
        assert_eq!(kb.layer, Layer::Symbols);
        assert_eq!(kb.press(sym(3, true, "@", "At sign", 10)), KeyAction::Send { code: 3, modifiers: MOD_SHIFT });
    }

    #[test]
    fn all_rows_across_every_layer_sum_to_row_units() {
        for layout in AlphaLayout::ALL {
            let kb = KeyboardState { alpha_layout: layout, ..KeyboardState::default() };
            for (idx, row) in kb.rows().iter().enumerate() {
                let total: i32 = row.iter().map(|spec| spec.weight()).sum();
                assert_eq!(total, ROW_UNITS, "{layout:?} landscape row {idx} must sum to {ROW_UNITS}, got {total}");
            }
            for form in [KeyboardFormFactor::Portrait, KeyboardFormFactor::PortraitTall] {
                for (idx, row) in kb.rows_for(form).iter().enumerate() {
                    let total: i32 = row.iter().map(|spec| spec.weight()).sum();
                    assert_eq!(
                        total, PORTRAIT_ROW_UNITS,
                        "{layout:?} {form:?} row {idx} must sum to {PORTRAIT_ROW_UNITS}, got {total}"
                    );
                }
            }
            assert_eq!(AlphaLayout::parse(layout.as_str()), Some(layout));
        }
        assert_eq!(AlphaLayout::parse("unknown"), None);

        // Verify AZERTY / QWERTZ / Dvorak / Colemak emit exact US evdev codes for their primary letters.
        let mut azerty = KeyboardState { alpha_layout: AlphaLayout::Azerty, ..KeyboardState::default() };
        assert_eq!(azerty.display_label(azerty.rows()[1][1]), "a");
        assert_eq!(azerty.press(azerty.rows()[1][1]), KeyAction::Send { code: 30, modifiers: 0 });
        assert_eq!(azerty.display_label(azerty.rows()[1][2]), "z");
        assert_eq!(azerty.press(azerty.rows()[1][2]), KeyAction::Send { code: 44, modifiers: 0 });

        let qwertz = KeyboardState { alpha_layout: AlphaLayout::Qwertz, ..KeyboardState::default() };
        assert_eq!(qwertz.display_label(qwertz.rows()[1][6]), "z");
        assert_eq!(qwertz.display_label(qwertz.rows()[3][1]), "y");

        let dvorak = KeyboardState { alpha_layout: AlphaLayout::Dvorak, ..KeyboardState::default() };
        assert_eq!(dvorak.display_label(dvorak.rows()[2][1]), "a");
        assert_eq!(dvorak.display_label(dvorak.rows()[2][2]), "o");
        assert_eq!(dvorak.display_label(dvorak.rows()[2][3]), "e");

        let colemak = KeyboardState { alpha_layout: AlphaLayout::Colemak, ..KeyboardState::default() };
        assert_eq!(colemak.display_label(colemak.rows()[1][3]), "f");
        assert_eq!(colemak.display_label(colemak.rows()[2][2]), "r");

        for (name, rows) in [("Symbols", SYMBOL_ROWS), ("Function", FUNCTION_ROWS)] {
            for (idx, row) in rows.iter().enumerate() {
                let total: i32 = row.iter().map(|spec| spec.weight()).sum();
                assert_eq!(total, ROW_UNITS, "{name} row {idx} must sum to {ROW_UNITS}, got {total}");
            }
        }
        for (name, rows) in [
            ("Portrait Symbols", &PORTRAIT_SYMBOL_ROWS[..]),
            ("Portrait Tall Symbols", &PORTRAIT_TALL_SYMBOL_ROWS[..]),
            ("Portrait Function", &PORTRAIT_FUNCTION_ROWS[..]),
            ("Portrait Tall Function", &PORTRAIT_TALL_FUNCTION_ROWS[..]),
        ] {
            for (idx, row) in rows.iter().enumerate() {
                let total: i32 = row.iter().map(|spec| spec.weight()).sum();
                assert_eq!(total, PORTRAIT_ROW_UNITS, "{name} row {idx} must sum to {PORTRAIT_ROW_UNITS}, got {total}");
            }
        }
    }

    #[test]
    fn form_factor_and_density_adapt_to_landscape_and_portrait_dimensions() {
        // Wide bottom/top landscape keyboard -> Landscape + Regular/Spacious.
        assert_eq!(KeyboardFormFactor::for_dimensions(1260, 318), KeyboardFormFactor::Landscape);
        assert_eq!(KeyboardDensity::for_dimensions(1260, 318), KeyboardDensity::Regular);
        assert_eq!(KeyboardDensity::for_dimensions(1260, 420), KeyboardDensity::Spacious);

        // Tall Left/Right split (567x750) or rotated portrait monitor (800x1280) -> PortraitTall.
        assert_eq!(KeyboardFormFactor::for_dimensions(567, 750), KeyboardFormFactor::PortraitTall);
        assert_eq!(KeyboardFormFactor::for_dimensions(720, 1280), KeyboardFormFactor::PortraitTall);
        assert_eq!(KeyboardDensity::for_dimensions(567, 750), KeyboardDensity::Compact);

        // Short narrow window -> Portrait + Compact.
        assert_eq!(KeyboardFormFactor::for_dimensions(500, 300), KeyboardFormFactor::Portrait);
        assert_eq!(KeyboardDensity::for_dimensions(500, 300), KeyboardDensity::Compact);

        let kb = KeyboardState::default();
        assert_eq!(kb.rows_for(KeyboardFormFactor::Landscape).len(), 5);
        assert_eq!(kb.rows_for(KeyboardFormFactor::Portrait).len(), 5);
        assert_eq!(kb.rows_for(KeyboardFormFactor::PortraitTall).len(), 6);
        assert_eq!(kb.display_label_for(KeySpec::Shift(15), KeyboardFormFactor::Portrait), "⇧");
        assert_eq!(kb.display_label_for(KeySpec::Shift(23), KeyboardFormFactor::Landscape), "⇧ Shift");
    }

    #[test]
    fn function_layer_combos_and_emoji_flip_action_work() {
        let mut kb = KeyboardState::default();
        assert_eq!(kb.press(KeySpec::FlipEmoji(11)), KeyAction::FlipEmoji);
        assert_eq!(kb.press(KeySpec::ToggleFunction(10)), KeyAction::Refresh);
        assert_eq!(kb.layer, Layer::Function);
        let redo = combo(44, MOD_CTRL | MOD_SHIFT, "Redo", "Redo", 15);
        assert_eq!(kb.press(redo), KeyAction::Send { code: 44, modifiers: MOD_CTRL | MOD_SHIFT });
        assert_eq!(kb.press(KeySpec::ToggleFunction(10)), KeyAction::Refresh);
        assert_eq!(kb.layer, Layer::Letters);
    }

    #[test]
    fn evdev_highlight_mapping_covers_letters_and_right_side_modifiers() {
        assert_eq!(letter(30, "a", "Key a").evdev_code(), Some(30));
        assert_eq!(KeySpec::Shift(16).evdev_code(), Some(42));
        assert_eq!(KeySpec::CapsLock(14).evdev_code(), Some(58));
        assert_eq!(KeySpec::Ctrl(12).evdev_code(), Some(29));
        assert_eq!(KeySpec::Super(12).evdev_code(), Some(125));
        assert_eq!(KeySpec::Alt(12).evdev_code(), Some(56));
        assert_eq!(KeySpec::FlipEmoji(11).evdev_code(), None);

        assert_eq!(canonical_evdev_for_highlight(54), 42);
        assert_eq!(canonical_evdev_for_highlight(97), 29);
        assert_eq!(canonical_evdev_for_highlight(100), 56);
        assert_eq!(canonical_evdev_for_highlight(126), 125);
        assert_eq!(canonical_evdev_for_highlight(96), 28);
        assert_eq!(canonical_evdev_for_highlight(30), 30);
    }
}
