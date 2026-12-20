// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! Native Rust port of `tests/unit/test_migrate*.py` (AC-MIG-1, AC-MIG-2): verifies byte-identical
//! rollback, refusal to overwrite existing backups, refusal to roll back over conflicting manual edits,
//! Waybar-to-NeoDesk bar takeover, and prototype desktop retirement.

use std::fs;
use std::path::Path;

use neodesk_core::migrate::{
    BACKUP, BAR_BACKUP, BAR_MANIFEST, BarLayout, BarSwitch, DESKTOP_BACKUP, DesktopLayout, DesktopSwitch, Layout,
    Migration,
};

fn seed_hyprland(config_home: &Path, body: &str) -> std::path::PathBuf {
    let path = config_home.join("hypr").join("hyprland.lua");
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir hypr");
    fs::write(&path, body).expect("write hyprland.lua");
    path
}

#[test]
fn core_migration_rolls_back_byte_identically_and_refuses_duplicate_backup() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let config_home = home.join(".config");
    let state_dir = home.join(".local/state/neodesk");
    let original_lua = "\
-- Header
hl.exec_cmd(\"systemctl --user start password-agent file-index\")
hl.exec_cmd(\"swaybg -c #102030\")
hl.bind(\"SUPER + Space\", hl.dsp.exec_cmd(\"~/.local/bin/launcher\"))
";
    let lua_path = seed_hyprland(&config_home, original_lua);
    let scripts_dir = home.join(".local/bin");
    fs::create_dir_all(&scripts_dir).expect("mkdir bin");
    let launcher_script = scripts_dir.join("launcher");
    fs::write(&launcher_script, "#!/bin/sh\necho old launcher\n").expect("write launcher");

    let mut systemctl_calls: Vec<Vec<String>> = Vec::new();
    let mut systemctl = |args: &[&str]| -> i32 {
        systemctl_calls.push(args.iter().map(|s| (*s).to_owned()).collect());
        // Report packaged neodesk units as present (`cat neodesk-warm` -> 0).
        0
    };

    let layout = Layout { home: home.clone(), config_home: config_home.clone(), state_dir: state_dir.clone() };
    let mut mig = Migration::new(layout.clone(), &mut systemctl);
    let steps = mig.run().expect("migration succeeds");
    assert!(!steps.is_empty(), "migration should report completed steps");

    let migrated_lua = fs::read_to_string(&lua_path).expect("read migrated lua");
    assert!(migrated_lua.contains("neodesk launcher"), "migrated lua: {migrated_lua}");
    assert!(!launcher_script.exists(), "legacy launcher script archived");
    assert!(scripts_dir.join(format!("launcher{BACKUP}")).is_file(), "backup created");

    // Refuses to run a second time while already migrated.
    assert!(mig.run().is_err(), "duplicate migration must be refused");

    // Rollback restores byte-identical original hyprland.lua and legacy script.
    let undo_steps = mig.rollback().expect("rollback succeeds");
    assert!(!undo_steps.is_empty(), "rollback should report restored steps");
    assert_eq!(fs::read_to_string(&lua_path).expect("read restored lua"), original_lua);
    assert_eq!(fs::read_to_string(&launcher_script).expect("read restored script"), "#!/bin/sh\necho old launcher\n");

    // Refuses to overwrite a pre-existing backup file on a subsequent run.
    fs::write(lua_path.with_file_name(format!("hyprland.lua{BACKUP}")), "do not overwrite").expect("seed backup");
    let mut mig_blocked = Migration::new(layout, &mut systemctl);
    assert!(mig_blocked.run().is_err(), "must refuse when a backup already exists");
}

#[test]
fn rollback_stops_safely_when_migrated_lines_were_corrupted_by_hand() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let config_home = home.join(".config");
    let state_dir = home.join(".local/state/neodesk");
    let original_lua = "\
hl.bind(\"SUPER + Space\", hl.dsp.exec_cmd(\"~/.local/bin/launcher\"))
";
    let lua_path = seed_hyprland(&config_home, original_lua);

    let mut systemctl = |_: &[&str]| -> i32 { 0 };
    let layout = Layout { home, config_home, state_dir };
    let mut mig = Migration::new(layout, &mut systemctl);
    mig.run().expect("migration succeeds");

    // User completely rewrites the migrated line into something unrecognized.
    fs::write(&lua_path, "hl.bind(\"SUPER + Z\", hl.dsp.exec_cmd(\"custom-app\"))\n").expect("overwrite lua");
    let err = mig.rollback().expect_err("rollback must stop when migrated hunk no longer matches");
    assert_ne!(err.to_string(), "");
}

#[test]
fn bar_switch_takes_over_from_waybar_and_rolls_back_byte_identically() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config_home = tmp.path().join("config");
    let state_dir = tmp.path().join("state");
    let original_lua = "\
-- Top header
hl.exec_cmd(\"waybar\") -- top bar
hl.bind(\"SUPER + Return\", hl.dsp.exec_cmd(\"kitty\"))
";
    let lua_path = seed_hyprland(&config_home, original_lua);
    let waybar_dir = config_home.join("waybar");
    fs::create_dir_all(&waybar_dir).expect("mkdir waybar");
    fs::write(
        waybar_dir.join("config.jsonc"),
        "{\n  // comment\n  \"clock\": { \"on-click\": \"custom-clock\" },\n}\n",
    )
    .expect("write waybar config");

    let mut systemctl = |_: &[&str]| -> i32 { 0 };
    let mut waybar_running = || true;
    let stopped = std::cell::Cell::new(false);
    let started = std::cell::Cell::new(false);
    let mut stop_waybar = || stopped.set(true);
    let mut start_waybar = || started.set(true);

    let layout = BarLayout { config_home: config_home.clone(), state_dir };
    let mut sw = BarSwitch::new(layout, &mut systemctl, &mut waybar_running, &mut stop_waybar, &mut start_waybar);
    sw.run().expect("bar switch succeeds");
    assert!(stopped.get(), "running waybar should be stopped");
    assert!(!fs::read_to_string(&lua_path).expect("lua").contains("waybar"));
    assert!(lua_path.with_file_name(format!("hyprland.lua{BAR_BACKUP}")).is_file());

    let cfg = neodesk_core::config::load(&config_home.join("neodesk/config.toml")).expect("load migrated config");
    assert!(cfg.bar.enabled);
    assert_eq!(cfg.bar.clock_click, "custom-clock");

    sw.rollback().expect("bar rollback succeeds");
    assert!(started.get(), "waybar should be restarted on rollback");
    assert_eq!(fs::read_to_string(&lua_path).expect("restored lua"), original_lua);
}

#[test]
fn desktop_switch_retires_prototype_keys_and_rolls_back_cleanly() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let config_home = home.join(".config");
    let state_dir = home.join(".local/state/neodesk");
    let original_lua = "\
hl.bind(\"XF86AudioRaiseVolume\", hl.dsp.exec_cmd(\"~/.local/bin/osd volume-up\"))
hl.bind(\"SUPER + X\", hl.dsp.exec_cmd(\"~/.local/bin/power-menu\"))
hl.bind(\"ALT + Tab\", hl.dsp.exec_cmd(\"~/.local/bin/window-switcher\"))
";
    let lua_path = seed_hyprland(&config_home, original_lua);
    let scripts_dir = home.join(".local/bin");
    fs::create_dir_all(&scripts_dir).expect("mkdir bin");
    fs::write(scripts_dir.join("osd"), "#!/bin/sh\n").expect("write osd");

    let mut systemctl = |_: &[&str]| -> i32 { 0 };
    let mut is_installed = |_id: &str| true;
    let layout = DesktopLayout {
        home: home.clone(),
        config_home: config_home.clone(),
        state_dir: state_dir.clone(),
        data_home: home.join(".local/share"),
    };
    let mut sw = DesktopSwitch::new(layout, &mut systemctl, &mut is_installed);
    // Refuses cleanly until the bar has been switched (`bar-migration.json` exists).
    assert!(sw.run().is_err(), "desktop switch must require bar migration first");

    fs::create_dir_all(&state_dir).expect("mkdir state dir");
    fs::write(state_dir.join(BAR_MANIFEST), "{}").expect("seed bar manifest");
    sw.run().expect("desktop switch succeeds");

    let migrated = fs::read_to_string(&lua_path).expect("migrated lua");
    assert!(migrated.contains("neodesk osd volume-up"));
    assert!(migrated.contains("neodesk power-menu"));
    assert!(migrated.contains("neodesk switcher"));
    assert!(scripts_dir.join(format!("osd{DESKTOP_BACKUP}")).is_file());

    sw.rollback().expect("desktop rollback succeeds");
    assert_eq!(fs::read_to_string(&lua_path).expect("restored lua"), original_lua);
    assert!(scripts_dir.join("osd").is_file());
}
