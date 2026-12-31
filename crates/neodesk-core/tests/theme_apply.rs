// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used)] // test helpers: a failed setup is a failed test
//! AC-THEME-1/2/3 for the native theme engine: apply themes every surface and reloads it quickly; restore brings
//! back exact originals; a failure stays with its surface. Mirrors `tests/integration/test_theme_apply.py`, in
//! temporary homes, with every command recorded instead of run.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use neodesk_core::config::THEMED_SURFACES;
use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::theme::apply::{self, CommandResult, Context};
use neodesk_core::theme::model::{self, Theme};

const THEME_SWITCH_BUDGET_S: f64 = 3.0;
const FOLDER_SVG: &str = r##"<svg><path fill="#5294e2"/><path fill="#4877b1"/></svg>"##;
const USER_FILES: [(&str, &str); 6] = [
    ("waybar/style.css", "waybar-style.css"),
    ("mako/config", "mako.conf"),
    ("hypr/hyprland.lua", "hyprland.lua"),
    ("hypr/hyprlock.conf", "hyprlock.conf"),
    ("hypr/hyprtoolkit.conf", "hyprtoolkit.conf"),
    ("kitty/kitty.conf", "kitty.conf"),
];

struct Desktop {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    dirs: XdgDirs,
    icons: PathBuf,
}

fn home() -> Desktop {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().to_path_buf();
    fs::create_dir_all(root.join("home")).unwrap();
    let environ: HashMap<String, String> = [
        ("HOME".to_owned(), root.join("home").to_string_lossy().into_owned()),
        ("XDG_RUNTIME_DIR".to_owned(), root.join("run").to_string_lossy().into_owned()),
    ]
    .into();
    let dirs = paths::resolve_from(&environ).unwrap();
    Desktop { icons: root.join("Papirus-Dark"), _scratch: scratch, root, dirs }
}

/// The user's files from the theme fixtures, and a small Papirus-Dark.
fn desktop() -> Desktop {
    let desktop = home();
    let fixtures = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/fixtures/theme");
    for (rel, fixture) in USER_FILES {
        let target = desktop.dirs.config_home.join(rel);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(fixtures.join(fixture), target).unwrap();
    }
    let places = desktop.icons.join("48x48/places");
    fs::create_dir_all(&places).unwrap();
    fs::create_dir_all(desktop.icons.join("16x16/places")).unwrap();
    for name in ["folder.svg", "folder-red.svg", "folder-home.svg"] {
        fs::write(places.join(name), FOLDER_SVG).unwrap();
    }
    std::os::unix::fs::symlink("folder-home.svg", places.join("user-home.svg")).unwrap();
    fs::write(desktop.icons.join("16x16/places/folder.svg"), "<style>.ColorScheme-Text { color:#dfdfdf; }</style>")
        .unwrap();
    desktop
}

/// Records commands with their time limits; gsettings remembers values like the real one.
struct Recorder {
    calls: Vec<Vec<String>>,
    timeouts: Vec<u64>,
    settings: BTreeMap<String, String>,
    sddm_exit: i32,
}

type Shared = Arc<Mutex<Recorder>>;

fn recorder(sddm_exit: i32) -> Shared {
    Arc::new(Mutex::new(Recorder {
        calls: Vec::new(),
        timeouts: Vec::new(),
        settings: [("gtk-theme", "RoseGold"), ("icon-theme", "RoseGold")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        sddm_exit,
    }))
}

fn context(desktop: &Desktop, shared: &Shared, icons: &Path) -> Context {
    let mut ctx = Context::new(desktop.dirs.clone(), apply::load_state(&desktop.dirs).unwrap());
    let shared = Arc::clone(shared);
    ctx.runner = Some(Box::new(move |argv: &[String], timeout_s: u64| {
        let mut r = shared.lock().unwrap();
        r.calls.push(argv.to_vec());
        r.timeouts.push(timeout_s);
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        match words[..] {
            ["gsettings", "get", _, key] => CommandResult { code: 0, out: format!("'{}'", r.settings[key]) },
            ["gsettings", "set", _, key, value] => {
                r.settings.insert(key.to_owned(), value.to_owned());
                CommandResult { code: 0, out: String::new() }
            }
            [apply::PKEXEC, ..] => CommandResult {
                code: r.sddm_exit,
                out: if r.sddm_exit == 0 { String::new() } else { "dismissed".to_owned() },
            },
            _ => CommandResult { code: 0, out: String::new() },
        }
    }));
    ctx.icon_source = icons.to_path_buf();
    ctx
}

fn theme(key: &str) -> Theme {
    model::builtin(key).unwrap()
}

fn all() -> Vec<String> {
    THEMED_SURFACES.iter().map(|s| (*s).to_owned()).collect()
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn argv(items: &[&str]) -> Vec<String> {
    names(items)
}

/// Every regular file under `root` with its bytes and permissions.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, u32)> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file() {
                found.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    (fs::read(&path).unwrap(), meta.permissions().mode()),
                );
            }
        }
    }
    found
}

