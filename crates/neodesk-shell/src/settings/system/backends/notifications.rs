//! Notifications through mako: do not disturb, position, per-app mute, timeout and history
//! (`neodesk.settings.backends.notifications`).
//!
//! NeoDesk's settings are written as two marked blocks in mako's configuration: global options just before the
//! first section (so they win over the user's own globals) and per-app and do-not-disturb sections at the end.
//! When NeoDesk themes mako, the blocks go into its template and the theme is re-rendered, so a theme change keeps
//! them.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::config::NotificationsConfig;
use neodesk_core::{pyrepr, pyvalue};
use serde_json::Value;

use super::{int_text, is_digits};
use crate::settings::controls::{Res, SettingError};
use crate::settings::tools::Runner;

/// mako's mode that hides notifications.
pub const DND: &str = "do-not-disturb";
/// The global block's first line.
pub const TOP_START: &str = "# >>> NeoDesk notifications (global)";
/// The global block's last line.
pub const TOP_END: &str = "# <<< NeoDesk notifications (global)";
/// The apps block's first line.
pub const END_START: &str = "# >>> NeoDesk notifications (apps)";
/// The apps block's last line.
pub const END_END: &str = "# <<< NeoDesk notifications (apps)";
const MS_DIGITS: usize = 3; // seconds to milliseconds: three decimal digits
const MS_PER_S: i64 = 1000;
/// mako's own position.
pub const DEFAULT_POSITION: &str = "top-right";
/// mako's own history size.
pub const DEFAULT_HISTORY: &str = "5";

#[allow(clippy::unwrap_used)] // literal patterns, checked by the tests
static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?ms)^# >>> NeoDesk notifications \((global|apps)\)\n.*?^# <<< NeoDesk notifications \(\1\)\n?")
        .unwrap()
});
#[allow(clippy::unwrap_used)]
static APP_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^(?:[^\]"\n]{1,100})$"#).unwrap());

/// Re-renders mako's themed template (NeoDesk themes mako) and reloads mako.
pub type Rerender = Box<dyn Fn() -> Res<()>>;

/// A notification in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The app that sent it.
    pub app: String,
    /// Its title.
    pub summary: String,
}

/// (global block, apps block) for `settings`.
#[must_use]
pub fn render_blocks(settings: &NotificationsConfig) -> (String, String) {
    let mut top = vec![TOP_START.to_owned()];
    if !settings.position.is_empty() {
        top.push(format!("anchor={}", settings.position));
    }
    if settings.timeout_seconds >= 0 {
        top.push(format!("default-timeout={}", settings.timeout_seconds * MS_PER_S));
    }
    if settings.history >= 0 {
        top.push(format!("max-history={}", settings.history));
    }
    top.push(TOP_END.to_owned());
    let mut end = vec![END_START.to_owned(), format!("[mode={DND}]"), "invisible=1".to_owned()];
    for app in &settings.muted {
        end.push(format!("[app-name=\"{app}\"]"));
        end.push("invisible=1".to_owned());
    }
    end.push(END_END.to_owned());
    (top.join("\n") + "\n", end.join("\n") + "\n")
}

/// The configuration `text` with NeoDesk's blocks replaced (everything else kept as it was).
#[must_use]
pub fn with_blocks(text: &str, settings: &NotificationsConfig) -> String {
    let text = BLOCK.replace_all(text, "").into_owned();
    let (top, end) = render_blocks(settings);
    let lines = pyrepr::splitlines_keepends(&text);
    let first_section = lines.iter().position(|line| pyrepr::lstrip(line).starts_with('[')).unwrap_or(lines.len());
    let body = lines[..first_section].concat() + &top + &lines[first_section..].concat();
    let separator = if body.ends_with('\n') || body.is_empty() { "" } else { "\n" };
    body + separator + &end
}

/// A global option's value as mako reads it (the last one before the first section).
#[must_use]
pub fn effective(text: &str, key: &str) -> Option<String> {
    let mut value = None;
    for line in pyrepr::splitlines(text) {
        if pyrepr::lstrip(line).starts_with('[') {
            break;
        }
        if let Some((name, found)) = line.split_once('=')
            && pyrepr::strip(name) == key
        {
            value = Some(pyrepr::strip(found).to_owned());
        }
    }
    value
}

/// Whether mako can match `app` in an `[app-name="…"]` section.
#[must_use]
pub fn is_app_name(app: &str) -> bool {
    APP_NAME.is_match(app).unwrap_or(false)
}

