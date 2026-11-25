//! What happens when the computer is idle or goes to sleep: hypridle's configuration, owned by NeoDesk Settings
//! (`neodesk.settings.backends.idle`).
//!
//! NeoDesk writes `~/.config/hypr/hypridle.conf` (an existing one is kept as `hypridle.conf.before-neodesk`) and
//! restarts hypridle through Hyprland, so it stays a child of the compositor rather than of NeoDesk. Shared by the
//! Power page (screen off, sleep) and the Lock page (lock after idle, lock on suspend).

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::{pyjson, pyrepr};
use serde_json::{Map, Value};

use crate::settings::controls::{Res, SettingError};
use crate::settings::tools::Runner;

/// hypridle's configuration, in `~/.config/hypr`.
pub const CONFIG_NAME: &str = "hypridle.conf";
/// What an existing configuration is kept as.
pub const BACKUP_SUFFIX: &str = ".before-neodesk";
/// The line that holds NeoDesk's settings.
pub const MARKER: &str = "# neodesk-idle: ";
/// The longest wait offered.
pub const MAX_MINUTES: i64 = 720;
const SECONDS_PER_MINUTE: i64 = 60;
const LOCK: &str = "pidof hyprlock || hyprlock";
// The table names the state: Hyprland reads any other argument ("off", "on") as "toggle".
const SCREEN_OFF: &str = "hyprctl dispatch 'hl.dsp.dpms({ action = \"disable\" })'";
const SCREEN_ON: &str = "hyprctl dispatch 'hl.dsp.dpms({ action = \"enable\" })'";
/// Hold suspend until hyprlock is on screen: suspending mid-start left it hung (a black screen on wake).
const INHIBIT_SLEEP: i64 = 3;

#[allow(clippy::unwrap_used)] // literal patterns, checked by the tests
static LISTENER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)listener\s*\{(.*?)\}").unwrap());
#[allow(clippy::unwrap_used)]
static TIMEOUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"timeout\s*=\s*(\d+)").unwrap());
#[allow(clippy::unwrap_used)]
static ACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"on-timeout\s*=\s*(.+)").unwrap());

/// Minutes of idleness before each step (0: never), and whether going to sleep locks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleSettings {
    /// Lock the screen after.
    pub lock_minutes: i64,
    /// Turn the screen off after.
    pub screen_off_minutes: i64,
    /// Sleep after.
    pub sleep_minutes: i64,
    /// Lock before going to sleep.
    pub lock_on_suspend: bool,
}

impl Default for IdleSettings {
    fn default() -> Self {
        Self { lock_minutes: 10, screen_off_minutes: 15, sleep_minutes: 0, lock_on_suspend: true }
    }
}

impl IdleSettings {
    /// Nothing happens when idle.
    pub const OFF: Self = Self { lock_minutes: 0, screen_off_minutes: 0, sleep_minutes: 0, lock_on_suspend: false };

    fn marker_json(&self) -> String {
        let mut map = Map::new();
        map.insert("lock_minutes".to_owned(), Value::from(self.lock_minutes));
        map.insert("screen_off_minutes".to_owned(), Value::from(self.screen_off_minutes));
        map.insert("sleep_minutes".to_owned(), Value::from(self.sleep_minutes));
        map.insert("lock_on_suspend".to_owned(), Value::Bool(self.lock_on_suspend));
        pyjson::dumps(&Value::Object(map), pyjson::Style { indent: None, sort_keys: true })
    }

    /// The settings a marker line's JSON holds: an object of known keys (missing ones keep their defaults) with
    /// whole minutes from 0 to [`MAX_MINUTES`] and a true/false lock; None for anything NeoDesk cannot have written.
    #[must_use]
    pub fn from_marker(json: &str) -> Option<Self> {
        let Value::Object(values) = serde_json::from_str::<Value>(json).ok()? else { return None };
        let mut settings = Self::default();
        let minutes = |value: &Value| value.as_i64().filter(|m| (0..=MAX_MINUTES).contains(m));
        for (key, value) in &values {
            match key.as_str() {
                "lock_minutes" => settings.lock_minutes = minutes(value)?,
                "screen_off_minutes" => settings.screen_off_minutes = minutes(value)?,
                "sleep_minutes" => settings.sleep_minutes = minutes(value)?,
                "lock_on_suspend" => settings.lock_on_suspend = value.as_bool()?,
                _ => return None,
            }
        }
        Some(settings)
    }
}

