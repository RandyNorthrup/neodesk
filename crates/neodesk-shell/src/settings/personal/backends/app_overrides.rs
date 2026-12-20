// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Per-user overrides of apps' desktop entries (Settings > Installed apps > Modify) (`neodesk.app_overrides`).
//!
//! The app's own entry is never edited: a copy with the changes goes to `~/.local/share/applications/<id>`, which
//! every menu prefers, marked `X-NeoDesk-Override=true` so Reset removes only what NeoDesk wrote. "Launch at login"
//! is a marked copy in `~/.config/autostart`. GLib's key file writes them, as it did for the Python implementation,
//! so the files are the same byte for byte.

use std::fmt;
use std::path::{Path, PathBuf};

use glib::{KeyFile, KeyFileFlags};
use neodesk_core::paths::XdgDirs;
use neodesk_core::process::python_os_error;
use neodesk_core::pyrepr::{self, strip};

/// The desktop entry's group.
pub const GROUP: &str = "Desktop Entry";
/// Marks an entry NeoDesk wrote.
pub const MARKER: &str = "X-NeoDesk-Override";
/// The environment variables, kept apart so the command can be shown without them.
pub const ENV_KEY: &str = "X-NeoDesk-Environment";
/// The command without the variables.
pub const COMMAND_KEY: &str = "X-NeoDesk-Command";
/// Keys with translations.
pub const LOCALISED: [&str; 5] = ["Name", "GenericName", "Comment", "Keywords", "Icon"];
/// What separates a key file list's items.
const LIST_SEPARATOR: char = ';';
/// The suffix of a desktop file id.
const DESKTOP_SUFFIX: &str = ".desktop";

/// The change was not saved; the message says why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverrideError(pub String);

impl fmt::Display for OverrideError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OverrideError {}

/// What Modify can change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppProperties {
    /// Its name.
    pub name: String,
    /// Its icon (a name or an image file).
    pub icon: String,
    /// The command line without environment variables.
    pub command: String,
    /// The folder it runs in.
    pub working_folder: String,
    /// NAME=value.
    pub environment: Vec<String>,
    /// It runs in a terminal.
    pub terminal: bool,
    /// Where menus file it.
    pub categories: Vec<String>,
    /// Extra search words.
    pub keywords: Vec<String>,
    /// Hidden from menus.
    pub hidden: bool,
    /// Launched at login.
    pub autostart: bool,
}

/// A property's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Property {
    /// A text property.
    Text(String),
    /// A switch.
    Flag(bool),
    /// A list property.
    List(Vec<String>),
}

impl Property {
    /// As Python's `repr` showed the value.
    #[must_use]
    pub fn repr(&self) -> String {
        match self {
            Self::Text(text) => pyrepr::string(text),
            Self::Flag(flag) => if *flag { "True" } else { "False" }.to_owned(),
            Self::List(items) => pyrepr::string_tuple(items),
        }
    }
}

impl AppProperties {
    /// The property `name` (None: no such property).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Property> {
        Some(match name {
            "name" => Property::Text(self.name.clone()),
            "icon" => Property::Text(self.icon.clone()),
            "command" => Property::Text(self.command.clone()),
            "working_folder" => Property::Text(self.working_folder.clone()),
            "environment" => Property::List(self.environment.clone()),
            "terminal" => Property::Flag(self.terminal),
            "categories" => Property::List(self.categories.clone()),
            "keywords" => Property::List(self.keywords.clone()),
            "hidden" => Property::Flag(self.hidden),
            "autostart" => Property::Flag(self.autostart),
            _ => return None,
        })
    }
}

/// `props` with one property changed (the name and the value's kind are checked).
///
/// # Errors
/// No such property, or a value of another kind.
pub fn with_value(props: &AppProperties, name: &str, value: Property) -> Result<AppProperties, OverrideError> {
    let refused = OverrideError(format!("{} cannot be set to {}", pyrepr::string(name), value.repr()));
    let mut changed = props.clone();
    match (name, value) {
        ("name", Property::Text(v)) => changed.name = v,
        ("icon", Property::Text(v)) => changed.icon = v,
        ("command", Property::Text(v)) => changed.command = v,
        ("working_folder", Property::Text(v)) => changed.working_folder = v,
        ("environment", Property::List(v)) => changed.environment = v,
        ("terminal", Property::Flag(v)) => changed.terminal = v,
        ("categories", Property::List(v)) => changed.categories = v,
        ("keywords", Property::List(v)) => changed.keywords = v,
        ("hidden", Property::Flag(v)) => changed.hidden = v,
        ("autostart", Property::Flag(v)) => changed.autostart = v,
        _ => return Err(refused),
    }
    Ok(changed)
}

