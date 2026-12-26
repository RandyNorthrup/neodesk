// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Persisted system-tray icon visibility preferences (`$XDG_CONFIG_HOME/neodesk/tray-visibility.toml`, `H137` / `H251`).
//!
//! Background tray apps default cleanly inside `neodesk-bar`'s collapsible chevron hidden-icons
//! drawer. Apps listed in `pinned` stay visible directly in the top bar.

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
    /// Case-insensitive identifiers (canonical SNI `Id`, `wine:<title>`, app title, or `neodesk.onedrive`)
    /// pinned directly visible in the top bar instead of tucked inside the hidden-icons chevron drawer.
    pub pinned: Vec<String>,
    /// Legacy opt-in hidden list retained read-only so older config files deserialize without error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
}

/// Path to `$XDG_CONFIG_HOME/neodesk/tray-visibility.toml`.
#[must_use]
pub fn config_path(dirs: &XdgDirs) -> PathBuf {
    dirs.config_home.join("neodesk").join("tray-visibility.toml")
}

/// Load the list of tray identifiers pinned directly visible in the top bar.
#[must_use]
pub fn load_pinned(dirs: &XdgDirs) -> Vec<String> {
    load_pinned_strict(dirs).unwrap_or_default()
}

/// Strictly load the pinned tray list, treating only `ErrorKind::NotFound` as empty so a malformed or
/// unreadable config file never silently wipes existing user pins on the next write (`M27`).
///
/// # Errors
/// Returns a descriptive error string if the file exists but cannot be read or parsed as TOML.
pub fn load_pinned_strict(dirs: &XdgDirs) -> Result<Vec<String>, String> {
    let path = config_path(dirs);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let cfg: TrayVisibilityConfig = toml::from_str(&raw).map_err(|err| format!("parse {}: {err}", path.display()))?;
    Ok(normalize_list(cfg.pinned))
}

/// Atomically persist `pinned` into `$XDG_CONFIG_HOME/neodesk/tray-visibility.toml` (`0600`).
///
/// # Errors
/// Returns a descriptive error string on filesystem or serialization failure.
pub fn save_pinned(dirs: &XdgDirs, pinned: &[String]) -> Result<(), String> {
    let path = config_path(dirs);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
    }
    let clean = TrayVisibilityConfig { pinned: normalize_list(pinned.to_vec()), hidden: Vec::new() };
    let body = toml::to_string_pretty(&clean).map_err(|e| format!("serialize tray-visibility.toml: {e}"))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, body.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Whether `id` (or optional fallback `title`) is currently pinned visible directly in the top bar.
#[must_use]
pub fn is_pinned(pinned: &[String], id: &str, title: &str) -> bool {
    let id_clean = id.trim();
    let title_clean = title.trim();
    pinned.iter().any(|entry| {
        let e = entry.trim();
        !e.is_empty()
            && ((!id_clean.is_empty() && e.eq_ignore_ascii_case(id_clean))
                || (!title_clean.is_empty() && e.eq_ignore_ascii_case(title_clean)))
    })
}

/// Set whether `id` is pinned visible directly in the top bar and persist immediately. Returns the updated list.
///
/// # Errors
/// Returns a descriptive error string if reading or persisting `tray-visibility.toml` fails.
pub fn set_pinned(dirs: &XdgDirs, id: &str, title: &str, pin: bool) -> Result<Vec<String>, String> {
    set_pinned_aliases(dirs, id, title, &[], pin)
}

/// Like [`set_pinned`], also removing any legacy alias identifiers (such as raw pre-normalization Wine SNI
/// IDs, `L16`) so items pinned under an older key can always be unpinned cleanly.
///
/// # Errors
/// Returns a descriptive error string if reading or persisting `tray-visibility.toml` fails.
pub fn set_pinned_aliases(
    dirs: &XdgDirs,
    id: &str,
    title: &str,
    aliases: &[&str],
    pin: bool,
) -> Result<Vec<String>, String> {
    let canonical = if id.trim().is_empty() { title.trim() } else { id.trim() };
    let mut list = load_pinned_strict(dirs)?;
    list.retain(|entry| {
        let e = entry.trim();
        let matches_main = (!id.trim().is_empty() && e.eq_ignore_ascii_case(id.trim()))
            || (!title.trim().is_empty() && e.eq_ignore_ascii_case(title.trim()));
        let matches_alias = aliases.iter().any(|a| !a.trim().is_empty() && e.eq_ignore_ascii_case(a.trim()));
        !(matches_main || matches_alias)
    });
    if pin && !canonical.is_empty() {
        list.push(canonical.to_owned());
    }
    let clean = normalize_list(list);
    save_pinned(dirs, &clean)?;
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
    fn pins_unpins_and_deduplicates_tray_apps_case_insensitively() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("config"),
            data_home: tmp.path().join("data"),
            state_home: tmp.path().join("state"),
            cache_home: tmp.path().join("cache"),
            runtime_dir: Some(tmp.path().join("run")),
        };

        assert_eq!(load_pinned(&dirs), Vec::<String>::new());
        assert!(!is_pinned(&load_pinned(&dirs), "wine:Stream Deck", "Stream Deck"));

        let pinned = set_pinned(&dirs, "wine:Stream Deck", "Stream Deck", true).expect("pin stream deck");
        assert!(is_pinned(&pinned, "wine:Stream Deck", "Stream Deck"));
        assert!(is_pinned(&pinned, "WINE:STREAM DECK", ""));

        let pinned2 = set_pinned(&dirs, ONEDRIVE_TRAY_ID, "OneDrive", true).expect("pin onedrive");
        assert_eq!(pinned2.len(), 2);
        assert!(is_pinned(&pinned2, ONEDRIVE_TRAY_ID, "OneDrive"));

        let unpinned = set_pinned(&dirs, "wine:Stream Deck", "Stream Deck", false).expect("unpin stream deck");
        assert!(!is_pinned(&unpinned, "wine:Stream Deck", "Stream Deck"));
        assert_eq!(unpinned, vec![ONEDRIVE_TRAY_ID.to_owned()]);
    }
}
