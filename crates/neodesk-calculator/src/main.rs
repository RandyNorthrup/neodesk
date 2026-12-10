// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-calculator`: Windows 11-style native GTK 4 Calculator (`neodesk calculator`).

mod engine;
mod window;

use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.Calculator";

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::FLAGS_NONE);
    app.connect_startup(|_| {
        if let Some(display) = gdk::Display::default() {
            window::install_style(&display);
        }
    });
    app.connect_activate(|app| {
        if let Some(existing) = app.windows().into_iter().next() {
            existing.present();
            return;
        }
        window::CalcWindow::open(app);
    });
    if app.run() == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
