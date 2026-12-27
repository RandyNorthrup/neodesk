// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The launcher: a glass search pill that finds apps, files, folders, websites and sums.

use std::path::Path;

use neodesk_core::desktop_entries::App;
use neodesk_core::restrictions::{AccountRestrictions, normalize_app_id};

pub mod calculator;
pub mod convert;
pub mod ranking;
pub mod web;
pub mod window;

/// Desktop IDs that must always remain available to restricted accounts (Settings so users can inspect
/// their own account details, and the core NeoDesk desktop shell).
#[must_use]
pub fn is_always_allowed_app(app_id: &str) -> bool {
    let norm = normalize_app_id(app_id);
    matches!(norm.as_str(), "org.neodesk.settings" | "neodesk-settings" | "org.neodesk.shell" | "neodesk-shell")
}

/// Whether an application (`app_id` and optional executable basename) may appear and launch under `policy`.
#[must_use]
pub fn is_app_permitted(policy: &AccountRestrictions, app_id: &str, exec: Option<&str>) -> bool {
    if !policy.enabled || is_always_allowed_app(app_id) {
        return true;
    }
    let exec_opt = exec.filter(|e| !e.trim().is_empty());
    policy.is_app_allowed(app_id, exec_opt)
}

/// Filter `apps` to only those permitted under `policy`.
#[must_use]
pub fn filter_permitted_apps(apps: &[App], policy: &AccountRestrictions) -> Vec<App> {
    if !policy.enabled {
        return apps.to_vec();
    }
    apps.iter()
        .filter(|app| {
            let exec = (!app.executable.is_empty()).then_some(app.executable.as_str());
            is_app_permitted(policy, &app.id, exec)
        })
        .cloned()
        .collect()
}

/// Map app-launching launcher quick action IDs to their corresponding desktop application IDs.
#[must_use]
pub fn quick_action_app_id(action_id: &str) -> Option<&'static str> {
    match action_id {
        "store" => Some("org.neodesk.AppStore"),
        "terminal" => Some("org.neodesk.Terminal"),
        "edit" => Some("org.neodesk.Editor"),
        "camera" => Some("org.neodesk.Camera"),
        "player" => Some("org.neodesk.MediaPlayer"),
        "task-manager" => Some("org.neodesk.TaskManager"),
        "devices" => Some("org.neodesk.DeviceManager"),
        "settings" => Some("org.neodesk.Settings"),
        _ => None,
    }
}

/// Whether a launcher quick action (`"terminal"`, `"camera"`, `"settings"`, …) is permitted under `policy`.
#[must_use]
pub fn is_quick_action_permitted(policy: &AccountRestrictions, action_id: &str) -> bool {
    if !policy.enabled {
        return true;
    }
    if action_id == "camera" && !policy.hardware.allow_camera {
        return false;
    }
    if let Some(app_id) = quick_action_app_id(action_id) {
        return is_app_permitted(policy, app_id, None);
    }
    true
}

/// Whether `path` (and its canonicalized target, if any) is permitted under `policy`.
#[must_use]
pub fn is_path_permitted(policy: &AccountRestrictions, path: &Path) -> bool {
    if !policy.enabled {
        return true;
    }
    if !policy.is_path_allowed(path) {
        return false;
    }
    if let Ok(canon) = std::fs::canonicalize(path)
        && !policy.is_path_allowed(&canon)
    {
        return false;
    }
    true
}

/// Filter launcher result sections to enforce active app, quick-action, and path restrictions.
#[must_use]
pub fn filter_sections_for_policy(sections: ranking::Sections, policy: &AccountRestrictions) -> ranking::Sections {
    if !policy.enabled {
        return sections;
    }
    sections
        .into_iter()
        .filter_map(|(title, rows)| {
            let kept: Vec<ranking::Row> = rows
                .into_iter()
                .filter(|row| match row.kind {
                    ranking::Kind::Action => is_quick_action_permitted(policy, &row.target),
                    ranking::Kind::Dir | ranking::Kind::File => is_path_permitted(policy, Path::new(&row.target)),
                    ranking::Kind::App => {
                        let id = row.key.strip_prefix("app:").unwrap_or(&row.target);
                        is_app_permitted(policy, id, None)
                    }
                    _ => true,
                })
                .collect();
            (!kept.is_empty()).then_some((title, kept))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use neodesk_core::restrictions::{AppRestrictionMode, HardwareRestrictions};

    use super::*;

    fn fake_app(id: &str, executable: &str) -> App {
        App {
            id: id.to_owned(),
            name: id.to_owned(),
            generic: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            executable: executable.to_owned(),
            categories: Vec::new(),
            filename: format!("/usr/share/applications/{id}"),
            icon: None,
        }
    }

    #[test]
    fn allowlist_and_blocklist_enforce_apps_while_always_allowing_settings() {
        let apps = vec![
            fake_app("firefox.desktop", "firefox"),
            fake_app("steam.desktop", "steam"),
            fake_app("org.neodesk.Settings.desktop", "neodesk"),
            fake_app("org.neodesk.Calculator.desktop", "neodesk"),
        ];

        let allowlist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["firefox".to_owned()],
            ..Default::default()
        }
        .sanitized();
        let kept: Vec<String> = filter_permitted_apps(&apps, &allowlist).into_iter().map(|a| a.id).collect();
        assert_eq!(kept, vec!["firefox.desktop", "org.neodesk.Settings.desktop"]);
        assert!(is_quick_action_permitted(&allowlist, "settings"));
        assert!(!is_quick_action_permitted(&allowlist, "terminal"));

        let blocklist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Blocklist,
            blocked_apps: vec!["steam".to_owned(), "org.neodesk.Settings".to_owned()],
            hardware: HardwareRestrictions { allow_camera: false, ..Default::default() },
            ..Default::default()
        }
        .sanitized();
        let kept_bl: Vec<String> = filter_permitted_apps(&apps, &blocklist).into_iter().map(|a| a.id).collect();
        assert_eq!(kept_bl, vec!["firefox.desktop", "org.neodesk.Settings.desktop", "org.neodesk.Calculator.desktop"]);
        assert!(!is_quick_action_permitted(&blocklist, "camera"));
    }
}
