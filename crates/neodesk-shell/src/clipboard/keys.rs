// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `Super+Shift+V` opens NeoDesk's native Clipboard History overlay (`neodesk clipboard`).
//!
//! Bound alongside NeoDesk's own keys ([`crate::dock::keys`], [`crate::screenshot::keys`]) in the generated Hyprland
//! bindings file whenever `neodesk-shell` starts.

use neodesk_core::compositor::hyprland_settings::{Bind, Store};

use crate::screenshot::keys::same;

/// Key combination for Clipboard History (agreed with owner: `Super+Shift+V`).
pub const KEY: &str = "SUPER + SHIFT + V";
/// Command executed by the clipboard history binding.
pub const COMMAND: &str = "neodesk clipboard";
/// Key combination for typing the live clipboard as keystrokes (agreed with owner: `Super+Ctrl+V`).
pub const TYPE_KEY: &str = "SUPER + CTRL + V";
/// Command executed by the clipboard-typing binding.
pub const TYPE_COMMAND: &str = "neodesk clipboard type";

/// The clipboard history binding definition.
#[must_use]
pub fn bind() -> Bind {
    Bind { keys: KEY.to_owned(), command: COMMAND.to_owned(), release: false }
}

/// The clipboard-typing binding definition.
#[must_use]
pub fn bind_type() -> Bind {
    Bind { keys: TYPE_KEY.to_owned(), command: TYPE_COMMAND.to_owned(), release: false }
}

/// Return `binds_now` with NeoDesk's clipboard history & clipboard typing bindings preserved once at the end.
#[must_use]
pub fn with_key(binds_now: &[Bind]) -> Vec<Bind> {
    let mut wanted: Vec<Bind> =
        binds_now.iter().filter(|b| b.command != COMMAND && b.command != TYPE_COMMAND).cloned().collect();
    wanted.push(bind());
    wanted.push(bind_type());
    wanted
}

/// Write `Super+Shift+V` into NeoDesk's Hyprland settings file; returns whether the bindings changed.
///
/// # Errors
/// Returns an error if the bindings could not be saved or Hyprland could not reload.
pub fn apply(hypr: &mut Store) -> Result<bool, String> {
    let wanted = with_key(&hypr.settings.binds);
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
    fn super_shift_v_binds_neodesk_clipboard_once() {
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
        std::fs::write(home.path().join(".config/hypr/hyprland.lua"), "-- owner\n").unwrap();
        let mut hypr = Store::new(dirs, Box::new(|_| Ok(())), Box::new(|| Ok(())));
        crate::shell::bind_own_keys(&mut hypr, "super-tap");
        let lua = std::fs::read_to_string(home.path().join(".config/neodesk/generated/hyprland-settings.lua")).unwrap();
        let expected = r#"hl.bind("SUPER + SHIFT + V", hl.dsp.exec_cmd("neodesk clipboard"))"#;
        assert_eq!(lua.matches(expected).count(), 1, "clipboard binding should be written once: {lua}");
        assert!(!apply(&mut hypr).unwrap(), "second apply is a no-op");
    }
}
