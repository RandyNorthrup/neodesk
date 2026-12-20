// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Default apps by role and by file type (`neodesk.settings.backends.default_apps`).
//!
//! Kept in `~/.config/mimeapps.list` (the standard place, so every app respects it; GIO reads it back) and the
//! terminal in `~/.config/xdg-terminals.list` (xdg-terminal-exec's list). Only the chosen types' lines in [Default
//! Applications] are written: GIO's own setters also add the app to [Added Associations], reset drops the user's
//! associations of the type from every group, and their rewrite loses the file's comments.

use std::io;
use std::path::{Path, PathBuf};

use gio::prelude::*;
use gio_unix::DesktopAppInfo;
use indexmap::IndexMap;
use neodesk_core::process::python_os_error;
use neodesk_core::pyrepr::{splitlines, splitlines_keepends, strip};

use crate::dock::pins::{self, TERMINAL_CATEGORY, TERMINALS_LIST};
use crate::settings::controls::{Res, SettingError};

/// The user's default apps, where GIO reads them.
pub const MIMEAPPS: &str = "mimeapps.list";
/// The group of the defaults.
pub const DEFAULTS_GROUP: &str = "Default Applications";

/// A kind of app; its first file type decides which apps qualify, every type gets the same default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Role {
    /// Its key.
    pub key: &'static str,
    /// Its label.
    pub label: &'static str,
    /// Its file types.
    pub types: &'static [&'static str],
}

const fn role(key: &'static str, label: &'static str, types: &'static [&'static str]) -> Role {
    Role { key, label, types }
}

/// The roles set through file types, in the page's order.
pub const ROLES: [Role; 12] = [
    role("web", "Web browser", &["x-scheme-handler/https", "x-scheme-handler/http", "text/html"]),
    role("mail", "Mail", &["x-scheme-handler/mailto"]),
    role("calendar", "Calendar", &["text/calendar"]),
    role("music", "Music", &["audio/mpeg", "audio/flac", "audio/ogg", "audio/x-wav", "audio/mp4"]),
    role("video", "Video", &["video/mp4", "video/x-matroska", "video/webm", "video/quicktime"]),
    role("images", "Images", &["image/png", "image/jpeg", "image/gif", "image/webp", "image/svg+xml"]),
    role("pdf", "PDF", &["application/pdf"]),
    role(
        "documents",
        "Documents",
        &[
            "application/vnd.oasis.opendocument.text",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ],
    ),
    role("text", "Text editor", &["text/plain"]),
    role("code", "Code editor", &["text/x-python", "application/x-shellscript", "text/x-csrc", "application/json"]),
    role("files", "File manager", &["inode/directory"]),
    role(
        "archives",
        "Archives",
        &["application/zip", "application/x-tar", "application/x-7z-compressed", "application/gzip"],
    ),
];
/// The terminal: kept in xdg-terminals.list, not by file type.
pub const TERMINAL: Role = role("terminal", "Terminal", &[]);

/// The defaults to change, in order: a type mapped to an app id, or to None to remove its default (Python's
/// insertion-ordered dict: a type given twice keeps its first place and its last value).
pub type Choices = IndexMap<String, Option<String>>;

/// Every type of `types` mapped to None (Python's `dict.fromkeys`).
#[must_use]
pub fn removals<S: AsRef<str>>(types: &[S]) -> Choices {
    types.iter().map(|t| (t.as_ref().to_owned(), None)).collect()
}

/// The group a `[Group]` header line opens (None: not a header).
fn group_of(line: &str) -> Option<&str> {
    let text = strip(line);
    (text.starts_with('[') && text.ends_with(']')).then(|| text.get(1..text.len() - 1).unwrap_or(""))
}

/// The key of a `key=value` line (None: a comment, blank line or header).
fn key_of(line: &str) -> Option<&str> {
    let text = strip(line);
    if text.is_empty() || text.starts_with('#') || text.starts_with('[') || !text.contains('=') {
        return None;
    }
    Some(strip(text.split_once('=').map_or(text, |(key, _)| key)))
}

