// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! Native Rust port of `tests/unit/test_units.py`: verifies every packaged systemd unit in
//! `data/systemd/*.service` (required keys, session lifetime, indexer low priority, Game Mode BPF scheduler,
//! and `systemd-analyze verify`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn units_dir() -> PathBuf {
    Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../data/systemd")
}

fn parse_unit(path: &Path) -> BTreeMap<(String, String), String> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut section = String::new();
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(name) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            name.clone_into(&mut section);
        } else if let Some((k, v)) = trimmed.split_once('=') {
            map.insert((section.clone(), k.trim().to_owned()), v.trim().to_owned());
        }
    }
    map
}

fn get<'a>(unit: &'a BTreeMap<(String, String), String>, section: &str, key: &str) -> &'a str {
    unit.get(&(section.to_owned(), key.to_owned())).map_or_else(|| panic!("missing [{section}] {key}"), String::as_str)
}

#[test]
fn every_packaged_service_unit_is_described() {
    let mut found: Vec<String> = fs::read_dir(units_dir())
        .expect("read data/systemd")
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".service").then_some(name)
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        vec![
            "neodesk-adblock-update.service",
            "neodesk-adblock.service",
            "neodesk-adobe-update.service",
            "neodesk-android-sync.service",
            "neodesk-bar.service",
            "neodesk-ble-bridge.service",
            "neodesk-cluster-fabric@.service",
            "neodesk-davinci-fix.service",
            "neodesk-explorer.service",
            "neodesk-gpu-driver.service",
            "neodesk-guest-reset.service",
            "neodesk-headless-audio.service",
            "neodesk-indexer.service",
            "neodesk-office-update.service",
            "neodesk-onedrive.service",
            "neodesk-restrictions-time.service",
            "neodesk-restrictions.service",
            "neodesk-update-check.service",
            "neodesk-usbmux-bridge.service",
            "neodesk-vr-bridge.service",
            "neodesk-warm.service",
            "scx_lavd.service",
        ]
    );
    for name in &found {
        let parsed = parse_unit(&units_dir().join(name));
        assert!(!get(&parsed, "Unit", "Description").is_empty(), "{name} lacks Description");
    }
}

