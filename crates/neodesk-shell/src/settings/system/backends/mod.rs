// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The backends of the Display, Power, Lock & login, Notifications, Keyboard & touchpad and Date & time pages.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use neodesk_core::pyrepr;
use neodesk_services::backlight::Backlight;
use neodesk_services::players::Bus;

use crate::settings::controls::{Res, SettingError};
use crate::settings::tools;

pub mod accessibility;
pub mod datetime;
pub mod display;
pub mod fingerprint;
pub mod idle;
pub mod keyboard;
pub mod localtime;
pub mod notifications;
pub mod power;
pub mod printers;
#[cfg(test)]
pub mod test_support;
pub mod updates;
pub mod users;

/// A backlight as the pages use it (the screen's, the keyboard's): read from sysfs, set through logind.
pub trait Light {
    /// The device folder, or None when there is no adjustable light.
    fn device(&self) -> Option<PathBuf>;
    /// The level in percent (None: no adjustable light).
    fn percent(&self) -> Option<i64>;
    /// Set the level.
    ///
    /// # Errors
    /// There is no adjustable light, the level is out of range, or logind did not change it.
    fn set_percent(&self, percent: f64) -> Res<()>;
}

impl<B: Bus> Light for Backlight<B> {
    fn device(&self) -> Option<PathBuf> {
        Backlight::device(self)
    }

    fn percent(&self) -> Option<i64> {
        Backlight::percent(self)
    }

    fn set_percent(&self, percent: f64) -> Res<()> {
        Backlight::set_percent(self, percent).map_err(|err| SettingError(err.0))
    }
}

/// Connects to a bus (the system bus; tests pass a private one).
pub type Connect = Box<dyn Fn() -> Result<gio::DBusConnection, glib::Error>>;

/// The system bus, connected on first use (Settings still opens without one).
pub struct LazyBus {
    connect: Connect,
    connection: RefCell<Option<gio::DBusConnection>>,
}

impl Default for LazyBus {
    fn default() -> Self {
        Self::new(Box::new(|| gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)))
    }
}

impl LazyBus {
    /// The bus `connect` reaches.
    #[must_use]
    pub fn new(connect: Connect) -> Self {
        Self { connect, connection: RefCell::new(None) }
    }

    /// An existing connection.
    #[must_use]
    pub fn of(connection: gio::DBusConnection) -> Self {
        Self {
            connect: Box::new(|| Err(glib::Error::new(gio::IOErrorEnum::Failed, "no bus"))),
            connection: RefCell::new(Some(connection)),
        }
    }

    /// The connection.
    ///
    /// # Errors
    /// The bus is not available.
    pub fn get(&self) -> Res<gio::DBusConnection> {
        if let Some(connection) = self.connection.borrow().as_ref() {
            return Ok(connection.clone());
        }
        let connection = (self.connect)()
            .map_err(|err| SettingError(format!("the system bus is not available: {}", tools::message(&err))))?;
        self.connection.replace(Some(connection.clone()));
        Ok(connection)
    }
}

/// A D-Bus call's timeout in GIO's milliseconds.
#[must_use]
pub fn millis(timeout: std::time::Duration) -> i32 {
    i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX)
}

/// The value inside a `(v)` reply (`Properties.Get`).
#[must_use]
pub fn inner(reply: &glib::Variant) -> glib::Variant {
    let child = reply.child_value(0);
    child.as_variant().unwrap_or(child)
}

/// The `*.conf` files of a folder in Python's sorted `glob("*.conf")` order (hidden files are not matched).
#[must_use]
pub fn conf_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| !name.starts_with('.') && Path::new(name).extension().is_some_and(|e| e == "conf"))
        })
        .collect();
    found.sort();
    found
}

/// A key's value after reading every file in order (folders: their `*.conf` files, sorted), as systemd does.
///
/// A file that cannot be read, or is not UTF-8 text, is skipped.
#[must_use]
pub fn effective(files: &[PathBuf], key: &str) -> Option<String> {
    let mut value = None;
    for entry in files {
        let paths = if entry.is_dir() { conf_files(entry) } else { vec![entry.clone()] };
        for path in paths {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            for line in pyrepr::splitlines(&text) {
                let Some((name, found)) = line.split_once('=') else { continue };
                let comment = pyrepr::lstrip(line).starts_with(['#', ';']);
                if pyrepr::strip(name) == key && !comment {
                    value = Some(pyrepr::strip(found).to_owned());
                }
            }
        }
    }
    value
}

/// Decimal digits as Python's `str(int(digits))` writes them (leading zeros dropped), for values only shown.
#[must_use]
pub fn int_text(digits: &str) -> String {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() { "0".to_owned() } else { trimmed.to_owned() }
}

/// Python's `str.isdigit()` for the decimal digits NeoDesk's files hold.
#[must_use]
pub fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Python's `bytes.read_text()` failing: the error as Python wrote it, for a read error the page shows.
#[must_use]
pub fn os_error(err: &std::io::Error, path: &Path) -> SettingError {
    SettingError(neodesk_core::config_watch::os_error(err, path))
}

/// Read a text file as Python's `read_text(encoding="utf-8")` does (an error when it is not UTF-8).
///
/// # Errors
/// It cannot be read, or is not UTF-8.
pub fn read_text(path: &Path) -> Res<String> {
    std::fs::read_to_string(path).map_err(|err| os_error(&err, path))
}

/// Write a text file as Python's `write_text(encoding="utf-8")` does.
///
/// # Errors
/// It cannot be written.
pub fn write_text(path: &Path, text: &str) -> Res<()> {
    std::fs::write(path, text).map_err(|err| os_error(&err, path))
}

/// `path.parent.mkdir(parents=True, exist_ok=True)`.
///
/// # Errors
/// The folder cannot be made.
pub fn make_parent(path: &Path) -> Res<()> {
    match path.parent() {
        Some(folder) => std::fs::create_dir_all(folder).map_err(|err| os_error(&err, folder)),
        None => Ok(()),
    }
}

/// Copy a file's bytes once, as `backup.write_bytes(path.read_bytes())` does.
///
/// # Errors
/// It cannot be read or the copy cannot be written.
pub fn copy_bytes(from: &Path, to: &Path) -> Res<()> {
    let bytes = std::fs::read(from).map_err(|err| os_error(&err, from))?;
    std::fs::write(to, bytes).map_err(|err| os_error(&err, to))
}

/// `path.with_name(path.name + suffix)`.
#[must_use]
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}