#[test]
fn apply_themes_every_surface_and_reloads() {
    let desktop = desktop();
    let shared = recorder(0);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    let (rose, slate) = (theme("rose-gold"), theme("slate"));
    let report = apply::apply_theme(&slate, &all(), &mut ctx, &rose).unwrap();
    assert_eq!(report.failed, vec![]);
    assert_eq!(report.done, all());
    assert!(
        report.seconds < THEME_SWITCH_BUDGET_S,
        "theme switch took {:.2} s (budget {THEME_SWITCH_BUDGET_S} s)",
        report.seconds
    );

    let cfg = &desktop.dirs.config_home;
    assert!(read(&cfg.join("waybar/style.css")).starts_with("@import url(\"file://"));
    assert!(read(&cfg.join("neodesk/generated/waybar-colors.css")).contains("@define-color neodesk_accent #8a9db6;"));
    assert!(read(&cfg.join("mako/config")).contains("border-color=#8a9db6"));
    assert!(read(&cfg.join("hypr/hyprlock.conf")).contains("outer_color = rgba(8a9db6ff)"));
    assert!(read(&cfg.join("hypr/hyprtoolkit.conf")).contains("accent = rgba(8a9db6ff)"));
    assert!(read(&cfg.join("hypr/hyprland.lua")).starts_with("local NEODESK = dofile("));
    assert!(read(&cfg.join("neodesk/generated/hyprland-colors.lua")).contains("accent = \"8a9db6\","));
    assert!(read(&cfg.join("kitty/kitty.conf")).ends_with("include neodesk-theme.conf\n"));
    assert!(read(&cfg.join("kitty/neodesk-theme.conf")).contains("background #0b0e12"));
    let data = &desktop.dirs.data_home;
    let gtk = read(&data.join("themes/NeoDesk/gtk-3.0/gtk.css"));
    assert!(gtk.contains("#8a9db6") && !gtk.contains("{{"));
    assert!(read(&data.join("icons/NeoDesk/48x48/places/folder.svg")).contains(&slate.accent.hex()));
    assert!(!data.join("icons/NeoDesk/48x48/places/folder-red.svg").exists(), "colour variants stay Papirus's");
    assert!(data.join("icons/NeoDesk/48x48/places/user-home.svg").is_symlink());
    assert!(read(&data.join("icons/NeoDesk/index.theme")).contains("Directories=16x16/places,48x48/places"));

    let r = shared.lock().unwrap();
    for expected in [
        argv(&["pkill", "-USR2", "-x", "waybar"]),
        argv(&["hyprctl", "reload"]),
        argv(&["makoctl", "reload"]),
        argv(&["pkill", "-USR1", "-x", "kitty"]),
        argv(&[apply::PKEXEC, apply::HELPER, "sddm-theme", "rose-gold", "slate"]),
    ] {
        assert!(r.calls.contains(&expected), "{expected:?} not run");
    }
    assert_eq!(r.settings["gtk-theme"], "NeoDesk");
    assert_eq!(r.settings["icon-theme"], "NeoDesk");
}

