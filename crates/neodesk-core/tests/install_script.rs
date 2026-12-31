// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Runs functions of the package's install script (`packaging/arch/neodesk.install`) with commands that only take notes.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn script() -> PathBuf {
    // Asked while the test runs: a red drill runs a copy of the repository, and Cargo reuses this program there.
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../packaging/arch/neodesk.install")
}

/// Run `find_network_devices` with a `firewall-offline-cmd` that ends with `code`. Returns what it was asked so far.
fn find_network_devices(root: &Path, code: u8) -> String {
    let (tools, asked) = (root.join("bin"), root.join("asked"));
    fs::create_dir_all(&tools).unwrap();
    let tool = tools.join("firewall-offline-cmd");
    fs::write(&tool, format!("#!/bin/sh\necho \"$@\" >>'{}'\nexit {code}\n", asked.display())).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let status = Command::new("bash")
        .args(["-ec", ". \"$1\"; PATH=\"$2:$PATH\"; find_network_devices \"$3\"", "bash"])
        .args([&script(), &tools, &root.join("state")])
        .status()
        .expect("run bash");
    assert!(status.success());
    fs::read_to_string(asked).unwrap_or_default()
}

#[test]
fn the_firewall_lets_printers_answer_and_an_administrator_can_close_it_again() {
    let root = tempfile::tempdir().unwrap();
    let asked = find_network_devices(root.path(), 1);
    assert_eq!(asked, "--zone=public --add-service=mdns\n", "the firewall has a problem: the next update tries again");
    let asked = find_network_devices(root.path(), 0);
    let both = "--zone=public --add-service=mdns\n--zone=home --add-service=mdns --add-service=ws-discovery-client\n";
    assert!(asked.ends_with(both), "{asked}");
    assert_eq!(find_network_devices(root.path(), 0), asked, "an update opens nothing again");
}

#[test]
fn the_firewall_is_set_up_in_an_installation_image_too() {
    // Nothing runs in an image, so the call must not depend on a running systemd: bash prints what depends on nothing
    // with four spaces.
    let print = Command::new("bash").args(["-ec", ". \"$1\"; declare -f post_install", "bash"]).arg(script()).output();
    let post_install = String::from_utf8(print.expect("run bash").stdout).unwrap();
    assert!(post_install.contains("\n    find_network_devices /var/lib/neodesk || true;\n"), "{post_install}");
}
