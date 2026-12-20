// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The screenshot keys, bound as NeoDesk binds its own keys: `neodesk screenshot …` commands among NeoDesk's
//! bindings in its generated Hyprland file (`hyprland-settings.lua`, loaded last by `hyprland.lua`), made when the
//! desktop process starts, as the dock's key is.
//!
//! Alt+Shift+Super+3, 4 and 5 are macOS's Shift+Command+3, 4 and 5 with Alt added: the owner keeps Shift+Super+N for
//! moving windows to workspace N (docs/native/screenshots.md).

use neodesk_core::compositor::hyprland_settings::{Bind, Store};

/// Every command a screenshot key runs starts with this.
pub const COMMAND_PREFIX: &str = "neodesk screenshot ";

/// The keys and what each runs.
pub const KEYS: [(&str, &str); 4] = [
    ("ALT + SHIFT + SUPER + 3", "neodesk screenshot screen"),
    ("ALT + SHIFT + SUPER + 4", "neodesk screenshot selection"),
    ("ALT + SHIFT + SUPER + 5", "neodesk screenshot toolbar"),
    ("Print", "neodesk screenshot toolbar"),
];

/// The bindings the keys are.
#[must_use]
pub fn binds() -> Vec<Bind> {
    KEYS.iter()
        .map(|(keys, command)| Bind { keys: (*keys).to_owned(), command: (*command).to_owned(), release: false })
        .collect()
}

/// `binds` with the screenshot keys as they are now: the other bindings kept in their order, any earlier screenshot
/// binding replaced by the current ones.
#[must_use]
pub fn with_keys(binds_now: &[Bind]) -> Vec<Bind> {
    let mut wanted: Vec<Bind> = binds_now.iter().filter(|b| !b.command.starts_with(COMMAND_PREFIX)).cloned().collect();
    wanted.extend(binds());
    wanted
}

/// Whether `a` and `b` bind the same keys to the same commands, in any order (Hyprland gives each key once; the
/// dock's key and these are added by different steps, so their order says nothing).
#[must_use]
pub fn same(a: &[Bind], b: &[Bind]) -> bool {
    a.len() == b.len() && a.iter().all(|bind| b.contains(bind)) && b.iter().all(|bind| a.contains(bind))
}

/// Bind the screenshot keys in NeoDesk's Hyprland file; returns whether the bindings changed (Hyprland then reloads).
///
/// # Errors
/// The bindings could not be saved, or Hyprland did not reload.
pub fn apply(hypr: &mut Store) -> Result<bool, String> {
    let wanted = with_keys(&hypr.settings.binds);
    if same(&wanted, &hypr.settings.binds) {
        return Ok(false);
    }
    hypr.set_binds(wanted).map_err(|err| err.to_string())?;
    hypr.reload().map_err(|err| err.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use neodesk_core::paths::XdgDirs;

    use super::*;

    fn bind(keys: &str, command: &str, release: bool) -> Bind {
        Bind { keys: keys.to_owned(), command: command.to_owned(), release }
    }

    /// A store in a scratch home with a hyprland.lua, counting reloads.
    fn store(home: &std::path::Path) -> (Store, Arc<AtomicU32>) {
        let dirs = XdgDirs {
            home: home.to_path_buf(),
            config_home: home.join(".config"),
            cache_home: home.join(".cache"),
            state_home: home.join(".local/state"),
            data_home: home.join(".local/share"),
            runtime_dir: None,
        };
        std::fs::create_dir_all(home.join(".config/hypr")).unwrap();
        std::fs::write(home.join(".config/hypr/hyprland.lua"), "-- the owner's\n").unwrap();
        let reloads = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&reloads);
        let hypr = Store::new(
            dirs,
            Box::new(|_| Ok(())),
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        );
        (hypr, reloads)
    }

    #[test]
    fn the_keys_are_bound_once_beside_the_dock_key_and_survive_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let (mut hypr, reloads) = store(home.path());
        let dock = bind("SUPER + SUPER_L", "neodesk dock toggle", true);
        hypr.set_binds(vec![dock.clone(), bind("ALT + SHIFT + SUPER + 4", "neodesk screenshot region", false)])
            .unwrap();
        assert!(apply(&mut hypr).unwrap(), "an earlier screenshot binding is replaced");
        assert_eq!(hypr.settings.binds[0], dock);
        assert_eq!(&hypr.settings.binds[1..], binds().as_slice());
        assert_eq!(reloads.load(Ordering::SeqCst), 1);
        let lua = std::fs::read_to_string(home.path().join(".config/neodesk/generated/hyprland-settings.lua")).unwrap();
        for (keys, command) in KEYS {
            assert!(lua.contains(&format!("hl.bind(\"{keys}\", hl.dsp.exec_cmd(\"{command}\"))")), "{keys} in {lua}");
        }
        assert!(!lua.contains("SUPER + SHIFT + 3"), "Shift+Super+N stays the owner's");
        let hyprland = std::fs::read_to_string(home.path().join(".config/hypr/hyprland.lua")).unwrap();
        assert!(
            hyprland.starts_with("-- the owner's\n") && hyprland.contains("dofile("),
            "only the include line added"
        );
        // the next start (the dock's key bound again first, after them) changes nothing and does not reload
        let (mut again, reloads_again) = store(home.path());
        crate::shell::apply_wake_key(&mut again, "super-tap").unwrap();
        assert!(!apply(&mut again).unwrap());
        assert_eq!(reloads_again.load(Ordering::SeqCst), 0, "bound already: Hyprland is not reloaded at every start");
    }

    #[test]
    fn the_order_of_bindings_does_not_count_but_each_one_does() {
        let (a, b) = (bind("A", "a", false), bind("B", "b", true));
        assert!(same(&[a.clone(), b.clone()], &[b.clone(), a.clone()]));
        assert!(!same(std::slice::from_ref(&a), &[a.clone(), b.clone()]));
        assert!(!same(&[a.clone(), a.clone()], &[a, b]));
    }
}