/// mimeapps.list `text` with only the [Default Applications] lines of `choices`' types changed.
///
/// A type mapped to an app id gets `type=app` (in place of its old line, else at the end of the group); a type mapped
/// to None loses its line. Every other line (other groups, other types, comments, blank lines) is kept as it was,
/// byte for byte.
#[must_use]
pub fn with_defaults(text: &str, choices: &Choices) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut placed: Vec<&str> = Vec::new();
    let mut group: Option<&str> = None;
    let mut left_first_defaults = false;
    let mut insert_at: Option<usize> = None; // after the last line of the first [Default Applications] group
    for line in splitlines_keepends(text) {
        if let Some(header) = group_of(line) {
            left_first_defaults = left_first_defaults || group == Some(DEFAULTS_GROUP);
            group = Some(header);
        }
        let in_first = group == Some(DEFAULTS_GROUP) && !left_first_defaults;
        let key = if group == Some(DEFAULTS_GROUP) { key_of(line) } else { None };
        if let Some((key, app_id)) = key.and_then(|key| choices.get_key_value(key)) {
            if let Some(app_id) = app_id
                && !placed.contains(&key.as_str())
            {
                kept.push(format!("{key}={app_id}\n"));
                placed.push(key);
                if in_first {
                    insert_at = Some(kept.len());
                }
            }
            continue;
        }
        kept.push(line.to_owned());
        if in_first && !strip(line).is_empty() {
            insert_at = Some(kept.len());
        }
    }
    let mut new: Vec<String> = choices
        .iter()
        .filter_map(|(key, app_id)| app_id.as_ref().filter(|_| !placed.contains(&key.as_str())).map(|a| (key, a)))
        .map(|(key, app_id)| format!("{key}={app_id}\n"))
        .collect();
    if new.is_empty() {
        return kept.concat();
    }
    let insert_at = insert_at.unwrap_or_else(|| {
        // no [Default Applications] group yet: a new one at the end
        let mut head = Vec::new();
        if kept.last().is_some_and(|last| !strip(last).is_empty()) {
            head.push("\n".to_owned());
        }
        head.push(format!("[{DEFAULTS_GROUP}]\n"));
        new.splice(0..0, head);
        kept.len()
    });
    let mut head = kept[..insert_at].to_vec();
    if let Some(last) = head.last_mut()
        && !last.ends_with('\n')
    {
        last.push('\n'); // the file's last line had no line break
    }
    [head, new, kept[insert_at..].to_vec()].concat().concat()
}

/// The terminal list `text` with `app_id` first (the other entries kept, stripped, in order, without blank lines).
#[must_use]
pub fn with_terminal(text: &str, app_id: &str) -> String {
    let others = splitlines(text).into_iter().map(strip).filter(|line| !line.is_empty() && *line != app_id);
    let lines: Vec<&str> = std::iter::once(app_id).chain(others).collect();
    lines.join("\n") + "\n"
}

/// Python's `UnicodeDecodeError` message for bytes that are not UTF-8.
#[must_use]
pub fn decode_error(bytes: &[u8], err: std::str::Utf8Error) -> String {
    let start = err.valid_up_to();
    let (length, reason) = match err.error_len() {
        None => (bytes.len() - start, "unexpected end of data"),
        Some(1) if matches!(bytes[start], 0x80..=0xc1 | 0xf5..=0xff) => (1, "invalid start byte"),
        Some(length) => (length, "invalid continuation byte"),
    };
    if length == 1 {
        format!("'utf-8' codec can't decode byte 0x{:02x} in position {start}: {reason}", bytes[start])
    } else {
        format!("'utf-8' codec can't decode bytes in position {start}-{}: {reason}", start + length - 1)
    }
}

/// A text file as Python's `read_text(encoding="utf-8")` reads it: universal newlines (`\r\n` and `\r` become
/// `\n`); None when it does not exist.
///
/// # Errors
/// It cannot be read, or it is not UTF-8 (Python's messages).
pub fn read_text(path: &Path) -> Result<Option<String>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(python_os_error(&err, &path.to_string_lossy())),
    };
    let text = std::str::from_utf8(&bytes).map_err(|err| decode_error(&bytes, err))?;
    Ok(Some(text.replace("\r\n", "\n").replace('\r', "\n")))
}