#[test]
fn a_second_apply_only_rewrites_colours_and_forces_the_gtk_reload() {
    let desktop = desktop();
    let first = recorder(0);
    let mut ctx = context(&desktop, &first, &desktop.icons);
    apply::apply_theme(&theme("slate"), &all(), &mut ctx, &theme("rose-gold")).unwrap();
    let style = read(&desktop.dirs.config_home.join("waybar/style.css"));
    let second = recorder(0);
    second.lock().unwrap().settings = first.lock().unwrap().settings.clone(); // as the first apply left them
    let mut ctx = context(&desktop, &second, &desktop.icons);
    apply::apply_theme(&theme("sand"), &all(), &mut ctx, &theme("slate")).unwrap();
    assert_eq!(read(&desktop.dirs.config_home.join("waybar/style.css")), style);
    assert!(read(&desktop.dirs.config_home.join("neodesk/generated/waybar-colors.css")).contains("#cdab7e"));
    let r = second.lock().unwrap();
    assert!(r.calls.contains(&argv(&[apply::PKEXEC, apply::HELPER, "sddm-theme", "rose-gold", "sand"])));
    assert!(r.calls.contains(&argv(&["gsettings", "set", apply::GSETTINGS_SCHEMA, "gtk-theme", "Adwaita"])));
}

#[test]
fn restore_returns_byte_identical_originals_with_their_permissions() {
    let desktop = desktop();
    fs::set_permissions(desktop.dirs.config_home.join("mako/config"), fs::Permissions::from_mode(0o640)).unwrap();
    let before = snapshot(&desktop.dirs.config_home);
    let shared = recorder(0);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    apply::apply_theme(&theme("forest-green"), &all(), &mut ctx, &theme("rose-gold")).unwrap();
    assert_ne!(snapshot(&desktop.dirs.config_home), before);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    let report = apply::restore(&mut ctx).unwrap();
    assert_eq!(report.failed, vec![]);
    assert_eq!(snapshot(&desktop.dirs.config_home), before, "every byte and mode is back, nothing else is left");
    assert!(!desktop.dirs.data_home.join("themes/NeoDesk").exists());
    assert!(!desktop.dirs.data_home.join("icons/NeoDesk").exists());
    let r = shared.lock().unwrap();
    assert_eq!(r.settings["gtk-theme"], "RoseGold");
    assert_eq!(r.settings["icon-theme"], "RoseGold");
    assert!(r.calls.contains(&argv(&[apply::PKEXEC, apply::HELPER, "sddm-restore"])));
    drop(r);
    assert_eq!(apply::load_state(&desktop.dirs).unwrap(), apply::State::new());
}

#[test]
fn missing_files_get_packaged_defaults_and_are_removed_on_restore() {
    let desktop = home();
    let shared = recorder(0);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    let report =
        apply::apply_theme(&theme("sand"), &names(&["mako", "waybar", "kitty"]), &mut ctx, &theme("rose-gold"))
            .unwrap();
    assert_eq!(report.failed, vec![]);
    assert!(read(&desktop.dirs.config_home.join("mako/config")).contains("border-color=#cdab7e"));
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    apply::restore(&mut ctx).unwrap();
    for rel in ["mako/config", "waybar/style.css", "kitty/kitty.conf", "neodesk/generated", "neodesk/templates"] {
        assert!(!desktop.dirs.config_home.join(rel).exists(), "{rel} is left behind");
    }
}

#[test]
fn one_failing_surface_does_not_stop_the_others() {
    let desktop = desktop();
    let shared = recorder(126);
    let mut ctx = context(&desktop, &shared, &desktop.root.join("absent"));
    let report = apply::apply_theme(&theme("slate"), &all(), &mut ctx, &theme("rose-gold")).unwrap();
    let failed: Vec<&str> = report.failed.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(failed, ["icons", "sddm"]);
    assert!(report.failed[0].1.contains("papirus-icon-theme"));
    assert_eq!(report.failed[1].1, "login screen not themed (helper exit 126): dismissed");
    assert!(read(&desktop.dirs.config_home.join("mako/config")).contains("border-color=#8a9db6"));
    assert!(!apply::load_state(&desktop.dirs).unwrap().contains_key("icons"));
}

#[test]
fn an_invalid_edited_template_fails_only_its_surface() {
    let desktop = desktop();
    let shared = recorder(0);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    apply::apply_theme(&theme("slate"), &names(&["mako", "kitty"]), &mut ctx, &theme("rose-gold")).unwrap();
    fs::write(desktop.dirs.config_home.join("neodesk/templates/mako"), "border-color=#{{acent}}\n").unwrap();
    let report =
        apply::apply_theme(&theme("rose-gold"), &names(&["mako", "kitty"]), &mut ctx, &theme("slate")).unwrap();
    assert!(report.failed[0].1.contains("unknown placeholder {{acent}}"), "{:?}", report.failed);
    assert_eq!(report.done, ["kitty"]);
    assert!(read(&desktop.dirs.config_home.join("kitty/neodesk-theme.conf")).contains("background #0d0809"));
}

