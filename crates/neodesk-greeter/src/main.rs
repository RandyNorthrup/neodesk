// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-greeter`: native GTK 4 frosted-glass Wayland login screen for `greetd` (replaces SDDM).

mod protocol;
mod sessions;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::sessions::{GreeterConfig, SYSTEM_CONFIG};

const APP_ID: &str = "org.neodesk.Greeter";

fn main() -> ExitCode {
    let config_path =
        std::env::var_os("NEODESK_GREETER_CONFIG").map_or_else(|| PathBuf::from(SYSTEM_CONFIG), PathBuf::from);
    let cfg = GreeterConfig::load(&config_path);
    let socket = std::env::var_os("GREETD_SOCK").map(PathBuf::from);

    // The greeter runs under the isolated `greeter` user without a portal daemon: disable GTK portals immediately.
    gtk::disable_portals();
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    let cfg_style = cfg.clone();
    app.connect_startup(move |_| {
        if let Some(display) = gdk::Display::default() {
            window::install_style(&display, &cfg_style.theme);
        }
    });
    app.connect_activate(move |app| {
        window::GreeterWindow::open(app, &cfg, socket.clone());
    });

    if app.run_with_args::<&str>(&[]) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
