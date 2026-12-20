// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native lock screen configuration (`$XDG_CONFIG_HOME/neodesk/lock.toml`), shared by `neodesk-lock`
//! and `Settings → Lock & login`.

use std::fs;
use std::path::Path;

/// Lock configuration filename under `$XDG_CONFIG_HOME/neodesk/`.
pub const CONFIG_FILE: &str = "lock.toml";
const HEADER: &str = "# Written by NeoDesk Settings (Lock & login). Change it there.";

/// User-configurable lock screen settings stored in `$XDG_CONFIG_HOME/neodesk/lock.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockConfig {
    /// Optional lock screen wallpaper path (empty = follow desktop wallpaper / theme background).
    pub image: String,
    /// Enable concurrent `fprintd` / Touch ID verification alongside password entry.
    pub fingerprint: bool,
}

impl Default for LockConfig {
    fn default() -> Self {
        Self { image: String::new(), fingerprint: true }
    }
}

impl LockConfig {
    /// Render deterministic TOML for `lock.toml`.
    #[must_use]
    pub fn render_toml(&self) -> String {
        let escaped = self.image.replace('\\', "\\\\").replace('"', "\\\"");
        format!("{HEADER}\nimage = \"{escaped}\"\nfingerprint = {}\n", self.fingerprint)
    }

    /// Parse `lock.toml` strictly (rejecting unknown keys or invalid types).
    ///
    /// # Errors
    /// Invalid TOML or unexpected fields.
    pub fn parse_toml(text: &str) -> Result<Self, String> {
        let table: toml::Table = text.parse().map_err(|err| format!("invalid lock configuration: {err}"))?;
        let mut cfg = Self::default();
        for (key, value) in table {
            match key.as_str() {
                "image" => {
                    let s = value.as_str().ok_or_else(|| "lock.toml: image must be a string".to_owned())?;
                    s.trim().clone_into(&mut cfg.image);
                }
                "fingerprint" => {
                    cfg.fingerprint =
                        value.as_bool().ok_or_else(|| "lock.toml: fingerprint must be a boolean".to_owned())?;
                }
                other => return Err(format!("lock.toml: unknown key '{other}'")),
            }
        }
        Ok(cfg)
    }

    /// Read `lock.toml` (missing file returns [`LockConfig::default`]).
    ///
    /// # Errors
    /// The file exists but cannot be read, is not UTF-8, or fails to parse.
    pub fn read_file(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", path.display()))?;
                Self::parse_toml(&text)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("could not read {}: {err}", path.display())),
        }
    }

    /// Atomically write `lock.toml`.
    ///
    /// # Errors
    /// Parent directory cannot be created or the file cannot be written.
    pub fn write_file(path: &Path, config: &Self) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("could not create {}: {err}", parent.display()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, config.render_toml()).map_err(|err| format!("could not write {}: {err}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            format!("could not replace {}: {err}", path.display())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip_and_strict_parsing() {
        let cfg = LockConfig { image: "/home/u/Pictures/lock.png".to_owned(), fingerprint: false };
        let rendered = cfg.render_toml();
        assert_eq!(LockConfig::parse_toml(&rendered), Ok(cfg));
        assert_eq!(LockConfig::parse_toml(""), Ok(LockConfig::default()));
        assert!(LockConfig::parse_toml("bogus = true\n").is_err());
    }
}