/// Whether `app_id` is a desktop file id (`[A-Za-z0-9._-]+\.desktop`).
#[must_use]
pub fn is_desktop_id(app_id: &str) -> bool {
    app_id.len() > DESKTOP_SUFFIX.len()
        && app_id.ends_with(DESKTOP_SUFFIX)
        && app_id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn check_id(app_id: &str) -> Result<&str, OverrideError> {
    if is_desktop_id(app_id) {
        Ok(app_id)
    } else {
        Err(OverrideError(format!("{} is not a desktop file id", pyrepr::string(app_id))))
    }
}

fn load(path: &Path) -> Result<KeyFile, OverrideError> {
    let keys = KeyFile::new();
    keys.load_from_file(path, KeyFileFlags::KEEP_COMMENTS | KeyFileFlags::KEEP_TRANSLATIONS)
        .map_err(|err| OverrideError(format!("{} could not be read: {}", path.display(), err.message())))?;
    Ok(keys)
}

fn get(keys: &KeyFile, key: &str) -> String {
    keys.string(GROUP, key).map_or_default(|v| v.to_string())
}

fn get_bool(keys: &KeyFile, key: &str) -> bool {
    keys.boolean(GROUP, key).unwrap_or(false)
}

fn get_list(keys: &KeyFile, key: &str) -> Vec<String> {
    keys.string_list(GROUP, key)
        .map_or_default(|items| items.iter().map(ToString::to_string).filter(|v| !v.is_empty()).collect())
}

/// The keys of the entry's group (none without the group).
fn keys_of(keys: &KeyFile) -> Vec<String> {
    keys.keys(GROUP).map_or_default(|names| names.iter().map(ToString::to_string).collect())
}

/// `value` as GLib writes one item of a string list (`g_key_file_parse_string_as_value` escaping the separator).
fn list_item(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut leading = true;
    for c in value.chars() {
        match c {
            ' ' if leading => out.push_str("\\s"),
            '\t' if leading => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\\' => {
                out.push_str("\\\\");
                leading = false;
            }
            LIST_SEPARATOR => {
                out.push('\\');
                out.push(LIST_SEPARATOR);
                leading = true;
            }
            ' ' | '\t' => out.push(c),
            _ => {
                out.push(c);
                leading = false;
            }
        }
    }
    out
}

/// `g_key_file_set_string_list` (which the Rust bindings do not offer): each item escaped, each followed by `;`.
fn set_list(keys: &KeyFile, key: &str, items: &[String]) {
    let value = items.iter().fold(String::new(), |mut value, item| {
        value.push_str(&list_item(item));
        value.push(LIST_SEPARATOR);
        value
    });
    keys.set_value(GROUP, key, &value);
}

/// Whether NeoDesk wrote this entry (so Reset may remove it).
///
/// # Errors
/// The entry cannot be read.
pub fn is_ours(path: &Path) -> Result<bool, OverrideError> {
    Ok(path.is_file() && get_bool(&load(path)?, MARKER))
}

fn os_error(err: &std::io::Error, path: &Path) -> OverrideError {
    OverrideError(python_os_error(err, &path.to_string_lossy()))
}

fn save(keys: &KeyFile, folder: &Path, path: &Path) -> Result<(), OverrideError> {
    std::fs::create_dir_all(folder).map_err(|err| os_error(&err, folder))?;
    keys.save_to_file(path).map_err(|err| OverrideError(err.message().to_owned()))
}

fn remove(path: &Path) -> Result<(), OverrideError> {
    std::fs::remove_file(path).map_err(|err| os_error(&err, path))
}

/// Reads and writes overrides for one user.
pub struct Overrides {
    user_dir: PathBuf,
    autostart_dir: PathBuf,
    system_dirs: Vec<PathBuf>,
}

impl Overrides {
    /// The overrides of the user in `dirs`; `system_dirs` are the data dirs with the apps' own entries (None:
    /// `XDG_DATA_DIRS`).
    #[must_use]
    pub fn new(dirs: &XdgDirs, system_dirs: Option<Vec<PathBuf>>) -> Self {
        Self {
            user_dir: dirs.data_home.join("applications"),
            autostart_dir: dirs.config_home.join("autostart"),
            system_dirs: system_dirs.unwrap_or_else(glib::system_data_dirs),
        }
    }

