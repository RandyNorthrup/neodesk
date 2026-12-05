// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-setup`: native GTK 4 frosted-glass First-Run Setup Wizard (`neodesk setup`).

mod model;
mod window;

use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gio, glib};

const APP_ID: &str = "org.neodesk.Setup";

fn main() -> ExitCode {
    if std::env::args().any(|a| a == "--if-needed")
        && let Ok(dirs) = neodesk_core::paths::resolve()
        && model::is_complete(&dirs)
    {
        return ExitCode::SUCCESS;
    }
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::FLAGS_NONE);
    app.connect_activate(|app| {
        if let Some(existing) = app.windows().into_iter().next() {
            existing.present();
            return;
        }
        window::SetupWindow::open(app);
    });
    if app.run() == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