#[test]
fn user_units_define_exact_commands_and_session_lifetimes() {
    let user_cases = [
        ("neodesk-warm.service", "/usr/bin/neodesk warm", "neodesk-session.target", "always"),
        ("neodesk-bar.service", "/usr/bin/neodesk bar", "neodesk-session.target", "on-failure"),
        ("neodesk-explorer.service", "/usr/bin/neodesk-explorer", "neodesk-session.target", "on-failure"),
        ("neodesk-indexer.service", "/usr/bin/neodesk indexer serve", "neodesk-session.target", "on-failure"),
    ];
    for (name, exec, wanted_by, restart) in user_cases {
        let unit = parse_unit(&units_dir().join(name));
        assert_eq!(get(&unit, "Service", "ExecStart"), exec, "{name}");
        assert_eq!(get(&unit, "Service", "Restart"), restart, "{name}");
        assert_eq!(get(&unit, "Install", "WantedBy"), wanted_by, "{name}");
        assert_eq!(get(&unit, "Unit", "PartOf"), wanted_by, "{name} stops with NeoDesk session");
        assert!(
            get(&unit, "Unit", "After").split_whitespace().any(|t| t == wanted_by),
            "{name} starts after NeoDesk session"
        );
    }

    // Every per-user NeoDesk unit & timer must guard against starting under system users such as `greeter` (#134)
    // and bind strictly to `neodesk-session.target` so KDE Plasma, GNOME, and COSMIC never auto-start them (#518).
    let system_units = [
        "scx_lavd.service",
        "neodesk-adblock.service",
        "neodesk-adblock-update.service",
        "neodesk-adblock-update.timer",
        "neodesk-cluster-fabric@.service",
        "neodesk-davinci-fix.service",
        "neodesk-gpu-driver.service",
        "neodesk-guest-reset.service",
        "neodesk-restrictions.service",
        "neodesk-restrictions-time.service",
        "neodesk-restrictions-time.timer",
    ];
    for entry in fs::read_dir(units_dir()).expect("read data/systemd") {
        let path = entry.expect("entry").path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if !matches!(path.extension().and_then(|e| e.to_str()), Some("service" | "timer")) {
            continue;
        }
        if system_units.contains(&name) {
            continue;
        }
        let unit = parse_unit(&path);
        assert_eq!(
            get(&unit, "Unit", "ConditionUser"),
            "!@system",
            "{name} must include ConditionUser=!@system so greetd/greeter never starts user services (#134)"
        );
        assert_eq!(
            get(&unit, "Unit", "PartOf"),
            "neodesk-session.target",
            "{name} must be PartOf=neodesk-session.target so it stops cleanly with NeoDesk (#518)"
        );
        if let Some(wanted_by) = unit.get(&("Install".to_owned(), "WantedBy".to_owned())) {
            assert_eq!(
                wanted_by, "neodesk-session.target",
                "{name} must be WantedBy=neodesk-session.target, never global graphical-session/default/timers (#518)"
            );
        }
        if path.extension().and_then(|e| e.to_str()) == Some("timer") {
            assert!(
                unit.contains_key(&("Timer".to_owned(), "OnActiveSec".to_owned())),
                "{name} must schedule relative to session activation with OnActiveSec= (#518)"
            );
            assert!(
                !unit.contains_key(&("Timer".to_owned(), "OnBootSec".to_owned()))
                    && !unit.contains_key(&("Timer".to_owned(), "OnStartupSec".to_owned())),
                "{name} must not use OnBootSec=/OnStartupSec= or it fires immediately on sign-in (#518)"
            );
            assert!(
                !unit.contains_key(&("Timer".to_owned(), "Persistent".to_owned())),
                "{name} uses monotonic timers only, so Persistent= has no effect (#518)"
            );
        }
    }
}

#[test]
fn session_desktop_and_autostart_scope_neodesk_entries() {
    let data_dir = units_dir().join("..");
    let autostart = fs::read_to_string(data_dir.join("autostart/neodesk-setup.desktop")).expect("read autostart");
    assert!(
        autostart.lines().any(|line| line.trim() == "OnlyShowIn=neodesk;"),
        "neodesk-setup.desktop must restrict autostart to OnlyShowIn=neodesk; (#518)"
    );
    let session = fs::read_to_string(data_dir.join("wayland-sessions/neodesk.desktop")).expect("read session");
    assert!(
        session.lines().any(|line| line.trim() == "DesktopNames=neodesk;GNOME"),
        "neodesk.desktop must declare DesktopNames=neodesk;GNOME (#518)"
    );
}

#[test]
fn indexer_runs_at_low_priority_and_scx_lavd_guards_kernel_sched_ext() {
    let idx = parse_unit(&units_dir().join("neodesk-indexer.service"));
    assert_eq!(get(&idx, "Service", "Nice"), "10");
    assert_eq!(get(&idx, "Service", "IOSchedulingClass"), "idle");

    let lavd = parse_unit(&units_dir().join("scx_lavd.service"));
    assert_eq!(get(&lavd, "Unit", "ConditionPathExists"), "/sys/kernel/sched_ext/state");
    assert!(get(&lavd, "Service", "ExecStart").starts_with("/usr/bin/scx_lavd"));
    assert_eq!(get(&lavd, "Install", "WantedBy"), "multi-user.target");
}