#[test]
fn a_file_that_is_not_utf8_fails_only_its_surface_and_is_adopted_once_fixed() {
    let desktop = desktop();
    let mako = desktop.dirs.config_home.join("mako/config");
    fs::write(&mako, b"background-color=#b76e79\xff\n").unwrap();
    let shared = recorder(0);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    let report =
        apply::apply_theme(&theme("slate"), &names(&["mako", "kitty"]), &mut ctx, &theme("rose-gold")).unwrap();
    assert_eq!(report.failed, vec![("mako".to_owned(), format!("{} is not UTF-8 text", mako.display()))]);
    assert_eq!(report.done, ["kitty"]);
    assert!(!apply::load_state(&desktop.dirs).unwrap().contains_key("mako"), "the failed adoption is undone");
    assert!(!desktop.dirs.config_home.join("mako/config.before-neodesk").exists());
    fs::write(&mako, "background-color=#b76e79\n").unwrap();
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    let report = apply::apply_theme(&theme("slate"), &names(&["mako"]), &mut ctx, &theme("rose-gold")).unwrap();
    assert_eq!(report.done, ["mako"]);
    assert_eq!(read(&mako), "background-color=#8a9db6\n");
}

#[test]
fn a_corrupt_state_file_is_reported() {
    let desktop = home();
    let state = desktop.dirs.state_dir().join(apply::STATE_FILE);
    fs::create_dir_all(state.parent().unwrap()).unwrap();
    for text in ["{broken", "[]", "{\"mako\": 1}"] {
        fs::write(&state, text).unwrap();
        assert_eq!(
            apply::load_state(&desktop.dirs).map_err(|e| e.0),
            Err(format!("{} is corrupt", state.display())),
            "{text}"
        );
    }
}

#[test]
fn a_command_without_an_answer_is_reported_not_raised() {
    let desktop = home();
    let slow = desktop.root.join("slow");
    neodesk_test_program::write_program(&slow, "#!/bin/sh\nsleep 5\n").unwrap();
    let path = |p: &Path| p.to_string_lossy().into_owned();
    assert_eq!(
        apply::run_command(&[path(&slow)], 1),
        Ok(CommandResult { code: apply::TIMED_OUT, out: "no answer within 1 s".to_owned() })
    );
    assert_eq!(
        apply::run_command(&[path(&desktop.root.join("absent"))], apply::COMMAND_TIMEOUT_S),
        Ok(CommandResult { code: 127, out: String::new() })
    );
    assert_eq!(
        apply::run_command(&argv(&["sh", "-c", "echo '  out  '"]), apply::COMMAND_TIMEOUT_S),
        Ok(CommandResult { code: 0, out: "out".to_owned() })
    );
}

