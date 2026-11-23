//! The dock's pinned apps: configured ids or role tokens, resolved to installed apps.

use std::fs;
use std::path::Path;

use gio::prelude::*;
use neodesk_core::desktop_entries::App;

use super::layout::MAX_PINS;

/// Terminals carry this category.
pub const TERMINAL_CATEGORY: &str = "TerminalEmulator";
/// Text editors carry this category.
pub const TEXT_EDITOR_CATEGORY: &str = "TextEditor";
/// The role tokens a pin may name instead of an app.
pub const ROLE_TOKENS: [&str; 4] = ["@file-manager", "@web-browser", "@terminal", "@text-editor"];
/// xdg-terminal-exec's list of preferred terminals (Settings > Default apps writes it).
pub const TERMINALS_LIST: &str = "xdg-terminals.list";

/// The last part of a path as Python's `Path(text).name` gives it.
fn file_name(text: &str) -> String {
    Path::new(text).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The app the menus show for `info`: itself, or the shown app running the same program when it is hidden.
///
/// A default may be a hidden alias: Chrome makes com.google.Chrome.desktop (`NoDisplay`) the default browser so menus
/// list it once, as google-chrome.desktop. Pinned by role, the alias would leave the dock without its browser.
#[must_use]
pub fn shown_id(info: Option<&gio::AppInfo>, apps: &[App]) -> Option<String> {
    let info = info?;
    if info.should_show() {
        return info.id().map(|id| id.to_string());
    }
    let program = info.executable().and_then(|p| p.to_str().map(file_name)).unwrap_or_default();
    apps.iter().find(|a| !program.is_empty() && a.executable == program).map(|a| a.id.clone())
}

fn default_for_type(apps: &[App], content_type: &str) -> Option<String> {
    shown_id(gio::AppInfo::default_for_type(content_type, false).as_ref(), apps)
}

fn default_for_scheme(apps: &[App], scheme: &str) -> Option<String> {
    shown_id(gio::AppInfo::default_for_uri_scheme(scheme).as_ref(), apps)
}

fn first_with_category(apps: &[App], category: &str) -> Option<String> {
    apps.iter().find(|a| a.categories.iter().any(|c| c == category)).map(|a| a.id.clone())
}

/// The preferred terminal: the first entry of xdg-terminals.list in `config_home`, or "".
#[must_use]
pub fn preferred_terminal(config_home: &Path) -> String {
    let Ok(text) = fs::read_to_string(config_home.join(TERMINALS_LIST)) else { return String::new() };
    neodesk_core::pyrepr::splitlines(&text, false)
        .into_iter()
        .find(|line| !neodesk_core::pyrepr::strip(line).is_empty() && !line.starts_with('#'))
        .map(|line| neodesk_core::pyrepr::strip(line).to_owned())
        .unwrap_or_default()
}

/// Where role tokens are resolved: the installed apps and the user's preferred terminal's folder.
pub struct Roles<'a> {
    /// Installed apps.
    pub apps: &'a [App],
    /// `$XDG_CONFIG_HOME`, where xdg-terminals.list lives.
    pub config_home: &'a Path,
}

impl Roles<'_> {
    /// The app a pin names: a role resolved to the app that fills it, or the pin itself.
    #[must_use]
    pub fn resolve_entry(&self, entry: &str) -> Option<String> {
        let apps = self.apps;
        match entry {
            "@file-manager" => default_for_type(apps, "inode/directory"),
            "@web-browser" => default_for_scheme(apps, "https"),
            "@terminal" => {
                let chosen = preferred_terminal(self.config_home);
                if !chosen.is_empty() && apps.iter().any(|a| a.id == chosen) {
                    Some(chosen)
                } else {
                    first_with_category(apps, TERMINAL_CATEGORY)
                }
            }
            "@text-editor" => {
                default_for_type(apps, "text/plain").or_else(|| first_with_category(apps, TEXT_EDITOR_CATEGORY))
            }
            _ => Some(entry.to_owned()),
        }
    }

    /// The installed apps for the configured pins, in order, without duplicates or missing apps.
    #[must_use]
    pub fn resolve(&self, pinned: &[String]) -> Vec<App> {
        let mut result: Vec<App> = Vec::new();
        for entry in pinned {
            let Some(app_id) = self.resolve_entry(entry).filter(|id| !id.is_empty()) else { continue };
            if let Some(app) = self.apps.iter().find(|a| a.id == app_id)
                && !result.contains(app)
            {
                result.push(app.clone());
            }
        }
        result.truncate(MAX_PINS);
        result
    }

    /// The pin list with `app_id` added at the end (role tokens are kept as they are).
    #[must_use]
    pub fn pin(&self, pinned: &[String], app_id: &str) -> Vec<String> {
        let mut result = pinned.to_vec();
        if !self.is_pinned(pinned, app_id) {
            result.push(app_id.to_owned());
        }
        result
    }

    /// The pin list without `app_id` (a role token resolving to it is removed too).
    #[must_use]
    pub fn unpin(&self, pinned: &[String], app_id: &str) -> Vec<String> {
        pinned.iter().filter(|e| self.resolve_entry(e).as_deref() != Some(app_id)).cloned().collect()
    }

    /// Whether `app_id` is on the dock.
    #[must_use]
    pub fn is_pinned(&self, pinned: &[String], app_id: &str) -> bool {
        self.resolve(pinned).iter().any(|a| a.id == app_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, categories: &[&str]) -> App {
        App {
            id: id.to_owned(),
            name: id.to_owned(),
            generic: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            executable: String::new(),
            categories: categories.iter().map(|c| (*c).to_owned()).collect(),
            filename: format!("/apps/{id}"),
            icon: None,
        }
    }

    #[test]
    fn pins_resolve_in_order_without_duplicates_or_missing_apps() {
        let apps = [app("a.desktop", &[]), app("term.desktop", &["System", TERMINAL_CATEGORY])];
        let home = tempfile::tempdir().unwrap();
        let roles = Roles { apps: &apps, config_home: home.path() };
        let pinned: Vec<String> = ["term.desktop", "@terminal", "gone.desktop", "a.desktop"].map(String::from).to_vec();
        let ids: Vec<String> = roles.resolve(&pinned).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["term.desktop", "a.desktop"]);
        assert_eq!(roles.unpin(&pinned, "term.desktop"), ["gone.desktop", "a.desktop"]);
        assert_eq!(roles.pin(&pinned, "a.desktop"), pinned, "already pinned");
    }

    #[test]
    fn the_preferred_terminal_is_the_first_listed_line() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(preferred_terminal(home.path()), "");
        fs::write(home.path().join(TERMINALS_LIST), "# comment\n\n  kitty.desktop \nfoot.desktop\n").unwrap();
        assert_eq!(preferred_terminal(home.path()), "kitty.desktop");
    }
}
