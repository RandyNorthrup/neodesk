// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Canonical, compositor-agnostic NeoDesk global keyboard shortcuts (`$XDG_CONFIG_HOME/neodesk/shortcuts.toml`).
//!
//! NeoDesk owns its shortcut definitions here rather than inside any third-party compositor configuration file.
//! `neodesk-comp` evaluates these bindings natively in its `xkbcommon` keyboard handler, and Settings edits this
//! file directly with conflict checking so shortcuts behave identically on every machine and installation.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::paths::{self, XdgDirs};

/// File name under `$XDG_CONFIG_HOME/neodesk/`.
pub const FILE_NAME: &str = "shortcuts.toml";

/// Maximum number of bindings allowed in a shortcut table.
pub const MAX_BINDINGS: usize = 256;

/// Built-in compositor action prefix (handled directly by `neodesk-comp` without spawning a process).
pub const BUILTIN_PREFIX: &str = "@";

bitflags::bitflags! {
    /// Modifier bitflags for a keyboard shortcut.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    pub struct Modifiers: u8 {
        /// Super / Logo / Meta key (`Mod4`).
        const SUPER = 1 << 0;
        /// Control key.
        const CTRL  = 1 << 1;
        /// Alt / Mod1 key.
        const ALT   = 1 << 2;
        /// Shift key.
        const SHIFT = 1 << 3;
    }
}

impl Modifiers {
    /// No modifiers pressed.
    pub const NONE: Self = Self::empty();

    /// Super + Shift.
    pub const SUPER_SHIFT: Self = Self::SUPER.union(Self::SHIFT);

    /// Super + Alt.
    pub const SUPER_ALT: Self = Self::SUPER.union(Self::ALT);

    /// Super + Ctrl.
    pub const SUPER_CTRL: Self = Self::SUPER.union(Self::CTRL);

    /// Format modifiers in canonical `Super+Ctrl+Alt+Shift` order.
    #[must_use]
    pub fn tokens(self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(4);
        if self.contains(Self::SUPER) {
            out.push("Super");
        }
        if self.contains(Self::CTRL) {
            out.push("Ctrl");
        }
        if self.contains(Self::ALT) {
            out.push("Alt");
        }
        if self.contains(Self::SHIFT) {
            out.push("Shift");
        }
        out
    }
}

/// Normalized key combination (modifiers + XKB keysym name + press vs release trigger).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyCombo {
    /// Required modifier state.
    pub modifiers: Modifiers,
    /// Canonical keysym name (e.g. `"Space"`, `"m"`, `"1"`, `"Super_L"`, `"Return"`).
    pub key: String,
    /// Trigger on key release when no other key intervened (e.g. a lone `Super` tap).
    pub release: bool,
}

impl KeyCombo {
    /// Parse a human-readable key combination such as `"Super+Alt+M"` or `"Super + Super_L"`.
    ///
    /// # Errors
    /// Returns [`ShortcutError::InvalidKey`] if the expression is empty, contains unknown modifiers, or has no key.
    pub fn parse(spec: &str, release: bool) -> Result<Self, ShortcutError> {
        let parts: Vec<&str> = spec.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Err(ShortcutError::InvalidKey("shortcut key expression cannot be empty".to_owned()));
        }
        let mut modifiers = Modifiers::NONE;
        let (mod_parts, key_part) = parts.split_at(parts.len() - 1);
        for raw in mod_parts {
            match raw.to_ascii_lowercase().as_str() {
                "super" | "meta" | "logo" | "mod4" => modifiers |= Modifiers::SUPER,
                "ctrl" | "control" => modifiers |= Modifiers::CTRL,
                "alt" | "mod1" => modifiers |= Modifiers::ALT,
                "shift" => modifiers |= Modifiers::SHIFT,
                other => {
                    return Err(ShortcutError::InvalidKey(format!("unknown modifier '{other}' in '{spec}'")));
                }
            }
        }
        let key = normalize_key_name(key_part[0])?;
        Ok(Self { modifiers, key, release })
    }

    /// Render the combination in canonical `"Super+Alt+M"` form.
    #[must_use]
    pub fn format_spec(&self) -> String {
        let mut parts: Vec<String> = self.modifiers.tokens().into_iter().map(str::to_owned).collect();
        parts.push(self.key.clone());
        parts.join("+")
    }

    /// Whether this combination matches live input `(modifiers, keysym_name, is_release)`.
    #[must_use]
    pub fn matches(&self, modifiers: Modifiers, keysym_name: &str, is_release: bool) -> bool {
        if self.release != is_release || self.modifiers != modifiers {
            return false;
        }
        self.key.eq_ignore_ascii_case(keysym_name)
    }
}

fn normalize_key_name(raw: &str) -> Result<String, ShortcutError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ShortcutError::InvalidKey("key name cannot be empty".to_owned()));
    }
    if trimmed == "/" {
        return Ok("slash".to_owned());
    }
    if trimmed == "?" {
        return Ok("question".to_owned());
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) {
        return Err(ShortcutError::InvalidKey(format!("invalid key name '{trimmed}'")));
    }
    let normalized = match trimmed.to_ascii_lowercase().as_str() {
        "super_l" => "Super_L".to_owned(),
        "super_r" => "Super_R".to_owned(),
        "space" => "space".to_owned(),
        "return" | "enter" => "Return".to_owned(),
        "escape" | "esc" => "Escape".to_owned(),
        "tab" => "Tab".to_owned(),
        "slash" => "slash".to_owned(),
        "question" => "question".to_owned(),
        "print" | "printscreen" => "Print".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        other if other.len() == 1 => other.to_owned(),
        _ => trimmed.to_owned(),
    };
    Ok(normalized)
}

