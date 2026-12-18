// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Persisted system-tray icon visibility preferences (`$XDG_CONFIG_HOME/neodesk/tray-visibility.toml`, `H137`).
//!
//! Tracks which background/resident tray apps are tucked into `neodesk-bar`'s collapsible `^`
//! hidden-icons overflow popout rather than pinned directly in the top bar.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use neodesk_core::paths::XdgDirs;
use serde::{Deserialize, Serialize};

/// Canonical tray identifier for NeoDesk's built-in Microsoft `OneDrive` & cloud backup indicator.
pub const ONEDRIVE_TRAY_ID: &str = "neodesk.onedrive";

/// On-disk TOML schema for `$XDG_CONFIG_HOME/neodesk/tray-visibility.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrayVisibilityConfig {
    /// Case-insensitive identifiers (SNI `Id`, app title, or `neodesk.onedrive`) tucked into the bar's `^` overflow.
    pub hidden: Vec<String>,
}

/// Path to `$XDG_CONFIG_HOME/neodesk/tray-visibility.toml`.
#[must_use]
pub fn config_path(dirs: &XdgDirs) -> PathBuf {
    dirs.config_home.join("neodesk").join("tray-visibility.toml")
}

/// Load the list of hidden tray identifiers, returning an empty list if unset or unreadable.
#[must_use]
pub fn load_hidden(dirs: &XdgDirs) -> Vec<String> {
    fs::read_to_string(config_path(dirs))
        .ok()
        .and_then(|raw| toml::from_str::<TrayVisibilityConfig>(&raw).ok())
        .map_or_else(Vec::new, |cfg| normalize_list(cfg.hidden))
}

/// Atomically persist `hidden` into `$XDG_CONFIG_HOME/neodesk/tray-visibility.toml` (`0600`).
///
/// # Errors
/// Returns a descriptive error string on filesystem or serialization failure.
pub fn save_hidden(dirs: &XdgDirs, hidden: &[String]) -> Result<(), String> {
    let path = config_path(dirs);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
    }
    let clean = TrayVisibilityConfig { hidden: normalize_list(hidden.to_vec()) };
    let body = toml::to_string_pretty(&clean).map_err(|e| format!("serialize tray-visibility.toml: {e}"))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, body.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Whether `id` (or optional fallback `title`) is currently hidden into the bar's `^` overflow popout.
#[must_use]
pub fn is_hidden(hidden: &[String], id: &str, title: &str) -> bool {
    let id_clean = id.trim();
    let title_clean = title.trim();
    hidden.iter().any(|entry| {
        let e = entry.trim();
        !e.is_empty()
            && ((!id_clean.is_empty() && e.eq_ignore_ascii_case(id_clean))
                || (!title_clean.is_empty() && e.eq_ignore_ascii_case(title_clean)))
    })
}

/// Set whether `id` is hidden in the bar overflow and persist immediately. Returns the updated list.
///
/// # Errors
/// Returns a descriptive error string if persisting `tray-visibility.toml` fails.
pub fn set_hidden(dirs: &XdgDirs, id: &str, title: &str, hide: bool) -> Result<Vec<String>, String> {
    let canonical = if id.trim().is_empty() { title.trim() } else { id.trim() };
    let mut list = load_hidden(dirs);
    list.retain(|entry| {
        let e = entry.trim();
        !(e.eq_ignore_ascii_case(id.trim()) || (!title.trim().is_empty() && e.eq_ignore_ascii_case(title.trim())))
    });
    if hide && !canonical.is_empty() {
        list.push(canonical.to_owned());
    }
    let clean = normalize_list(list);
    save_hidden(dirs, &clean)?;
    Ok(clean)
}

fn normalize_list(raw: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() || out.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            continue;
        }
        out.push(trimmed.to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_unhides_and_deduplicates_tray_apps_case_insensitively() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("config"),
            data_home: tmp.path().join("data"),
            state_home: tmp.path().join("state"),
            cache_home: tmp.path().join("cache"),
            runtime_dir: Some(tmp.path().join("run")),
        };

        assert_eq!(load_hidden(&dirs), Vec::<String>::new());
        let hidden = set_hidden(&dirs, ONEDRIVE_TRAY_ID, "OneDrive", true).expect("hide onedrive");
        assert!(is_hidden(&hidden, ONEDRIVE_TRAY_ID, "OneDrive"));
        assert!(is_hidden(&hidden, "NEODESK.ONEDRIVE", ""));

        let hidden2 = set_hidden(&dirs, "ost-desktop", "Open Source Teams", true).expect("hide ost");
        assert_eq!(hidden2.len(), 2);
        assert!(is_hidden(&hidden2, "ost-desktop", "Open Source Teams"));

        let unhidden = set_hidden(&dirs, ONEDRIVE_TRAY_ID, "OneDrive", false).expect("unhide onedrive");
        assert!(!is_hidden(&unhidden, ONEDRIVE_TRAY_ID, "OneDrive"));
        assert_eq!(unhidden, vec!["ost-desktop".to_owned()]);
    }
}