fn os_error(err: &io::Error, path: &Path) -> SettingError {
    SettingError(python_os_error(err, &path.to_string_lossy()))
}

/// What the Default apps page reads and changes (tests give a fake).
pub trait Defaults {
    /// (id, name) of the apps that can fill `role`.
    fn role_apps(&self, role: &Role) -> Vec<(String, String)>;
    /// The app filling `role` ("" for none).
    fn role_default(&self, role: &Role) -> String;
    /// Use `app_id` for every type of `role` it can open.
    ///
    /// # Errors
    /// It cannot fill the role, or the choice cannot be saved.
    fn set_role(&self, role: &Role, app_id: &str) -> Res<()>;
    /// Back to the system defaults for `role`.
    ///
    /// # Errors
    /// The choice cannot be saved.
    fn reset_role(&self, role: &Role) -> Res<()>;
    /// Registered file types matching `query`, at most `limit`.
    fn file_types(&self, query: &str, limit: usize) -> Vec<String>;
    /// (id, name) of the apps that open `content_type`.
    fn capable(&self, content_type: &str) -> Vec<(String, String)>;
    /// The app id that opens `content_type` ("" for none).
    fn default(&self, content_type: &str) -> String;
    /// Open `content_type` with `app_id`.
    ///
    /// # Errors
    /// It cannot open the type, or the choice cannot be saved.
    fn set_default(&self, content_type: &str, app_id: &str) -> Res<()>;
    /// Back to the system's default for `content_type`.
    ///
    /// # Errors
    /// The choice cannot be saved.
    fn reset(&self, content_type: &str) -> Res<()>;
    /// Reset every type in `content_types` (and the terminal); how many there were.
    ///
    /// # Errors
    /// The choices cannot be saved.
    fn reset_all(&self, content_types: &[String]) -> Res<usize>;
    /// An app's name (its id when it is not installed).
    fn app_name(&self, app_id: &str) -> String;
}

fn sorted_by_name(mut apps: Vec<(String, String)>) -> Vec<(String, String)> {
    apps.sort_by_cached_key(|(_, name)| neodesk_indexer::store::lower(name));
    apps
}

/// Reads and sets default apps for the user.
pub struct DefaultApps {
    mimeapps: PathBuf,
    terminals: PathBuf,
}

impl DefaultApps {
    /// `config_home` holds mimeapps.list (where GIO reads the user's choices) and xdg-terminals.list.
    #[must_use]
    pub fn new(config_home: &Path) -> Self {
        Self { mimeapps: config_home.join(MIMEAPPS), terminals: config_home.join(TERMINALS_LIST) }
    }

    /// Set (app id) or remove (None) the user's default for each type, leaving the rest of mimeapps.list as is.
    fn change_defaults(&self, choices: &Choices) -> Res<()> {
        let text = read_text(&self.mimeapps)
            .map_err(|err| SettingError(format!("{} cannot be read: {err}", self.mimeapps.display())))?
            .unwrap_or_default();
        let changed = with_defaults(&text, choices);
        if changed == text {
            return Ok(());
        }
        // WORKAROUND for GIO: it caches mimeapps.list and re-reads it at once only after one of its own setters
        // (another program's write is noticed later, through a file monitor, so reading the default straight after
        // writing the file returned the old one about one time in ten). One GIO reset of a chosen type runs first to
        // drop that cache; the file is then replaced with the wanted text, which GIO reads on its next lookup. (Only
        // for the file GIO reads: GIO's reset writes the mimeapps.list of its own config folder.)
        if self.mimeapps == glib::user_config_dir().join(MIMEAPPS)
            && let Some(first) = choices.keys().next()
        {
            gio::AppInfo::reset_type_associations(first);
        }
        neodesk_core::paths::write_atomic(&self.mimeapps, &changed).map_err(|err| {
            SettingError(format!(
                "the default was not saved: {}",
                python_os_error(&err, &self.mimeapps.to_string_lossy())
            ))
        })
    }

    fn capable_ids(&self, content_type: &str) -> Vec<String> {
        self.capable(content_type).into_iter().map(|(id, _)| id).collect()
    }