#[test]
fn every_theme_applies_its_own_colours_to_every_surface_and_restores() {
    let themes = model::all_builtin().unwrap();
    assert_eq!(
        themes.iter().map(|t| t.key.as_str()).collect::<Vec<_>>(),
        ["rose-gold", "slate", "powder-blue", "forest-green", "sand"],
        "the five built-in themes in their documented order"
    );
    for applied in &themes {
        let desktop = desktop();
        let before = snapshot(&desktop.dirs.config_home);
        let shared = recorder(0);
        let mut ctx = context(&desktop, &shared, &desktop.icons);
        let report = apply::apply_theme(applied, &all(), &mut ctx, &theme("rose-gold")).unwrap();
        assert_eq!(report.failed, vec![], "{} left a surface failing", applied.key);
        assert_eq!(report.done, all(), "{} did not apply every surface", applied.key);

        let cfg = &desktop.dirs.config_home;
        let accent = applied.accent.hex();
        assert!(
            read(&cfg.join("neodesk/generated/waybar-colors.css"))
                .contains(&format!("@define-color neodesk_accent {accent};")),
            "{} waybar colours",
            applied.key
        );
        assert!(
            read(&cfg.join("mako/config")).contains(&format!("border-color={accent}")),
            "{} mako border",
            applied.key
        );
        assert!(
            read(&cfg.join("hypr/hyprlock.conf")).contains(&format!("outer_color = rgba({}ff)", applied.accent.bare())),
            "{} hyprlock colour",
            applied.key
        );
        assert!(
            read(&cfg.join("neodesk/generated/hyprland-colors.lua"))
                .contains(&format!("accent = \"{}\",", applied.accent.bare())),
            "{} hyprland colours",
            applied.key
        );
        assert!(
            read(&cfg.join("kitty/neodesk-theme.conf")).contains(&format!("background {}", applied.bg.hex())),
            "{} kitty background",
            applied.key
        );
        let data = &desktop.dirs.data_home;
        let gtk = read(&data.join("themes/NeoDesk/gtk-3.0/gtk.css"));
        assert!(gtk.contains(&accent) && !gtk.contains("{{"), "{} gtk colours", applied.key);
        assert!(
            read(&data.join("icons/NeoDesk/48x48/places/folder.svg")).contains(&accent),
            "{} folder icon colour",
            applied.key
        );

        {
            let r = shared.lock().unwrap();
            for expected in [
                argv(&["pkill", "-USR2", "-x", "waybar"]),
                argv(&["hyprctl", "reload"]),
                argv(&["makoctl", "reload"]),
                argv(&["pkill", "-USR1", "-x", "kitty"]),
                argv(&[apply::PKEXEC, apply::HELPER, "sddm-theme", "rose-gold", applied.key.as_str()]),
            ] {
                assert!(r.calls.contains(&expected), "{}: {expected:?} not run", applied.key);
            }
            assert_eq!(r.settings["gtk-theme"], "NeoDesk", "{} gtk-theme setting", applied.key);
            assert_eq!(r.settings["icon-theme"], "NeoDesk", "{} icon-theme setting", applied.key);
        }

        let mut ctx = context(&desktop, &shared, &desktop.icons);
        let report = apply::restore(&mut ctx).unwrap();
        assert_eq!(report.failed, vec![], "{} restore left a surface failing", applied.key);
        assert_eq!(snapshot(&desktop.dirs.config_home), before, "{} restore is not byte-identical", applied.key);
        assert!(!data.join("themes/NeoDesk").exists(), "{} leaves its gtk theme behind", applied.key);
        assert!(!data.join("icons/NeoDesk").exists(), "{} leaves its icons behind", applied.key);
        assert_eq!(
            apply::load_state(&desktop.dirs).unwrap(),
            apply::State::new(),
            "{} leaves state behind",
            applied.key
        );
        let r = shared.lock().unwrap();
        assert_eq!(r.settings["gtk-theme"], "RoseGold", "{} restore gtk-theme", applied.key);
        assert!(
            r.calls.contains(&argv(&[apply::PKEXEC, apply::HELPER, "sddm-restore"])),
            "{} sddm restore not run",
            applied.key
        );
    }
}

#[test]
fn the_login_screen_waits_for_the_password_prompt() {
    let desktop = home();
    let shared = recorder(0);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    let report = apply::apply_theme(&theme("slate"), &names(&["sddm", "mako"]), &mut ctx, &theme("rose-gold")).unwrap();
    assert_eq!(report.done, ["sddm", "mako"]);
    apply::restore(&mut ctx).unwrap();
    let r = shared.lock().unwrap();
    let (helper, reload) = (apply::HELPER_TIMEOUT_S, apply::COMMAND_TIMEOUT_S);
    assert_eq!(r.timeouts, [helper, reload, reload, helper], "apply: sddm, mako; restore: mako, sddm");
    assert_eq!(apply::HELPER_TIMEOUT_S, 600, "the Python client's TIMEOUT_S");
}

#[test]
fn hyprland_is_skipped_when_hyprland_lua_is_absent() {
    // Over SSH / text console (no NEODESK_COMP_SOCKET) and without hyprland.lua, hyprland is skipped cleanly (#369).
    let desktop = home();
    let shared = recorder(0);
    let mut ctx = context(&desktop, &shared, &desktop.icons);
    let report =
        apply::apply_theme(&theme("slate"), &names(&["hyprland", "mako"]), &mut ctx, &theme("rose-gold")).unwrap();
    assert_eq!(report.failed, vec![]);
    assert_eq!(report.done, ["mako"]);
    assert!(!apply::load_state(&desktop.dirs).unwrap().contains_key("hyprland"));
    assert!(!desktop.dirs.config_home.join("neodesk/generated/hyprland-colors.lua").exists());
    let r = shared.lock().unwrap();
    assert!(!r.calls.contains(&argv(&["hyprctl", "reload"])));
}