    /// Where the override of `app_id` lives.
    ///
    /// # Errors
    /// Not a desktop file id.
    pub fn override_path(&self, app_id: &str) -> Result<PathBuf, OverrideError> {
        Ok(self.user_dir.join(check_id(app_id)?))
    }

    /// The app's own entry (in the system data dirs, or the user's own when NeoDesk did not write it).
    ///
    /// # Errors
    /// Not a desktop file id, not installed, or the user's entry cannot be read.
    pub fn original(&self, app_id: &str) -> Result<PathBuf, OverrideError> {
        let user = self.override_path(app_id)?;
        if user.is_file() && !is_ours(&user)? {
            return Ok(user);
        }
        for root in &self.system_dirs {
            for relative in id_paths(app_id) {
                let candidate = root.join("applications").join(relative);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
        Err(OverrideError(format!("{app_id} is not installed")))
    }

    /// Whether NeoDesk has an override for `app_id` (never for an id that is not a desktop file id: no override can
    /// be written for one).
    ///
    /// # Errors
    /// The user's entry cannot be read.
    pub fn modified(&self, app_id: &str) -> Result<bool, OverrideError> {
        if !is_desktop_id(app_id) {
            return Ok(false);
        }
        is_ours(&self.override_path(app_id)?)
    }

    /// The app's properties as menus show them (the override's when there is one).
    ///
    /// # Errors
    /// Not a desktop file id, not installed, or its entry cannot be read.
    pub fn read(&self, app_id: &str) -> Result<AppProperties, OverrideError> {
        let source = if self.modified(app_id)? { self.override_path(app_id)? } else { self.original(app_id)? };
        let keys = load(&source)?;
        let command = Some(get(&keys, COMMAND_KEY)).filter(|c| !c.is_empty()).unwrap_or_else(|| get(&keys, "Exec"));
        Ok(AppProperties {
            name: get(&keys, "Name"),
            icon: get(&keys, "Icon"),
            command,
            working_folder: get(&keys, "Path"),
            environment: get_list(&keys, ENV_KEY),
            terminal: get_bool(&keys, "Terminal"),
            categories: get_list(&keys, "Categories"),
            keywords: get_list(&keys, "Keywords"),
            hidden: get_bool(&keys, "NoDisplay"),
            autostart: is_ours(&self.autostart_dir.join(app_id))?,
        })
    }

    /// Save `props` as the user's override of `app_id` (the app's own entry is not touched).
    ///
    /// # Errors
    /// A property is not valid, the app is not installed, or a file cannot be read or written.
    pub fn write(&self, app_id: &str, props: &AppProperties) -> Result<(), OverrideError> {
        validate(props)?;
        let keys = load(&self.original(app_id)?)?;
        for key in LOCALISED {
            // a changed name or icon shows in every language
            let original = get(&keys, key);
            let current = match key {
                "Name" => Some(&props.name),
                "Icon" => Some(&props.icon),
                _ => None,
            };
            if current.is_some_and(|value| *value != original) {
                drop_translations(&keys, key);
            }
        }
        keys.set_string(GROUP, "Name", strip(&props.name));
        if !strip(&props.icon).is_empty() {
            keys.set_string(GROUP, "Icon", strip(&props.icon));
        }
        let exec_line = if props.environment.is_empty() {
            props.command.clone()
        } else {
            let mut words = vec!["env".to_owned()];
            words.extend(props.environment.iter().map(|e| shell_quote(e)));
            words.push(props.command.clone());
            words.join(" ")
        };
        keys.set_string(GROUP, "Exec", &exec_line);
        keys.set_string(GROUP, COMMAND_KEY, &props.command);
        set_list(&keys, ENV_KEY, &props.environment);
        set_or_remove(&keys, "Path", strip(&props.working_folder));
        keys.set_boolean(GROUP, "Terminal", props.terminal);
        set_list(&keys, "Categories", &props.categories);
        drop_translations(&keys, "Keywords");
        set_list(&keys, "Keywords", &props.keywords);
        keys.set_boolean(GROUP, "NoDisplay", props.hidden);
        keys.set_boolean(GROUP, MARKER, true);
        save(&keys, &self.user_dir, &self.override_path(app_id)?)?;
        self.set_autostart(app_id, &keys, props.autostart)
    }

    /// Remove NeoDesk's override and autostart entry: the app shows its original properties again.
    ///
    /// # Errors
    /// Not a desktop file id, or an entry cannot be read or removed.
    pub fn reset(&self, app_id: &str) -> Result<(), OverrideError> {
        for path in [self.override_path(app_id)?, self.autostart_dir.join(check_id(app_id)?)] {
            if is_ours(&path)? {
                remove(&path)?;
            }
        }
        Ok(())
    }

    fn set_autostart(&self, app_id: &str, keys: &KeyFile, on: bool) -> Result<(), OverrideError> {
        let target = self.autostart_dir.join(app_id);
        if !on {
            if is_ours(&target)? {
                remove(&target)?;
            }
            return Ok(());
        }
        if target.exists() && !is_ours(&target)? {
            return Err(OverrideError(format!(
                "{} is the user's own autostart entry; NeoDesk leaves it alone",
                target.display()
            )));
        }
        save(keys, &self.autostart_dir, &target)
    }
}

/// Where a desktop file id can live under applications/ (the desktop entry spec's prefix rule): `a-b-c.desktop`
/// may also be `a/b-c.desktop` or `a/b/c.desktop`.
#[must_use]
pub fn id_paths(app_id: &str) -> Vec<String> {
    let parts: Vec<&str> = app_id.split('-').collect();
    let mut paths = vec![app_id.to_owned()];
    paths.extend((1..parts.len()).map(|i| format!("{}/{}", parts[..i].join("/"), parts[i..].join("-"))));
    paths
}

fn set_or_remove(keys: &KeyFile, key: &str, value: &str) {
    if !value.is_empty() {
        keys.set_string(GROUP, key, value);
    } else if keys_of(keys).iter().any(|k| k == key) {
        let _ = keys.remove_key(GROUP, key); // listed just now: it is there
    }
}

fn drop_translations(keys: &KeyFile, key: &str) {
    let prefix = format!("{key}[");
    for name in keys_of(keys) {
        if name.starts_with(&prefix) {
            let _ = keys.remove_key(GROUP, &name); // listed just now: it is there
        }
    }
}

/// Python's `shlex.quote`.
#[must_use]
pub fn shell_quote(text: &str) -> String {
    if text.is_empty() {
        return "''".to_owned();
    }
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if text.chars().all(safe) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// Why Python's `shlex.split` (POSIX rules, no comments) refuses `command`, if it does.
#[must_use]
pub fn shell_split_error(command: &str) -> Option<&'static str> {
    const NO_CLOSING: &str = "No closing quotation";
    const NO_ESCAPED: &str = "No escaped character";
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if chars.next().is_none() {
                    return Some(NO_ESCAPED);
                }
            }
            '\'' => loop {
                match chars.next() {
                    None => return Some(NO_CLOSING),
                    Some('\'') => break,
                    Some(_) => {}
                }
            },
            '"' => loop {
                match chars.next() {
                    None => return Some(NO_CLOSING),
                    Some('"') => break,
                    Some('\\') => {
                        if chars.next().is_none() {
                            return Some(NO_ESCAPED);
                        }
                    }
                    Some(_) => {}
                }
            },
            _ => {}
        }
    }
    None
}

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn validate(props: &AppProperties) -> Result<(), OverrideError> {
    if strip(&props.name).is_empty() {
        return Err(OverrideError("the app needs a name".to_owned()));
    }
    if strip(&props.command).is_empty() || props.command.contains('\n') {
        return Err(OverrideError("the command is one line, e.g. firefox --new-window %u".to_owned()));
    }
    if let Some(reason) = shell_split_error(&props.command) {
        return Err(OverrideError(format!("the command has unbalanced quotes: {reason}")));
    }
    for entry in &props.environment {
        let valid = entry.split_once('=').is_some_and(|(name, _)| is_env_name(name));
        if !valid {
            return Err(OverrideError(format!("{} is not NAME=value", pyrepr::string(entry))));
        }
    }
    let folder = strip(&props.working_folder);
    let a_folder = Path::new(folder).is_absolute() && Path::new(folder).is_dir();
    if !folder.is_empty() && !a_folder {
        return Err(OverrideError(format!("{folder} is not a folder")));
    }
    for value in props.categories.iter().chain(&props.keywords) {
        if value.contains(';') || value.contains('\n') {
            return Err(OverrideError(format!("{} cannot contain ';'", pyrepr::string(value))));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Viewer\nName[de]=Betrachter\nGenericName=Image viewer\nKeywords=photo;\nKeywords[de]=Foto;\nIcon=viewer\nExec=viewer %f\nPath=/srv\nCategories=Graphics;\n";

    fn store() -> (Overrides, tempfile::TempDir, XdgDirs) {
        let (desktop, home) = crate::settings::structure::desktop();
        let apps = home.path().join("system").join("applications");
        std::fs::create_dir_all(apps.join("kde")).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(apps.join("viewer.desktop"), ENTRY).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(apps.join("kde").join("editor.desktop"), ENTRY.replace("Viewer", "Editor"))
            .unwrap_or_else(|err| panic!("{err}"));
        let dirs = desktop.dirs.clone();
        let roots = vec![home.path().join("nothing"), home.path().join("system")];
        (Overrides::new(&dirs, Some(roots)), home, dirs)
    }

    fn ok<T>(result: Result<T, OverrideError>) -> T {
        result.unwrap_or_else(|err| panic!("{err}"))
    }

    #[test]
    fn the_original_is_read_through_the_prefix_rule() {
        let (store, _home, _dirs) = store();
        let props = ok(store.read("viewer.desktop"));
        assert_eq!(props.command, "viewer %f");
        assert_eq!((props.categories, props.keywords), (vec!["Graphics".to_owned()], vec!["photo".to_owned()]));
        assert_eq!(ok(store.read("kde-editor.desktop")).name, "Editor");
        assert!(!ok(store.modified("viewer.desktop")));
        assert_eq!(id_paths("a-b-c.desktop"), ["a-b-c.desktop", "a/b-c.desktop", "a/b/c.desktop"]);
    }

    #[test]
    fn an_override_is_written_beside_the_original_and_reset_removes_it() {
        let (store, _home, dirs) = store();
        let props = ok(with_value(&ok(store.read("viewer.desktop")), "name", Property::Text("Photos".to_owned())));
        let props = ok(with_value(&props, "environment", Property::List(vec!["A=1".into(), "B=two words".into()])));
        let props = ok(with_value(&props, "autostart", Property::Flag(true)));
        ok(store.write("viewer.desktop", &props));
        let text = std::fs::read_to_string(ok(store.override_path("viewer.desktop"))).unwrap_or_default();
        assert!(text.contains("Exec=env A=1 'B=two words' viewer %f\n"), "{text}");
        assert!(!text.contains("Name[de]"));
        assert!(text.contains("X-NeoDesk-Override=true\n"));
        let auto = dirs.config_home.join("autostart").join("viewer.desktop");
        assert!(ok(is_ours(&auto)));
        assert_eq!(ok(store.read("viewer.desktop")).environment, ["A=1", "B=two words"]);
        ok(store.reset("viewer.desktop"));
        assert!(!auto.exists());
        assert_eq!(ok(store.read("viewer.desktop")).name, "Viewer");
    }

    #[test]
    fn invalid_changes_and_ids_are_refused() {
        let (store, _home, _dirs) = store();
        let props = ok(store.read("viewer.desktop"));
        for (field, value, message) in [
            ("name", Property::Text("  ".into()), "the app needs a name"),
            ("command", Property::Text("'open".into()), "the command has unbalanced quotes: No closing quotation"),
            ("command", Property::Text("open \\".into()), "the command has unbalanced quotes: No escaped character"),
            ("environment", Property::List(vec!["1A=2".into()]), "'1A=2' is not NAME=value"),
            ("keywords", Property::List(vec!["a;b".into()]), "'a;b' cannot contain ';'"),
        ] {
            assert_eq!(
                store.write("viewer.desktop", &ok(with_value(&props, field, value))),
                Err(OverrideError(message.into()))
            );
        }
        assert_eq!(
            with_value(&props, "hidden", Property::Text("yes".into())),
            Err(OverrideError("'hidden' cannot be set to 'yes'".into()))
        );
        assert_eq!(store.read("../x.desktop"), Err(OverrideError("'../x.desktop' is not a desktop file id".into())));
        assert_eq!(store.modified("wine-Notepad++.desktop"), Ok(false), "an odd id is simply not modified");
        assert_eq!(store.read("missing.desktop"), Err(OverrideError("missing.desktop is not installed".into())));
    }

    #[test]
    fn list_items_are_escaped_as_glib_escapes_them() {
        assert_eq!(list_item("a;b\\c"), "a\\;b\\\\c");
        assert_eq!(list_item("  x y"), "\\s\\sx y");
        assert_eq!(list_item("x;  y"), "x\\;\\s\\sy");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
    }
}