    /// The preferred terminal (the first entry of xdg-terminals.list), or "".
    #[must_use]
    pub fn terminal(&self) -> String {
        self.terminals.parent().map_or_default(pins::preferred_terminal)
    }

    /// Prefer `app_id` as the terminal.
    ///
    /// # Errors
    /// It is not a terminal, or the list cannot be written.
    pub fn set_terminal(&self, app_id: &str) -> Res<()> {
        if !self.role_apps(&TERMINAL).iter().any(|(id, _)| id == app_id) {
            return Err(SettingError(format!("{app_id} is not a terminal")));
        }
        let text = read_text(&self.terminals).ok().flatten().unwrap_or_default();
        if let Some(folder) = self.terminals.parent() {
            std::fs::create_dir_all(folder).map_err(|err| os_error(&err, folder))?;
        }
        std::fs::write(&self.terminals, with_terminal(&text, app_id)).map_err(|err| os_error(&err, &self.terminals))
    }

    fn forget_terminal(&self) -> Res<()> {
        match std::fs::remove_file(&self.terminals) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(os_error(&err, &self.terminals)),
            _ => Ok(()),
        }
    }
}

/// The installed app with this id (None: not installed).
fn desktop_info(app_id: &str) -> Option<DesktopAppInfo> {
    DesktopAppInfo::new(app_id)
}

impl Defaults for DefaultApps {
    fn role_apps(&self, role: &Role) -> Vec<(String, String)> {
        if *role != TERMINAL {
            return self.capable(role.types[0]);
        }
        let apps = gio::AppInfo::all()
            .into_iter()
            .filter_map(|info| info.downcast::<DesktopAppInfo>().ok())
            .filter(|info| {
                info.categories().is_some_and(|c| c.split(';').any(|category| category == TERMINAL_CATEGORY))
            })
            .map(|info| (info.id().map_or_default(|id| id.to_string()), info.display_name().to_string()))
            .collect();
        sorted_by_name(apps)
    }

    fn role_default(&self, role: &Role) -> String {
        if *role == TERMINAL { self.terminal() } else { self.default(role.types[0]) }
    }

    fn set_role(&self, role: &Role, app_id: &str) -> Res<()> {
        if *role == TERMINAL {
            return self.set_terminal(app_id);
        }
        self.set_default(role.types[0], app_id)?;
        for content_type in &role.types[1..] {
            if self.capable_ids(content_type).iter().any(|id| id == app_id) {
                self.set_default(content_type, app_id)?;
            }
        }
        Ok(())
    }

    fn reset_role(&self, role: &Role) -> Res<()> {
        if *role == TERMINAL {
            return self.forget_terminal();
        }
        self.change_defaults(&removals(role.types))
    }

    fn file_types(&self, query: &str, limit: usize) -> Vec<String> {
        let query = neodesk_indexer::store::lower(query);
        let words = neodesk_indexer::store::words(&query);
        let mut registered: Vec<String> = gio::content_types_get_registered().iter().map(ToString::to_string).collect();
        registered.sort();
        let mut found = Vec::new();
        for content_type in registered {
            let text = neodesk_indexer::store::lower(&format!(
                "{content_type} {}",
                gio::content_type_get_description(&content_type)
            ));
            if words.iter().all(|w| text.contains(w)) {
                found.push(content_type);
                if found.len() >= limit {
                    break;
                }
            }
        }
        found
    }

    fn capable(&self, content_type: &str) -> Vec<(String, String)> {
        let mut found: IndexMap<String, String> = IndexMap::new();
        for info in gio::AppInfo::all_for_type(content_type) {
            if let Some(id) = info.id().filter(|id| !id.is_empty()) {
                found.insert(id.to_string(), info.display_name().to_string());
            }
        }
        sorted_by_name(found.into_iter().collect())
    }

    fn default(&self, content_type: &str) -> String {
        gio::AppInfo::default_for_type(content_type, false)
            .and_then(|info| info.id())
            .map_or_default(|id| id.to_string())
    }

    fn set_default(&self, content_type: &str, app_id: &str) -> Res<()> {
        if desktop_info(app_id).is_none() || !self.capable_ids(content_type).iter().any(|id| id == app_id) {
            return Err(SettingError(format!("{app_id} cannot open {content_type}")));
        }
        self.change_defaults(&[(content_type.to_owned(), Some(app_id.to_owned()))].into_iter().collect())
    }

