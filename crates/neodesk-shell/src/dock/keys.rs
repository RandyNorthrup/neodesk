// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Legacy minimize key cleanup: NeoDesk uses multi-monitor workspace swapping and background
//! workspace parking (`Super + 1..9`) rather than minimizing windows into a hidden limbo, so
//! any previously generated `SUPER + M` (`@minimise-focused`) binding is stripped on startup.

use neodesk_core::compositor::hyprland_settings::{Bind, MINIMISE_FOCUSED, Store};

use crate::screenshot::keys::same;

/// Legacy minimize key removed in favour of workspace parking.
pub const KEY: &str = "SUPER + M";

/// `binds` with any stale `@minimise-focused` binding removed.
#[must_use]
pub fn without_minimise_key(binds_now: &[Bind]) -> Vec<Bind> {
    binds_now.iter().filter(|b| b.command != MINIMISE_FOCUSED).cloned().collect()
}

/// Strip any stale minimize key in NeoDesk's Hyprland file; returns whether the bindings changed.
///
/// # Errors
/// The bindings could not be saved, or Hyprland did not reload.
pub fn apply(hypr: &mut Store) -> Result<bool, String> {
    let wanted = without_minimise_key(&hypr.settings.binds);
    if same(&wanted, &hypr.settings.binds) {
        return Ok(false);
    }
    hypr.set_binds(wanted).map_err(|err| err.to_string())?;
    hypr.reload().map_err(|err| err.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use neodesk_core::paths::XdgDirs;

    use super::*;

    #[test]
    fn strips_legacy_super_m_minimise_binding() {
        let home = tempfile::tempdir().unwrap();
        let dirs = XdgDirs {
            home: home.path().to_path_buf(),
            config_home: home.path().join(".config"),
            cache_home: home.path().join(".cache"),
            state_home: home.path().join(".local/state"),
            data_home: home.path().join(".local/share"),
            runtime_dir: None,
        };
        std::fs::create_dir_all(home.path().join(".config/hypr")).unwrap();
        std::fs::write(home.path().join(".config/hypr/hyprland.lua"), "-- the owner's\n").unwrap();
        let mut hypr = Store::new(dirs, Box::new(|_| Ok(())), Box::new(|| Ok(())));
        hypr.set_binds(vec![Bind { keys: KEY.to_owned(), command: MINIMISE_FOCUSED.to_owned(), release: false }])
            .unwrap();
        crate::shell::bind_own_keys(&mut hypr, "super-tap");
        let lua = std::fs::read_to_string(home.path().join(".config/neodesk/generated/hyprland-settings.lua")).unwrap();
        assert!(!lua.contains("SUPER + M"), "Super+M minimize must not be bound: {lua}");
        assert!(!lua.contains("@minimise-focused"), "no minimize command bound");
        assert!(!apply(&mut hypr).unwrap(), "clean already: nothing changes");
    }
}
