// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A message bus of a test's own.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

/// A private message bus with no activatable services (so no real file manager can start).
pub struct PrivateBus {
    pub daemon: Child,
    pub address: String,
    _folder: tempfile::TempDir,
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// Where the bus socket goes: a private folder with a short path (socket paths must stay under 108 bytes).
const SOCKET_ROOT: &str = "/tmp";

pub fn private_bus() -> PrivateBus {
    let folder = tempfile::Builder::new().prefix("nd-bus-").tempdir_in(SOCKET_ROOT).unwrap();
    let config = folder.path().join("bus.conf");
    fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
            folder.path().display()
        ),
    )
    .unwrap();
    // The bus ends with its test, even when that aborts.
    let mut daemon = Command::new("setpriv")
        .args(["--pdeathsig", "KILL", "dbus-daemon"])
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address=1"])
        .env_clear()
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
    assert!(address.starts_with("unix:"), "dbus-daemon did not start: {address:?}");
    PrivateBus { daemon, address: address.trim().to_owned(), _folder: folder }
}

pub fn connect(bus: &PrivateBus) -> gio::DBusConnection {
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    gio::DBusConnection::for_address_sync(&bus.address, flags, None, gio::Cancellable::NONE).unwrap()
}