    fn reset(&self, content_type: &str) -> Res<()> {
        self.change_defaults(&removals(&[content_type]))
    }

    fn reset_all(&self, content_types: &[String]) -> Res<usize> {
        self.change_defaults(&removals(content_types))?;
        self.forget_terminal()?;
        Ok(content_types.len())
    }

    fn app_name(&self, app_id: &str) -> String {
        desktop_info(app_id).map_or_else(|| app_id.to_owned(), |info| info.display_name().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIMEAPPS_TEXT: &str = "# my defaults\n[Default Applications]\nx-scheme-handler/steam=steam.desktop\nimage/png = viewer-one.desktop\napplication/x-foo=foo.desktop;\n\n[Added Associations]\nimage/png=viewer-two.desktop;viewer-one.desktop;\ntext/plain=editor.desktop;\n\n[Removed Associations]\nimage/jpeg=viewer-two.desktop;\n";

    fn choose(pairs: &[(&str, Option<&str>)]) -> Choices {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), v.map(str::to_owned))).collect()
    }

    #[test]
    fn only_the_chosen_default_lines_change() {
        let changed = with_defaults(MIMEAPPS_TEXT, &choose(&[("image/png", Some("viewer-two.desktop"))]));
        assert_eq!(
            changed,
            MIMEAPPS_TEXT.replace("image/png = viewer-one.desktop\n", "image/png=viewer-two.desktop\n")
        );
        let added = with_defaults(MIMEAPPS_TEXT, &choose(&[("text/plain", Some("editor.desktop"))]));
        assert_eq!(added, MIMEAPPS_TEXT.replace("foo.desktop;\n", "foo.desktop;\ntext/plain=editor.desktop\n"));
        let removed = with_defaults(MIMEAPPS_TEXT, &choose(&[("image/png", None), ("audio/flac", None)]));
        assert_eq!(removed, MIMEAPPS_TEXT.replace("image/png = viewer-one.desktop\n", ""));
        assert_eq!(
            with_defaults("", &choose(&[("image/png", Some("v.desktop"))])),
            "[Default Applications]\nimage/png=v.desktop\n"
        );
        assert_eq!(
            with_defaults("[Added Associations]\nimage/png=v.desktop;", &choose(&[("image/png", Some("v.desktop"))])),
            "[Added Associations]\nimage/png=v.desktop;\n\n[Default Applications]\nimage/png=v.desktop\n"
        );
    }

    #[test]
    fn resetting_every_role_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(dir.path().join(MIMEAPPS), MIMEAPPS_TEXT).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(dir.path().join(TERMINALS_LIST), "kitty.desktop\n").unwrap_or_else(|err| panic!("{err}"));
        let backend = DefaultApps::new(dir.path());
        let types: Vec<String> = ROLES.iter().flat_map(|r| r.types.iter().map(|t| (*t).to_owned())).collect();
        assert_eq!(backend.reset_all(&types), Ok(types.len()));
        let text = std::fs::read_to_string(dir.path().join(MIMEAPPS)).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(text, MIMEAPPS_TEXT.replace("image/png = viewer-one.desktop\n", ""));
        assert!(!dir.path().join(TERMINALS_LIST).exists());
        std::fs::remove_file(dir.path().join(MIMEAPPS)).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(backend.reset_role(&ROLES[0]), Ok(()));
        assert!(!dir.path().join(MIMEAPPS).exists(), "nothing to reset: no file is made");
    }

    #[test]
    fn a_file_that_is_not_text_is_reported_as_python_reports_it() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(dir.path().join(MIMEAPPS), b"[Default Applications]\n\xff\n")
            .unwrap_or_else(|err| panic!("{err}"));
        let backend = DefaultApps::new(dir.path());
        let path = dir.path().join(MIMEAPPS);
        assert_eq!(
            backend.reset("image/png"),
            Err(SettingError(format!(
                "{} cannot be read: 'utf-8' codec can't decode byte 0xff in position 23: invalid start byte",
                path.display()
            )))
        );
    }
}
