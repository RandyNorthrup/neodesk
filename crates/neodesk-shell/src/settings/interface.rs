// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The desktop-wide GTK interface settings (org.gnome.desktop.interface and friends) and the installed themes
//! (`neodesk.settings.backends.interface`).

use std::path::{Path, PathBuf};

use gio::prelude::*;

use super::controls::{Res, SettingError};

/// GTK's interface settings.
pub const SCHEMA: &str = "org.gnome.desktop.interface";
/// Where the system's icon and cursor themes are.
pub const ICON_ROOTS: [&str; 1] = ["/usr/share/icons"];

/// Reads and writes one `GSettings` schema; every GTK app follows these settings live.
pub struct Interface {
    settings: Option<gio::Settings>,
    schema: String,
}

impl Interface {
    /// The real schema `schema` (its settings unavailable, with a message on use, when it is not installed: the
    /// Python page crashed the warm host then).
    #[must_use]
    pub fn new(schema: &str) -> Self {
        let installed = gio::SettingsSchemaSource::default().and_then(|source| source.lookup(schema, true)).is_some();
        Self { settings: installed.then(|| gio::Settings::new(schema)), schema: schema.to_owned() }
    }

    /// `schema` kept in memory (tests).
    #[must_use]
    pub fn in_memory(schema: &str) -> Self {
        let backend = gio::memory_settings_backend_new();
        Self { settings: Some(gio::Settings::with_backend(schema, &backend)), schema: schema.to_owned() }
    }

    fn settings(&self) -> Res<&gio::Settings> {
        self.settings
            .as_ref()
            .ok_or_else(|| SettingError(format!("the settings schema {} is not installed", self.schema)))
    }

    /// Change `key`; a value its schema does not allow is refused as such, not reported as a lock.
    fn write(&self, key: &str, value: &glib::Variant, shown: &str) -> Res<()> {
        let settings = self.settings()?;
        let schema = settings.settings_schema();
        if let Some(schema) = schema
            && !schema.key(key).range_check(value)
        {
            return Err(SettingError(format!("{shown} is not a valid {key}")));
        }
        settings.set_value(key, value).map_err(|_| SettingError(format!("{key} cannot be changed (it is locked)")))
    }

    /// A string setting.
    ///
    /// # Errors
    /// The schema is not installed.
    pub fn get(&self, key: &str) -> Res<String> {
        Ok(self.settings()?.string(key).to_string())
    }

    /// Change a string setting.
    ///
    /// # Errors
    /// Not a valid value, locked, or the schema is not installed.
    pub fn set(&self, key: &str, value: &str) -> Res<()> {
        self.write(key, &value.to_variant(), &neodesk_core::pyrepr::string(value))
    }

    /// A double setting.
    ///
    /// # Errors
    /// The schema is not installed.
    pub fn get_number(&self, key: &str) -> Res<f64> {
        Ok(self.settings()?.double(key))
    }

    /// Change a double setting.
    ///
    /// # Errors
    /// As [`Self::set`].
    pub fn set_number(&self, key: &str, value: f64) -> Res<()> {
        self.write(key, &value.to_variant(), &neodesk_core::pyrepr::float(value))
    }

    /// An integer setting.
    ///
    /// # Errors
    /// The schema is not installed.
    pub fn get_int(&self, key: &str) -> Res<i32> {
        Ok(self.settings()?.int(key))
    }

    /// Change an integer setting.
    ///
    /// # Errors
    /// As [`Self::set`].
    pub fn set_int(&self, key: &str, value: i32) -> Res<()> {
        self.write(key, &value.to_variant(), &value.to_string())
    }

    /// A boolean setting.
    ///
    /// # Errors
    /// The schema is not installed.
    pub fn get_bool(&self, key: &str) -> Res<bool> {
        Ok(self.settings()?.boolean(key))
    }

    /// Change a boolean setting.
    ///
    /// # Errors
    /// As [`Self::set`].
    pub fn set_bool(&self, key: &str, value: bool) -> Res<()> {
        self.write(key, &value.to_variant(), if value { "True" } else { "False" })
    }
}

fn theme_dirs(home_data: &Path, home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![home_data.join("icons"), home.join(".icons")];
    roots.extend(ICON_ROOTS.iter().map(PathBuf::from));
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for entry in entries {
            let name = entry.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
            if entry.is_dir() && !found.iter().any(|(n, _)| *n == name) {
                found.push((name, entry));
            }
        }
    }
    found.into_iter().map(|(_, path)| path).collect()
}

/// Installed icon themes (folders with an index.theme listing icon directories).
#[must_use]
pub fn icon_themes(home_data: &Path, home: &Path) -> Vec<String> {
    theme_dirs(home_data, home)
        .into_iter()
        .filter(|folder| {
            let index = folder.join("index.theme");
            index.is_file()
                && std::fs::read(&index).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains("Directories="))
        })
        .filter_map(|folder| folder.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect()
}

/// Installed cursor themes (folders with a cursors/ subfolder).
#[must_use]
pub fn cursor_themes(home_data: &Path, home: &Path) -> Vec<String> {
    theme_dirs(home_data, home)
        .into_iter()
        .filter(|folder| folder.join("cursors").is_dir())
        .filter_map(|folder| folder.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect()
}