/// What a shortcut executes when triggered.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Action {
    /// Minimise the focused window into the Dock.
    MinimiseFocused,
    /// Close what has the keyboard: the focused window, or an overlay such as Start.
    CloseFocused,
    /// What `Alt+F4` does on Windows: close what has the keyboard, and with nothing to close show the power menu. Windows
    /// apps get the key themselves.
    CloseWindow,
    /// Toggle fullscreen on the focused window.
    ToggleFullscreen,
    /// Switch active output to workspace `1..=9` or a named workspace.
    SwitchWorkspace(String),
    /// Move the focused window to workspace `1..=9` or a named workspace.
    MoveToWorkspace(String),
    /// Move focus in a cardinal direction (`left`, `right`, `up`, `down`).
    FocusDirection(Direction),
    /// Swap the currently active window with its neighbour in a cardinal direction (or adjacent monitor).
    SwapDirection(Direction),
    /// Adjust the currently active window's tiled split edge in a cardinal direction.
    ResizeDirection(Direction),
    /// Switch to the window used before this one (`back`: the one not used for longest) once the keys held with it
    /// are let go; pressed again before that, go on to the next one (`back`: the one before it).
    SwitchWindows {
        /// Go through the windows the other way round.
        back: bool,
    },
    /// Lock the graphical session immediately.
    LockSession,
    /// Quit the compositor session cleanly.
    ExitSession,
    /// Drop-down overlay window: show/hide the window whose `app_id` matches, or start `command` if none is open.
    Scratchpad {
        /// Wayland `app_id` (or X11 class) of the overlay window.
        app_id: String,
        /// Program and arguments started when no such window exists.
        command: Vec<String>,
    },
    /// Spawn a program with arguments (never through a shell).
    Command(Vec<String>),
}

/// Cardinal focus/move direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Focus left neighbour.
    Left,
    /// Focus right neighbour.
    Right,
    /// Focus upper neighbour.
    Up,
    /// Focus lower neighbour.
    Down,
}

impl Action {
    /// Parse a serialized action string (built-in `@...` or whitespace-separated argv).
    ///
    /// # Errors
    /// Returns [`ShortcutError::InvalidAction`] when empty or unknown built-in.
    pub fn parse(raw: &str) -> Result<Self, ShortcutError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ShortcutError::InvalidAction("shortcut action cannot be empty".to_owned()));
        }
        if let Some(builtin) = trimmed.strip_prefix(BUILTIN_PREFIX) {
            let parts: Vec<&str> = builtin.split_whitespace().collect();
            return match parts.as_slice() {
                ["minimise-focused" | "minimize-focused"] => Ok(Self::MinimiseFocused),
                ["close-focused"] => Ok(Self::CloseFocused),
                ["close-window"] => Ok(Self::CloseWindow),
                ["toggle-fullscreen"] => Ok(Self::ToggleFullscreen),
                ["workspace", target] if !target.is_empty() => Ok(Self::SwitchWorkspace((*target).to_owned())),
                ["move-to-workspace", target] if !target.is_empty() => Ok(Self::MoveToWorkspace((*target).to_owned())),
                ["focus", "left"] => Ok(Self::FocusDirection(Direction::Left)),
                ["focus", "right"] => Ok(Self::FocusDirection(Direction::Right)),
                ["focus", "up"] => Ok(Self::FocusDirection(Direction::Up)),
                ["focus", "down"] => Ok(Self::FocusDirection(Direction::Down)),
                ["swap", "left"] => Ok(Self::SwapDirection(Direction::Left)),
                ["swap", "right"] => Ok(Self::SwapDirection(Direction::Right)),
                ["swap", "up"] => Ok(Self::SwapDirection(Direction::Up)),
                ["swap", "down"] => Ok(Self::SwapDirection(Direction::Down)),
                ["resize", "left"] => Ok(Self::ResizeDirection(Direction::Left)),
                ["resize", "right"] => Ok(Self::ResizeDirection(Direction::Right)),
                ["resize", "up"] => Ok(Self::ResizeDirection(Direction::Up)),
                ["resize", "down"] => Ok(Self::ResizeDirection(Direction::Down)),
                ["switch-windows"] => Ok(Self::SwitchWindows { back: false }),
                ["switch-windows", "back"] => Ok(Self::SwitchWindows { back: true }),
                ["lock-session"] => Ok(Self::LockSession),
                ["exit-session"] => Ok(Self::ExitSession),
                ["scratchpad", app_id, prog, rest @ ..] => {
                    let mut command = vec![(*prog).to_owned()];
                    command.extend(rest.iter().map(|s| (*s).to_owned()));
                    Ok(Self::Scratchpad { app_id: (*app_id).to_owned(), command })
                }
                _ => Err(ShortcutError::InvalidAction(format!("unknown built-in action '{trimmed}'"))),
            };
        }
        let argv: Vec<String> = trimmed.split_whitespace().map(str::to_owned).collect();
        if argv.is_empty() {
            return Err(ShortcutError::InvalidAction("shortcut command cannot be empty".to_owned()));
        }
        Ok(Self::Command(argv))
    }

    /// Serialize back to its canonical config string.
    #[must_use]
    pub fn to_spec(&self) -> String {
        match self {
            Self::MinimiseFocused => "@minimise-focused".to_owned(),
            Self::CloseFocused => "@close-focused".to_owned(),
            Self::CloseWindow => "@close-window".to_owned(),
            Self::ToggleFullscreen => "@toggle-fullscreen".to_owned(),
            Self::SwitchWorkspace(w) => format!("@workspace {w}"),
            Self::MoveToWorkspace(w) => format!("@move-to-workspace {w}"),
            Self::FocusDirection(Direction::Left) => "@focus left".to_owned(),
            Self::FocusDirection(Direction::Right) => "@focus right".to_owned(),
            Self::FocusDirection(Direction::Up) => "@focus up".to_owned(),
            Self::FocusDirection(Direction::Down) => "@focus down".to_owned(),
            Self::SwapDirection(Direction::Left) => "@swap left".to_owned(),
            Self::SwapDirection(Direction::Right) => "@swap right".to_owned(),
            Self::SwapDirection(Direction::Up) => "@swap up".to_owned(),
            Self::SwapDirection(Direction::Down) => "@swap down".to_owned(),
            Self::ResizeDirection(Direction::Left) => "@resize left".to_owned(),
            Self::ResizeDirection(Direction::Right) => "@resize right".to_owned(),
            Self::ResizeDirection(Direction::Up) => "@resize up".to_owned(),
            Self::ResizeDirection(Direction::Down) => "@resize down".to_owned(),
            Self::SwitchWindows { back: false } => "@switch-windows".to_owned(),
            Self::SwitchWindows { back: true } => "@switch-windows back".to_owned(),
            Self::LockSession => "@lock-session".to_owned(),
            Self::ExitSession => "@exit-session".to_owned(),
            Self::Scratchpad { app_id, command } => format!("@scratchpad {app_id} {}", command.join(" ")),
            Self::Command(argv) => argv.join(" "),
        }
    }
}

