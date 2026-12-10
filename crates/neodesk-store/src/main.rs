// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-store`: Native frosted-glass GTK 4 **App Store** (`neodesk store`).

mod catalog;
mod showcase;
mod window;

use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.AppStore";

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
        window::StoreWindow::open(app);
    });
    if app.run() == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