/// The hypridle configuration for `settings`.
#[must_use]
pub fn render(settings: &IdleSettings) -> String {
    let mut lines = vec![
        "# Written by NeoDesk Settings (Power and Lock & login). Change it there.".to_owned(),
        format!("{MARKER}{}", settings.marker_json()),
        "general {".to_owned(),
        format!("    lock_cmd = {LOCK}"),
    ];
    if settings.lock_on_suspend {
        lines.push("    before_sleep_cmd = loginctl lock-session".to_owned());
        lines.push(format!("    inhibit_sleep = {INHIBIT_SLEEP}"));
    }
    lines.push(format!("    after_sleep_cmd = {SCREEN_ON}"));
    lines.push("}".to_owned());
    for (minutes, action, resume) in [
        (settings.lock_minutes, "loginctl lock-session", None),
        (settings.screen_off_minutes, SCREEN_OFF, Some(SCREEN_ON)),
        (settings.sleep_minutes, "systemctl suspend", None),
    ] {
        if minutes != 0 {
            lines.push("listener {".to_owned());
            lines.push(format!("    timeout = {}", minutes * SECONDS_PER_MINUTE));
            lines.push(format!("    on-timeout = {action}"));
            if let Some(resume) = resume {
                lines.push(format!("    on-resume = {resume}"));
            }
            lines.push("}".to_owned());
        }
    }
    lines.join("\n") + "\n"
}

/// What a hypridle configuration NeoDesk did not write does: its listeners' timeouts and the sleep lock.
#[must_use]
pub fn parse(text: &str) -> IdleSettings {
    let (mut lock, mut screen, mut sleep) = (0, 0, 0);
    for block in LISTENER.captures_iter(text).filter_map(Result::ok) {
        let Some(block) = block.get(1).map(|m| m.as_str()) else { continue };
        let timeout = TIMEOUT.captures(block).ok().flatten().and_then(|c| c.get(1).map(|m| m.as_str().to_owned()));
        let action = ACTION.captures(block).ok().flatten().and_then(|c| c.get(1).map(|m| m.as_str().to_owned()));
        let (Some(timeout), Some(command)) = (timeout, action) else { continue };
        let minutes = minutes_of(&timeout);
        let slot = if command.contains("lock") {
            &mut lock
        } else if command.contains("dpms") {
            &mut screen
        } else if command.contains("suspend") {
            &mut sleep
        } else {
            continue;
        };
        if *slot == 0 {
            *slot = minutes;
        }
    }
    IdleSettings {
        lock_minutes: lock,
        screen_off_minutes: screen,
        sleep_minutes: sleep,
        lock_on_suspend: text.contains("lock-session") && text.contains("before_sleep_cmd"),
    }
}

/// `max(1, round(int(seconds) / 60))`: Python's true division, then round half to even.
#[allow(clippy::cast_possible_truncation)] // minutes of a listener's timeout
fn minutes_of(seconds: &str) -> i64 {
    #[allow(clippy::cast_precision_loss)]
    let exact = seconds.parse::<f64>().unwrap_or(0.0) / SECONDS_PER_MINUTE as f64;
    (exact.round_ties_even() as i64).max(1)
}

/// Reads and writes the idle settings.
pub struct Idle {
    /// hypridle's configuration.
    pub path: PathBuf,
    run: Runner,
}

impl Idle {
    /// `run` executes commands (hyprctl, pkill); tests pass a recorder.
    #[must_use]
    pub fn new(config_home: &Path, run: Runner) -> Self {
        Self { path: config_home.join("hypr").join(CONFIG_NAME), run }
    }

    /// The settings NeoDesk wrote; otherwise what the existing hypridle configuration does (nothing: all off).
    ///
    /// # Errors
    /// The file is there but is not UTF-8 text.
    pub fn read(&self) -> Res<IdleSettings> {
        let text = match std::fs::read(&self.path) {
            Ok(bytes) => String::from_utf8(bytes)
                .map_err(|_| SettingError(format!("{} is not UTF-8 text", self.path.display())))?,
            Err(_) => return Ok(IdleSettings::OFF),
        };
        Ok(read_text(&text))
    }

    /// Save `settings` and restart hypridle so they apply now.
    ///
    /// # Errors
    /// A time out of range, a file that cannot be written, or hypridle could not be started.
    pub fn write(&self, settings: &IdleSettings) -> Res<()> {
        for minutes in [settings.lock_minutes, settings.screen_off_minutes, settings.sleep_minutes] {
            if !(0..=MAX_MINUTES).contains(&minutes) {
                return Err(SettingError(format!("times are 0 (never) to {MAX_MINUTES} minutes")));
            }
        }
        if self.path.exists() && !super::read_text(&self.path)?.contains(MARKER) {
            let backup = super::with_suffix(&self.path, BACKUP_SUFFIX);
            if !backup.exists() {
                super::copy_bytes(&self.path, &backup)?;
            }
        }
        super::make_parent(&self.path)?;
        super::write_text(&self.path, &render(settings))?;
        let _ = (self.run)(&["pkill", "-x", "hypridle"]); // pkill fails when hypridle was not running
        (self.run)(&["hyprctl", "dispatch", "hl.dsp.exec_cmd(\"hypridle\")"])?;
        Ok(())
    }
}

/// The settings a hypridle configuration's text holds (NeoDesk's marker, else what its listeners do).
#[must_use]
pub fn read_text(text: &str) -> IdleSettings {
    let line = pyrepr::splitlines(text).into_iter().find(|ln| ln.starts_with(MARKER));
    match line {
        None => parse(text),
        Some(line) => IdleSettings::from_marker(&line[MARKER.len()..]).unwrap_or_else(|| parse(text)),
    }
}