/// One validated shortcut entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    /// Stable identifier (e.g. `"menubar-toggle"`, `"dock-wake"`).
    pub id: String,
    /// Human-readable description shown in Settings.
    pub label: String,
    /// Trigger key combination.
    pub combo: KeyCombo,
    /// Action executed on match.
    pub action: Action,
}

/// Two bindings that claim the same key combination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// Key combination claimed by more than one binding.
    pub combo: KeyCombo,
    /// Identifiers of conflicting bindings.
    pub ids: Vec<String>,
}

/// Errors returned while reading, validating, or saving `shortcuts.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutError {
    /// Invalid key or modifier syntax.
    InvalidKey(String),
    /// Invalid or empty action string.
    InvalidAction(String),
    /// Malformed TOML structure or too many bindings.
    Format(String),
    /// Filesystem read/write failure.
    Io(String),
}

impl fmt::Display for ShortcutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(m) | Self::InvalidAction(m) | Self::Format(m) | Self::Io(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ShortcutError {}

/// Complete validated table of NeoDesk OS keyboard shortcuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSet {
    /// Ordered list of active bindings.
    pub bindings: Vec<Shortcut>,
}

impl Default for ShortcutSet {
    fn default() -> Self {
        Self::defaults()
    }
}

impl ShortcutSet {
    /// Default NeoDesk OS shortcuts — the owner's key scheme, portable across every machine, zero compositor glue.
    #[must_use]
    pub fn defaults() -> Self {
        let mut bindings = Vec::new();
        let mut push = |id: &str, label: &str, spec: &str, release: bool, action: &str| {
            if let (Ok(combo), Ok(act)) = (KeyCombo::parse(spec, release), Action::parse(action)) {
                bindings.push(Shortcut { id: id.to_owned(), label: label.to_owned(), combo, action: act });
            }
        };
        push("dock-toggle", "Toggle Dock", "Super+Super_L", true, "neodesk dock toggle");
        push("launcher", "Open Launcher", "Super+space", false, "neodesk launcher");
        push("help-overlay", "Keyboard Shortcuts Help", "Super+h", false, "neodesk shortcuts");
        push("help-overlay-f1", "Keyboard Shortcuts Help (F1)", "Super+F1", false, "neodesk shortcuts");
        push("terminal", "Open Terminal", "Super+Return", false, "neodesk terminal");
        push("terminal-q", "Open Terminal", "Super+q", false, "neodesk terminal");
        push("explorer", "Open File Explorer", "Super+e", false, "neodesk explorer");
        push("files", "Open Files", "Super+f", false, "neodesk explorer");
        push("task-manager", "Open Task Manager", "Ctrl+Alt+Delete", false, "neodesk task-manager");
        push("lock-session", "Lock Screen", "Super+l", false, "@lock-session");
        push("close-focused", "Close Focused Window", "Super+c", false, "@close-focused");
        push("close-window", "Close Window", "Alt+F4", false, "@close-window");
        push("exit-session", "Log Out", "Super+Shift+e", false, "@exit-session");
        push(
            "menubar-toggle",
            "Toggle Slide-Out Menu Bar & Smart Widgets",
            "Super+Alt+m",
            false,
            "neodesk bar menubar toggle",
        );
        push("game-mode", "Toggle Game Mode", "Super+g", false, "neodesk game-mode toggle");
        push("clipboard", "Open Clipboard History", "Super+Shift+v", false, "neodesk clipboard toggle");
        push("clipboard-type", "Type Clipboard as Keystrokes", "Super+Ctrl+v", false, "neodesk clipboard type");
        push("snap-zones", "Toggle Window Snap Zones", "Super+Alt+s", false, "neodesk snap toggle");
        push("keyboard", "Toggle On-Screen Keyboard", "Super+Ctrl+k", false, "neodesk keyboard toggle");
        push("screenshot-screen", "Screenshot Screen", "Super+Alt+Shift+3", false, "neodesk screenshot screen");
        push(
            "screenshot-selection",
            "Screenshot Selection",
            "Super+Alt+Shift+4",
            false,
            "neodesk screenshot selection",
        );
        push("screenshot-toolbar", "Screenshot Toolbar", "Super+Alt+Shift+5", false, "neodesk screenshot toolbar");
        push("screenshot-print", "Screenshot Toolbar", "Print", false, "neodesk screenshot toolbar");
        push("volume-up", "Volume Up", "XF86AudioRaiseVolume", false, "neodesk osd volume-up");
        push("volume-down", "Volume Down", "XF86AudioLowerVolume", false, "neodesk osd volume-down");
        push("volume-mute", "Mute Audio", "XF86AudioMute", false, "neodesk osd mute");
        push("brightness-up", "Brightness Up", "XF86MonBrightnessUp", false, "neodesk osd brightness-up");
        push("brightness-down", "Brightness Down", "XF86MonBrightnessDown", false, "neodesk osd brightness-down");
        push("kbd-brightness-up", "Keyboard Backlight Up", "XF86KbdBrightnessUp", false, "neodesk osd kbd-up");
        push("kbd-brightness-down", "Keyboard Backlight Down", "XF86KbdBrightnessDown", false, "neodesk osd kbd-down");
        push("media-prev", "Previous Track", "XF86AudioPrev", false, "neodesk osd media-previous");
        push("media-play", "Play / Pause", "XF86AudioPlay", false, "neodesk osd media-play-pause");
        push("media-pause", "Pause Media", "XF86AudioPause", false, "neodesk osd media-play-pause");
        push("media-stop", "Stop Media", "XF86AudioStop", false, "neodesk osd media-stop");
        push("media-next", "Next Track", "XF86AudioNext", false, "neodesk osd media-next");
        // The shortcuts of Windows for what NeoDesk has under a shortcut of its own, or under none (#446).
        push("dock-toggle-ctrl-esc", "Toggle Dock", "Ctrl+Escape", false, "neodesk dock toggle");
        push("launcher-s", "Open Launcher", "Super+s", false, "neodesk launcher");
        push("task-manager-ctrl-shift-esc", "Open Task Manager", "Ctrl+Shift+Escape", false, "neodesk task-manager");
        push("settings", "Open Settings", "Super+i", false, "neodesk settings");
        push("accessibility", "Open Accessibility Settings", "Super+u", false, "neodesk settings accessibility");
        push("clipboard-v", "Open Clipboard History", "Super+v", false, "neodesk clipboard toggle");
        push("emoji", "Open Emoji & Symbol Picker", "Super+period", false, "neodesk emoji");
        push("emoji-semicolon", "Open Emoji & Symbol Picker", "Super+semicolon", false, "neodesk emoji");
        push("color-picker", "Pick a Color from the Screen", "Super+Shift+c", false, "neodesk color-picker");
        push("screenshot-selection-s", "Screenshot Selection", "Super+Shift+s", false, "neodesk screenshot selection");
        push("screenshot-screen-print", "Screenshot Screen", "Super+Print", false, "neodesk screenshot screen");
        push("screenshot-window", "Screenshot Window", "Alt+Print", false, "neodesk screenshot window");
        push("alt-tab", "Switch Windows", "Alt+Tab", false, "@switch-windows");
        push("alt-shift-tab", "Switch Windows (Reverse)", "Alt+Shift+Tab", false, "@switch-windows back");
        push("super-tab", "Window Overview", "Super+Tab", false, "neodesk switcher");
        push("switcher-key", "Window Switcher", "XF86LaunchA", false, "neodesk switcher");
        push("launcher-key", "App Launcher Key", "XF86LaunchB", false, "neodesk launcher");
        push("power-button", "Power Button", "XF86PowerOff", false, "neodesk power-button");
        push("focus-left", "Focus Left Window", "Super+Left", false, "@focus left");
        push("focus-right", "Focus Right Window", "Super+Right", false, "@focus right");
        push("focus-up", "Focus Upper Window", "Super+Up", false, "@focus up");
        push("focus-down", "Focus Lower Window", "Super+Down", false, "@focus down");
        push("swap-left", "Swap Active Window Left", "Super+Shift+Left", false, "@swap left");
        push("swap-right", "Swap Active Window Right", "Super+Shift+Right", false, "@swap right");
        push("swap-up", "Swap Active Window Up", "Super+Shift+Up", false, "@swap up");
        push("swap-down", "Swap Active Window Down", "Super+Shift+Down", false, "@swap down");
        push("resize-left", "Resize Active Window Left", "Super+Ctrl+Left", false, "@resize left");
        push("resize-right", "Resize Active Window Right", "Super+Ctrl+Right", false, "@resize right");
        push("resize-up", "Resize Active Window Up", "Super+Ctrl+Up", false, "@resize up");
        push("resize-down", "Resize Active Window Down", "Super+Ctrl+Down", false, "@resize down");
        for ws in 1..=9 {
            push(
                &format!("workspace-{ws}"),
                &format!("Switch to Workspace {ws}"),
                &format!("Super+{ws}"),
                false,
                &format!("@workspace {ws}"),
            );
            push(
                &format!("move-workspace-{ws}"),
                &format!("Move Window to Workspace {ws}"),
                &format!("Super+Shift+{ws}"),
                false,
                &format!("@move-to-workspace {ws}"),
            );
        }
        Self { bindings }
    }