#[test]
fn systemd_analyze_accepts_every_packaged_unit() {
    let Some(analyze) =
        ["/usr/bin/systemd-analyze", "/bin/systemd-analyze"].into_iter().find(|p| Path::new(p).is_file())
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    // Short /tmp runtime dir because systemd user sockets are bounded by SUN_LEN.
    let runtime = tempfile::Builder::new().prefix("nd-sd-").tempdir_in("/tmp").expect("runtime tempdir");
    let mut copies = Vec::new();
    for entry in fs::read_dir(units_dir()).expect("read units") {
        let path = entry.expect("entry").path();
        let ext = path.extension().and_then(|e| e.to_str());
        if !matches!(ext, Some("service" | "socket" | "target" | "timer")) {
            continue;
        }
        let name = path.file_name().expect("file_name").to_string_lossy().into_owned();
        let copy = tmp.path().join(&name);
        let text = fs::read_to_string(&path)
            .expect("read unit")
            .replace("/usr/bin/neodesk-shell", "/usr/bin/true")
            .replace("/usr/bin/neodesk-explorer", "/usr/bin/true")
            .replace("/usr/bin/neodesk-compat", "/usr/bin/true")
            .replace("/usr/lib/neodesk/neodesk-update-check", "/usr/bin/true")
            .replace("/usr/lib/neodesk/neodesk-headless-audio", "/usr/bin/true")
            .replace("/usr/lib/neodesk/neodesk-davinci-compat", "/usr/bin/true")
            .replace("/usr/lib/neodesk/neodesk-helper", "/usr/bin/true")
            .replace("/usr/lib/neodesk/neodesk-adblock", "/usr/bin/true")
            .replace("/usr/bin/neodesk", "/usr/bin/true")
            .replace("/usr/bin/scx_lavd", "/usr/bin/true");
        fs::write(&copy, text).expect("write unit copy");
        copies.push((name, copy));
    }
    // All of them are there now: some need another one.
    for (name, copy) in copies {
        let mut cmd = Command::new(analyze);
        let is_system_unit = matches!(
            name.as_str(),
            "scx_lavd.service"
                | "neodesk-adblock.service"
                | "neodesk-adblock.socket"
                | "neodesk-adblock-update.service"
                | "neodesk-adblock-update.timer"
                | "neodesk-davinci-fix.service"
                | "neodesk-gpu-driver.service"
                | "neodesk-guest-reset.service"
                | "neodesk-restrictions.service"
                | "neodesk-restrictions-time.service"
                | "neodesk-restrictions-time.timer"
        );
        if !is_system_unit {
            cmd.arg("--user");
        }
        let output =
            cmd.arg("verify").arg(&copy).env("XDG_RUNTIME_DIR", runtime.path()).output().expect("run systemd-analyze");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{name}: systemd-analyze verify failed: {stderr}");
    }
}

#[test]
fn every_packaged_systemd_unit_is_installed_by_pkgbuild() {
    let pkgbuild_path = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../packaging/arch/PKGBUILD");
    let pkgbuild = fs::read_to_string(&pkgbuild_path).expect("read packaging/arch/PKGBUILD");
    for entry in fs::read_dir(units_dir()).expect("read data/systemd") {
        let path = entry.expect("entry").path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        assert!(
            pkgbuild.contains(&format!("data/systemd/{name}")),
            "packaging/arch/PKGBUILD must install data/systemd/{name}"
        );
    }
}

#[test]
fn greetd_silent_handoff_never_deadlocks_on_plymouth_quit_wait() {
    let greetd_dir = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../data/greetd");
    let silent = parse_unit(&greetd_dir.join("greetd-silent.conf"));
    assert!(
        !get(&silent, "Unit", "After").contains("plymouth-quit-wait.service"),
        "greetd-silent.conf must not wait on plymouth-quit-wait.service while conflicting with plymouth-quit.service"
    );
    assert_eq!(get(&silent, "Service", "Type"), "simple");
    assert!(
        get(&silent, "Service", "ExecStartPre").contains("plymouth quit --retain-splash"),
        "greetd must retain the Plymouth splash frame until the Wayland greeter draws"
    );

    let pqw = parse_unit(&greetd_dir.join("plymouth-quit-wait-neodesk.conf"));
    assert_eq!(get(&pqw, "Unit", "ConditionPathExists"), "!/etc/greetd/config.toml");
}
