// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-camera`: native frosted-glass GTK 4 Camera & Photo Booth application (`neodesk camera`).

mod capture;
mod window;

use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.Camera";

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let demo_mode = std::env::args().any(|a| a == "--demo");
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::FLAGS_NONE);
    app.connect_startup(|_| {
        if let Some(display) = gdk::Display::default() {
            window::install_style(&display);
        }
    });
    app.connect_activate(move |app| {
        if let Some(existing) = app.windows().into_iter().next() {
            existing.present();
            return;
        }
        window::CameraWindow::open(app, demo_mode);
    });
    // Pass only program name to GTK so `--demo` is never rejected as an unknown GApplication flag.
    let prog = std::env::args().next().unwrap_or_else(|| "neodesk-camera".to_owned());
    if app.run_with_args(&[prog.as_str()]) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