    /// Canonical path to `$XDG_CONFIG_HOME/neodesk/shortcuts.toml`.
    #[must_use]
    pub fn path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join(paths::APP_NAME).join(FILE_NAME)
    }

    /// Load shortcuts from `path`; returns [`Self::defaults`] if the file does not exist yet.
    ///
    /// Automatically migrates legacy stock defaults (`task-manager` `Super+s` → `Ctrl+Alt+Delete`,
    /// legacy `gba-overlay` / mGBA scratchpad → `game-mode` `Super+g`, `Alt+Tab` opening the window switcher →
    /// switching windows, and backfilling `game-mode` on older stock shortcut tables when `Super+g` is unclaimed), preserving user customisations.
    ///
    /// # Errors
    /// Returns an error if the file exists but cannot be read or contains invalid TOML / bindings.
    pub fn load_or_default(path: &Path) -> Result<Self, ShortcutError> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut set = Self::parse_toml(&text)?;
                set.migrate_legacy_defaults();
                Ok(set)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::defaults()),
            Err(err) => Err(ShortcutError::Io(format!("could not read {}: {err}", path.display()))),
        }
    }

    fn is_legacy_gba_overlay(binding: &Shortcut) -> bool {
        if binding.id.eq_ignore_ascii_case("gba-overlay") {
            return true;
        }
        if let Action::Scratchpad { app_id, command } = &binding.action {
            return app_id.to_ascii_lowercase().contains("mgba")
                || command.iter().any(|c| c.to_ascii_lowercase().contains("mgba"));
        }
        false
    }

    fn migrate_legacy_defaults(&mut self) {
        if let (Ok(legacy_tm), Ok(new_tm)) =
            (KeyCombo::parse("Super+s", false), KeyCombo::parse("Ctrl+Alt+Delete", false))
            && !self.bindings.iter().any(|b| b.combo == new_tm)
        {
            for binding in &mut self.bindings {
                if binding.id == "task-manager" && binding.combo == legacy_tm {
                    binding.combo = new_tm.clone();
                    break;
                }
            }
        }

        // Alt+Tab opened the window switcher, which did not switch until it was shown and had the keyboard.
        if let Ok(open_switcher) = Action::parse("neodesk switcher") {
            for binding in &mut self.bindings {
                let back = binding.id == "alt-shift-tab";
                if (back || binding.id == "alt-tab") && binding.action == open_switcher {
                    binding.action = Action::SwitchWindows { back };
                }
            }
        }

        // Remove any legacy personal Game Boy overlay binding and migrate Super+G to NeoDesk Game Mode.
        let Ok(super_g) = KeyCombo::parse("Super+g", false) else { return };
        let Ok(game_mode_action) = Action::parse("neodesk game-mode toggle") else { return };
        let had_legacy_gba = self.bindings.iter().any(Self::is_legacy_gba_overlay);
        let mut replaced_with_game_mode = self.bindings.iter().any(|b| b.id == "game-mode");
        let mut migrated = Vec::with_capacity(self.bindings.len());
        for mut binding in std::mem::take(&mut self.bindings) {
            if Self::is_legacy_gba_overlay(&binding) {
                if !replaced_with_game_mode {
                    migrated.push(Shortcut {
                        id: "game-mode".to_owned(),
                        label: "Toggle Game Mode".to_owned(),
                        combo: super_g.clone(),
                        action: game_mode_action.clone(),
                    });
                    replaced_with_game_mode = true;
                }
                continue;
            }
            if binding.id == "menubar-toggle" && binding.label == "Toggle App Menu Bar Tray" {
                "Toggle Slide-Out Menu Bar & Smart Widgets".clone_into(&mut binding.label);
            }
            migrated.push(binding);
        }
        self.bindings = migrated;

        // Backfill Super+G Game Mode onto older full stock tables that predate it (when Super+G is unclaimed).
        let is_stock_table =
            self.bindings.iter().any(|b| b.id == "dock-toggle") && self.bindings.iter().any(|b| b.id == "launcher");
        if (had_legacy_gba || is_stock_table)
            && !self.bindings.iter().any(|b| b.id == "game-mode")
            && !self.bindings.iter().any(|b| b.combo == super_g)
        {
            self.bindings.push(Shortcut {
                id: "game-mode".to_owned(),
                label: "Toggle Game Mode".to_owned(),
                combo: super_g,
                action: game_mode_action,
            });
        }
    }

    /// Parse a TOML document containing `[[shortcut]]` entries.
    ///
    /// # Errors
    /// Returns an error if TOML syntax is invalid or any binding fails validation.
    pub fn parse_toml(text: &str) -> Result<Self, ShortcutError> {
        let table: toml::Table =
            toml::from_str(text).map_err(|err| ShortcutError::Format(format!("invalid TOML: {err}")))?;
        let Some(entries) = table.get("shortcut") else {
            return Ok(Self { bindings: Vec::new() });
        };
        let list = entries.as_array().ok_or_else(|| ShortcutError::Format("shortcut must be an array".to_owned()))?;
        if list.len() > MAX_BINDINGS {
            return Err(ShortcutError::Format(format!("too many shortcuts ({}, max {MAX_BINDINGS})", list.len())));
        }
        let mut bindings = Vec::with_capacity(list.len());
        for (idx, item) in list.iter().enumerate() {
            let map =
                item.as_table().ok_or_else(|| ShortcutError::Format(format!("shortcut[{idx}] must be a table")))?;
            let id = required_str(map, "id", idx)?;
            let label = map.get("label").and_then(toml::Value::as_str).unwrap_or(id).to_owned();
            let keys = required_str(map, "keys", idx)?;
            let action_raw = required_str(map, "action", idx)?;
            let release = match map.get("release") {
                None => false,
                Some(toml::Value::Boolean(b)) => *b,
                Some(_) => {
                    return Err(ShortcutError::Format(format!("shortcut[{idx}].release must be a boolean")));
                }
            };
            let combo = KeyCombo::parse(keys, release)?;
            let action = Action::parse(action_raw)?;
            bindings.push(Shortcut { id: id.to_owned(), label, combo, action });
        }
        Ok(Self { bindings })
    }

    /// Render the shortcut set as canonical, human-editable TOML.
    #[must_use]
    pub fn to_toml(&self) -> String {
        let mut out = String::from("# NeoDesk OS global keyboard shortcuts (managed by NeoDesk Settings).\n\n");
        let entries: Vec<toml::Value> = self
            .bindings
            .iter()
            .map(|b| {
                let mut t = toml::map::Map::new();
                t.insert("id".to_owned(), toml::Value::String(b.id.clone()));
                t.insert("label".to_owned(), toml::Value::String(b.label.clone()));
                t.insert("keys".to_owned(), toml::Value::String(b.combo.format_spec()));
                t.insert("action".to_owned(), toml::Value::String(b.action.to_spec()));
                if b.combo.release {
                    t.insert("release".to_owned(), toml::Value::Boolean(true));
                }
                toml::Value::Table(t)
            })
            .collect();
        let mut root = toml::map::Map::new();
        root.insert("shortcut".to_owned(), toml::Value::Array(entries));
        if let Ok(rendered) = toml::to_string_pretty(&toml::Value::Table(root)) {
            out.push_str(&rendered);
        }
        out
    }

    /// Atomically write the shortcut set to `path`.
    ///
    /// # Errors
    /// Returns [`ShortcutError::Io`] on filesystem failure.
    pub fn save(&self, path: &Path) -> Result<(), ShortcutError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| ShortcutError::Io(format!("mkdir {}: {e}", parent.display())))?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, self.to_toml()).map_err(|e| ShortcutError::Io(format!("write {}: {e}", tmp.display())))?;
        fs::rename(&tmp, path).map_err(|e| ShortcutError::Io(format!("rename {}: {e}", path.display())))?;
        Ok(())
    }

    /// Look up the first binding matching live keyboard input.
    #[must_use]
    pub fn match_input(&self, modifiers: Modifiers, keysym_name: &str, is_release: bool) -> Option<&Shortcut> {
        self.bindings.iter().find(|b| b.combo.matches(modifiers, keysym_name, is_release))
    }

    /// Detect any duplicate key combinations claiming the same trigger.
    #[must_use]
    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut grouped: BTreeMap<KeyCombo, Vec<String>> = BTreeMap::new();
        for binding in &self.bindings {
            grouped.entry(binding.combo.clone()).or_default().push(binding.id.clone());
        }
        grouped.into_iter().filter(|(_, ids)| ids.len() > 1).map(|(combo, ids)| Conflict { combo, ids }).collect()
    }
}

