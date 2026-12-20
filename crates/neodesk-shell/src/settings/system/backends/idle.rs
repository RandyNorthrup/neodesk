// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What happens when the computer is idle or goes to sleep: NeoDesk's native idle configuration
//! (`$XDG_CONFIG_HOME/neodesk/idle.toml`), watched live by [`crate::idle::IdleManager`].
//!
//! Shared by the Power page (screen off, sleep) and the Lock & login page (lock after idle, lock on suspend).

use std::path::{Path, PathBuf};

pub use neodesk_services::idle::{CONFIG_FILE as CONFIG_NAME, IdleSettings, MAX_MINUTES};

use crate::settings::controls::{Res, SettingError};

/// Reads and writes NeoDesk's native idle configuration (`$XDG_CONFIG_HOME/neodesk/idle.toml`).
pub struct Idle {
    /// Path to `idle.toml`.
    pub path: PathBuf,
}

impl Idle {
    /// Open the idle configuration under `config_home` (`$XDG_CONFIG_HOME/neodesk/idle.toml`).
    #[must_use]
    pub fn new(config_home: &Path) -> Self {
        Self { path: config_home.join("neodesk").join(CONFIG_NAME) }
    }

    /// Current idle settings (`IdleSettings::OFF` when the file does not exist yet).
    ///
    /// # Errors
    /// The file exists but is not UTF-8 or does not parse as valid idle settings.
    pub fn read(&self) -> Res<IdleSettings> {
        IdleSettings::read_file(&self.path).map_err(SettingError)
    }

    /// Validate and atomically save `settings` (the resident [`crate::idle::IdleManager`] reloads on change).
    ///
    /// # Errors
    /// A timeout is out of range or the file cannot be written.
    pub fn write(&self, settings: &IdleSettings) -> Res<()> {
        IdleSettings::write_file(&self.path, settings).map_err(SettingError)
    }
}
