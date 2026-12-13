// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-setup`: native GTK 4 frosted-glass First-Run Setup & Migration Wizard (`neodesk setup`).

mod migrate;
mod model;
mod restore_ui;
mod window;

use std::io::Write;
use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::helper;

const APP_ID: &str = "org.neodesk.Setup";

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--check-components") {
        let total = helper::MANDATORY_SYSTEM_PACKAGES.len();
        let missing = model::missing_host_components();
        let _ = writeln!(
            std::io::stdout(),
            "mandatory components: {}/{total} installed{}",
            total - missing.len(),
            if missing.is_empty() { String::new() } else { format!(" (missing: {})", missing.join(", ")) },
        );
        return if missing.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    if args.iter().any(|a| a == "--install-components") {
        return match model::install_mandatory_components(&helper::run_status) {
            Ok(()) => {
                let _ = writeln!(std::io::stdout(), "all mandatory NeoDesk system components installed");
                ExitCode::SUCCESS
            }
            Err(err) => {
                let _ = writeln!(std::io::stderr(), "neodesk-setup: {err}");
                ExitCode::FAILURE
            }
        };
    }
    let restore_only = args.iter().any(|a| a == "--restore");
    if !restore_only
        && args.iter().any(|a| a == "--if-needed")
        && let Ok(dirs) = neodesk_core::paths::resolve()
        && model::is_complete(&dirs)
    {
        return ExitCode::SUCCESS;
    }
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::FLAGS_NONE);
    app.connect_activate(move |app| {
        if let Some(existing) = app.windows().into_iter().next() {
            existing.present();
            return;
        }
        window::SetupWindow::open(app, restore_only);
    });
    let empty: [&str; 0] = [];
    if app.run_with_args(&empty) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
