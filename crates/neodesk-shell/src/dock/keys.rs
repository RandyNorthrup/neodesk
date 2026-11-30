//! Super+M minimises the focused window into the dock (owner, 2026-11-29): Hyprland 0.57.1 does not offer Wayland apps
//! a minimise of their own, so this is how any app is hidden into the dock.
//!
//! Bound as NeoDesk binds its own keys (as [`crate::screenshot::keys`]): among NeoDesk's bindings in its generated
//! Hyprland file, made when the desktop process starts. Hyprland moves the window itself
//! ([`MINIMISE_FOCUSED`]: no process is started, so the key costs no more than the move), the view staying where it
//! is; the dock sees the window arrive on the hidden workspace from Hyprland's events and shows its tile. A locked
//! session takes no key bound this way (Hyprland passes keys to the lock screen only).

use neodesk_core::compositor::hyprland_settings::{Bind, MINIMISE_FOCUSED, Store};

use crate::screenshot::keys::same;

/// The key (free in the owner's hyprland.lua and among NeoDesk's own).
pub const KEY: &str = "SUPER + M";

/// The binding the key is.
#[must_use]
pub fn bind() -> Bind {
    Bind { keys: KEY.to_owned(), command: MINIMISE_FOCUSED.to_owned(), release: false }
}

/// `binds` with the minimise key as it is now: the other bindings kept in their order, an earlier one replaced.
#[must_use]
pub fn with_key(binds_now: &[Bind]) -> Vec<Bind> {
    let mut wanted: Vec<Bind> = binds_now.iter().filter(|b| b.command != MINIMISE_FOCUSED).cloned().collect();
    wanted.push(bind());
    wanted
}

/// Bind the minimise key in NeoDesk's Hyprland file; returns whether the bindings changed (Hyprland then reloads).
///
/// # Errors
/// The bindings could not be saved, or Hyprland did not reload.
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
    fn super_m_moves_the_focused_window_to_the_hidden_workspace_without_a_process() {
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
        crate::shell::bind_own_keys(&mut hypr, "super-tap");
        let lua = std::fs::read_to_string(home.path().join(".config/neodesk/generated/hyprland-settings.lua")).unwrap();
        let line = r#"hl.bind("SUPER + M", hl.dsp.window.move({ workspace = "special:minimized", follow = false }))"#;
        assert_eq!(lua.matches(line).count(), 1, "bound once, as a move: {lua}");
        assert!(!lua.contains("@minimise-focused"), "no command of that name is run");
        assert!(!apply(&mut hypr).unwrap(), "bound already: nothing changes");
        assert_eq!(hypr.settings.binds.iter().filter(|b| b.keys == KEY).count(), 1);
    }
}
