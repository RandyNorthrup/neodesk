// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-view`: native GTK 4 Image Viewer (`neodesk view FILE…`).

mod editor;
mod editor_ui;
mod folder;
mod picture;
mod window;
mod zoom;

use std::io::Write;
use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.ImageViewer";
const USAGE: &str = "neodesk view FILE\u{2026}   open each file in its own window\n";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    // Convert path arguments into URIs so filenames starting with "-" are never misparsed as flags.
    let mut gapp_args: Vec<String> = Vec::with_capacity(args.len());
    if let Some(prog) = args.first() {
        gapp_args.push(prog.clone());
    }
    let mut after_sep = false;
    for arg in args.iter().skip(1) {
        if !after_sep && arg == "--" {
            after_sep = true;
            continue;
        }
        if !after_sep && (arg == "-h" || arg == "--help") {
            let _ = std::io::stdout().write_all(USAGE.as_bytes());
            return ExitCode::SUCCESS;
        }
        gapp_args.push(gio::File::for_commandline_arg(arg).uri().to_string());
    }

    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::HANDLES_OPEN);
    app.connect_startup(|_| {
        if let Some(display) = gdk::Display::default() {
            window::install_style(&display);
        }
    });
    app.connect_open(|app, files, _| {
        for file in files {
            if let Some(path) = file.path() {
                let _ = window::ViewerWindow::open(app, &path);
            }
        }
    });
    app.connect_activate(|app| {
        if app.windows().is_empty() {
            let _ = std::io::stderr().write_all(USAGE.as_bytes());
        }
    });

    let arg_refs: Vec<&str> = gapp_args.iter().map(String::as_str).collect();
    if app.run_with_args(&arg_refs) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