/// Seconds a notification stays, as the page shows them (`int(ms) // 1000`; "0": until dismissed).
#[must_use]
pub fn timeout_of(text: &str) -> String {
    let value = effective(text, "default-timeout").filter(|v| !v.is_empty()).unwrap_or_else(|| "0".to_owned());
    if !is_digits(&value) {
        return "0".to_owned();
    }
    int_text(&value[..value.len().saturating_sub(MS_DIGITS)])
}

/// How many notifications the history keeps, as the page shows it.
#[must_use]
pub fn history_of(text: &str) -> String {
    let value = effective(text, "max-history").filter(|v| !v.is_empty()).unwrap_or_else(|| DEFAULT_HISTORY.to_owned());
    if is_digits(&value) { int_text(&value) } else { DEFAULT_HISTORY.to_owned() }
}

/// The notes `makoctl history -j` printed (nothing when it is not a JSON list).
#[must_use]
pub fn notes_of(output: &str) -> Vec<Note> {
    let output = if output.is_empty() { "[]" } else { output };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(output) else { return Vec::new() };
    items
        .iter()
        .filter_map(Value::as_object)
        .map(|item| {
            let text = |key: &str, default: &str| {
                item.get(key).filter(|v| pyvalue::truthy(v)).map_or_else(|| default.to_owned(), pyvalue::to_str)
            };
            Note { app: text("app_name", "Unknown app"), summary: text("summary", "") }
        })
        .collect()
}

/// mako for Settings.
pub struct Notifications {
    /// mako's configuration.
    pub config_file: PathBuf,
    /// NeoDesk's themed copy (used when it exists).
    pub template: PathBuf,
    rerender: Rerender,
    run: Runner,
}

impl Notifications {
    /// `config_file` is mako's configuration; `template` NeoDesk's themed copy (used when it exists).
    #[must_use]
    pub fn new(config_file: &Path, template: &Path, rerender: Rerender, run: Runner) -> Self {
        Self { config_file: config_file.to_path_buf(), template: template.to_path_buf(), rerender, run }
    }

    fn source(&self) -> &Path {
        if self.template.exists() { &self.template } else { &self.config_file }
    }

    /// The configuration NeoDesk edits ("" when it cannot be read).
    #[must_use]
    pub fn text(&self) -> String {
        std::fs::read_to_string(self.source()).unwrap_or_default()
    }

    /// Write `settings` into mako's configuration and reload mako.
    ///
    /// # Errors
    /// An app name mako cannot match, a file that cannot be written, or mako did not reload.
    pub fn apply(&self, settings: &NotificationsConfig) -> Res<()> {
        if let Some(app) = settings.muted.iter().find(|app| !is_app_name(app)) {
            return Err(SettingError(format!("{} is not an app name mako can match", pyrepr::string(app))));
        }
        let source = self.source().to_path_buf();
        super::make_parent(&source)?;
        super::write_text(&source, &with_blocks(&self.text(), settings))?;
        if source == self.template {
            (self.rerender)() // renders the template to mako's config and reloads mako
        } else {
            (self.run)(&["makoctl", "reload"]).map(drop)
        }
    }

    /// Where notifications appear now.
    #[must_use]
    pub fn position(&self) -> String {
        effective(&self.text(), "anchor").filter(|v| !v.is_empty()).unwrap_or_else(|| DEFAULT_POSITION.to_owned())
    }

    /// Seconds a notification stays ("0": until dismissed), as the page shows them.
    #[must_use]
    pub fn timeout_seconds(&self) -> String {
        timeout_of(&self.text())
    }

    /// How many notifications the history keeps, as the page shows it.
    #[must_use]
    pub fn history_size(&self) -> String {
        history_of(&self.text())
    }

    /// Whether do not disturb is on.
    #[must_use]
    pub fn dnd(&self) -> bool {
        (self.run)(&["makoctl", "mode"]).is_ok_and(|modes| pyrepr::split_whitespace(&modes).contains(&DND))
    }

    /// Turn do not disturb on or off (until the next login).
    ///
    /// # Errors
    /// makoctl failed.
    pub fn set_dnd(&self, on: bool) -> Res<()> {
        (self.run)(&["makoctl", "mode", if on { "-a" } else { "-r" }, DND]).map(drop)
    }

    /// Recent notifications, newest first.
    #[must_use]
    pub fn history(&self) -> Vec<Note> {
        (self.run)(&["makoctl", "history", "-j"]).map(|output| notes_of(&output)).unwrap_or_default()
    }

    /// Show the most recent notification again.
    ///
    /// # Errors
    /// makoctl failed.
    pub fn restore(&self) -> Res<String> {
        (self.run)(&["makoctl", "restore"])?;
        Ok("Shown again".to_owned())
    }
}