fn required_str<'a>(
    map: &'a toml::map::Map<String, toml::Value>,
    key: &str,
    idx: usize,
) -> Result<&'a str, ShortcutError> {
    map.get(key)
        .and_then(toml::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ShortcutError::Format(format!("shortcut[{idx}].{key} must be a non-empty string")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_have_no_conflicts_and_round_trip_toml() {
        let defaults = ShortcutSet::defaults();
        assert!(defaults.conflicts().is_empty(), "default bindings must never collide");
        let text = defaults.to_toml();
        let reparsed = ShortcutSet::parse_toml(&text).expect("generated TOML parses cleanly");
        assert_eq!(reparsed, defaults);
    }

    #[test]
    fn matches_menubar_shortcut_and_super_tap() {
        let defaults = ShortcutSet::defaults();
        let menubar = defaults.match_input(Modifiers::SUPER_ALT, "M", false).expect("Super+Alt+M matches");
        assert_eq!(menubar.id, "menubar-toggle");
        assert_eq!(
            menubar.action,
            Action::Command(vec!["neodesk".into(), "bar".into(), "menubar".into(), "toggle".into()])
        );

        let dock = defaults.match_input(Modifiers::SUPER, "Super_L", true).expect("Super release tap matches");
        assert_eq!(dock.id, "dock-toggle");
        assert!(defaults.match_input(Modifiers::SUPER, "Super_L", false).is_none());
    }

    #[test]
    fn the_shortcuts_of_windows_work_too() {
        let defaults = ShortcutSet::defaults();
        for (modifiers, key, command) in [
            (Modifiers::CTRL | Modifiers::SHIFT, "Escape", "neodesk task-manager"),
            (Modifiers::CTRL, "Escape", "neodesk dock toggle"),
            (Modifiers::SUPER, "i", "neodesk settings"),
            (Modifiers::SUPER, "u", "neodesk settings accessibility"),
            (Modifiers::SUPER, "s", "neodesk launcher"),
            (Modifiers::SUPER, "v", "neodesk clipboard toggle"),
            (Modifiers::SUPER, "period", "neodesk emoji"),
            (Modifiers::SUPER, "semicolon", "neodesk emoji"),
            // with Shift, a letter comes as a capital
            (Modifiers::SUPER_SHIFT, "S", "neodesk screenshot selection"),
            (Modifiers::SUPER_SHIFT, "C", "neodesk color-picker"),
            (Modifiers::SUPER, "Print", "neodesk screenshot screen"),
            (Modifiers::ALT, "Print", "neodesk screenshot window"),
        ] {
            let found = defaults.match_input(modifiers, key, false).map(|shortcut| shortcut.action.to_spec());
            assert_eq!(found.as_deref(), Some(command), "{modifiers:?} {key}");
        }
    }

    #[test]
    fn defaults_follow_the_owner_key_scheme() {
        let d = ShortcutSet::defaults();
        let action = |m: Modifiers, key: &str| d.match_input(m, key, false).map(|s| s.action.to_spec());
        assert_eq!(action(Modifiers::SUPER, "q").as_deref(), Some("neodesk terminal"));
        assert_eq!(action(Modifiers::SUPER, "h").as_deref(), Some("neodesk shortcuts"));
        assert_eq!(action(Modifiers::SUPER, "Return").as_deref(), Some("neodesk terminal"));
        assert_eq!(action(Modifiers::SUPER, "f").as_deref(), Some("neodesk explorer"));
        assert_eq!(action(Modifiers::SUPER, "c").as_deref(), Some("@close-focused"));
        assert_eq!(action(Modifiers::ALT, "F4").as_deref(), Some("@close-window"));
        assert_eq!(action(Modifiers::SUPER, "g").as_deref(), Some("neodesk game-mode toggle"));
        assert_eq!(action(Modifiers::CTRL | Modifiers::ALT, "Delete").as_deref(), Some("neodesk task-manager"));
        assert_eq!(action(Modifiers::SUPER, "s").as_deref(), Some("neodesk launcher"), "not Task Manager anymore");
        assert_eq!(action(Modifiers::ALT, "Tab").as_deref(), Some("@switch-windows"));
        assert_eq!(action(Modifiers::ALT | Modifiers::SHIFT, "Tab").as_deref(), Some("@switch-windows back"));
        assert_eq!(action(Modifiers::SUPER, "Tab").as_deref(), Some("neodesk switcher"));
        assert_eq!(action(Modifiers::NONE, "XF86PowerOff").as_deref(), Some("neodesk power-button"));

        // Legacy stock `shortcuts.toml` (`task-manager` = `Super+s`) migrates cleanly to `Ctrl+Alt+Delete`.
        let tmp = tempfile::tempdir().expect("tempdir");
        let legacy = tmp.path().join("shortcuts.toml");
        fs::write(
            &legacy,
            "[[shortcut]]\nid = \"task-manager\"\nlabel = \"Open Task Manager\"\nkeys = \"Super+s\"\naction = \"neodesk task-manager\"\n",
        )
        .expect("write legacy");
        let loaded = ShortcutSet::load_or_default(&legacy).expect("load legacy");
        assert_eq!(
            loaded.match_input(Modifiers::CTRL | Modifiers::ALT, "Delete", false).map(|s| s.id.as_str()),
            Some("task-manager")
        );
        assert!(loaded.match_input(Modifiers::SUPER, "s", false).is_none());
        assert_eq!(action(Modifiers::SUPER_SHIFT, "e").as_deref(), Some("@exit-session"));
        let screen = Modifiers::SUPER | Modifiers::ALT | Modifiers::SHIFT;
        assert_eq!(action(screen, "3").as_deref(), Some("neodesk screenshot screen"));
        assert_eq!(action(screen, "4").as_deref(), Some("neodesk screenshot selection"));
        assert_eq!(action(screen, "5").as_deref(), Some("neodesk screenshot toolbar"));
        assert_eq!(action(Modifiers::NONE, "Print").as_deref(), Some("neodesk screenshot toolbar"));
        assert!(action(Modifiers::SUPER, "m").is_none(), "minimize has no key — use workspace parking");
    }

    #[test]
    fn alt_tab_that_opened_the_window_switcher_switches_windows() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("shortcuts.toml");
        fs::write(
            &path,
            concat!(
                "[[shortcut]]\nid = \"alt-tab\"\nkeys = \"Alt+Tab\"\naction = \"neodesk switcher\"\n",
                "[[shortcut]]\nid = \"alt-shift-tab\"\nkeys = \"Super+Shift+Tab\"\naction = \"neodesk switcher\"\n",
                "[[shortcut]]\nid = \"super-tab\"\nkeys = \"Super+Tab\"\naction = \"neodesk switcher\"\n",
            ),
        )
        .expect("write");
        let actions = |set: &ShortcutSet| set.bindings.iter().map(|b| b.action.to_spec()).collect::<Vec<_>>();
        let stock = ShortcutSet::load_or_default(&path).expect("load");
        assert_eq!(actions(&stock), ["@switch-windows", "@switch-windows back", "neodesk switcher"]);

        // What someone chose for the key themselves stays.
        fs::write(&path, "[[shortcut]]\nid = \"alt-tab\"\nkeys = \"Alt+Tab\"\naction = \"neodesk overview\"\n")
            .expect("write");
        assert_eq!(actions(&ShortcutSet::load_or_default(&path).expect("load")), ["neodesk overview"]);
    }

    #[test]
    fn legacy_gba_overlay_migrates_cleanly_to_game_mode() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let legacy = tmp.path().join("shortcuts.toml");
        fs::write(
            &legacy,
            concat!(
                "[[shortcut]]\nid = \"gba-overlay\"\nlabel = \"GBA Overlay (mGBA)\"\n",
                "keys = \"Super+g\"\naction = \"@scratchpad io.mgba.mGBA mgba-qt\"\n",
                "[[shortcut]]\nid = \"menubar-toggle\"\nlabel = \"Toggle App Menu Bar Tray\"\n",
                "keys = \"Super+Alt+m\"\naction = \"neodesk bar menubar toggle\"\n",
            ),
        )
        .expect("write legacy");
        let loaded = ShortcutSet::load_or_default(&legacy).expect("load legacy");
        let gm = loaded.match_input(Modifiers::SUPER, "g", false).expect("Super+g migrated to game-mode");
        assert_eq!(gm.id, "game-mode");
        assert_eq!(gm.label, "Toggle Game Mode");
        assert_eq!(gm.action.to_spec(), "neodesk game-mode toggle");
        assert!(!loaded.bindings.iter().any(|b| b.id == "gba-overlay"));
        assert_eq!(
            loaded.bindings.iter().find(|b| b.id == "menubar-toggle").map(|b| b.label.as_str()),
            Some("Toggle Slide-Out Menu Bar & Smart Widgets")
        );

        // Older stock table without game-mode backfills Super+g cleanly.
        let stock = tmp.path().join("stock.toml");
        fs::write(
            &stock,
            concat!(
                "[[shortcut]]\nid = \"dock-toggle\"\nkeys = \"Super+Super_L\"\naction = \"neodesk dock toggle\"\nrelease = true\n",
                "[[shortcut]]\nid = \"launcher\"\nkeys = \"Super+space\"\naction = \"neodesk launcher\"\n",
            ),
        )
        .expect("write stock");
        let backfilled = ShortcutSet::load_or_default(&stock).expect("load stock");
        assert_eq!(
            backfilled.match_input(Modifiers::SUPER, "g", false).map(|b| b.action.to_spec()),
            Some("neodesk game-mode toggle".to_owned())
        );
    }

    #[test]
    fn scratchpad_action_round_trips_and_rejects_missing_command() {
        let parsed = Action::parse("@scratchpad org.neodesk.Notes neodesk notes").expect("valid");
        assert_eq!(
            parsed,
            Action::Scratchpad {
                app_id: "org.neodesk.Notes".to_owned(),
                command: vec!["neodesk".into(), "notes".into()],
            }
        );
        assert_eq!(Action::parse(&parsed.to_spec()).expect("round trip"), parsed);
        assert!(matches!(Action::parse("@scratchpad org.neodesk.Notes"), Err(ShortcutError::InvalidAction(_))));
    }

    #[test]
    fn rejects_invalid_modifiers_and_actions() {
        assert!(matches!(KeyCombo::parse("Hyper+X", false), Err(ShortcutError::InvalidKey(_))));
        assert!(matches!(KeyCombo::parse("", false), Err(ShortcutError::InvalidKey(_))));
        assert!(matches!(Action::parse(""), Err(ShortcutError::InvalidAction(_))));
        assert!(matches!(Action::parse("@does-not-exist"), Err(ShortcutError::InvalidAction(_))));
    }

    #[test]
    fn detects_duplicate_key_conflicts() {
        let toml = r#"
[[shortcut]]
id = "a"
keys = "Super+Alt+M"
action = "neodesk bar menubar toggle"

[[shortcut]]
id = "b"
keys = "Meta+Alt+m"
action = "@minimise-focused"
"#;
        let set = ShortcutSet::parse_toml(toml).expect("valid TOML");
        let conflicts = set.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].ids, vec!["a", "b"]);

        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("sub/shortcuts.toml");
        set.save(&path).expect("save shortcuts");
        let reloaded = ShortcutSet::load_or_default(&path).expect("load shortcuts");
        assert_eq!(reloaded, set);

        // Missing file loads defaults; malformed release/TOML returns ShortcutError with Display text.
        assert_eq!(
            ShortcutSet::load_or_default(&tmp.path().join("missing.toml")).expect("defaults"),
            ShortcutSet::defaults()
        );
        let bad_rel = ShortcutSet::parse_toml(
            "[[shortcut]]\nid=\"x\"\nkeys=\"Super+X\"\naction=\"@close-focused\"\nrelease=\"yes\"\n",
        )
        .unwrap_err();
        assert!(bad_rel.to_string().contains("boolean"));
        assert!(
            ShortcutSet::parse_toml("[[shortcut]]\nid=\"\"\nkeys=\"Super+X\"\naction=\"@close-focused\"\n").is_err()
        );
        assert!(ShortcutError::Io("disk full".into()).to_string().contains("disk full"));
        assert!(ShortcutError::InvalidKey("bad".into()).to_string().contains("bad"));
        assert!(ShortcutError::InvalidAction("bad".into()).to_string().contains("bad"));
    }
}
