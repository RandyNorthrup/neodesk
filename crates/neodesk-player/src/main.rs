// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-player`: native GTK 4 Video & Audio Media Player (`neodesk play [FILE…]`).

mod playlist;
mod window;

use std::cell::Cell;
use std::io::Write;
use std::process::ExitCode;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.MediaPlayer";
const USAGE: &str = "neodesk play [--demo] [FILE\u{2026}]   open video or audio files in NeoDesk Media Player\n";

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().collect();
    let demo = Rc::new(Cell::new(false));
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
        if !after_sep && arg == "--demo" {
            demo.set(true);
            continue;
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
        let paths: Vec<_> = files.iter().filter_map(FileExt::path).collect();
        if !paths.is_empty() {
            let _ = window::PlayerWindow::open(app, &paths, false);
        }
    });
    let demo_flag = Rc::clone(&demo);
    app.connect_activate(move |app| {
        if app.windows().is_empty() {
            let _ = window::PlayerWindow::open(app, &[], demo_flag.get());
        }
    });

    let refs: Vec<&str> = gapp_args.iter().map(String::as_str).collect();
    if app.run_with_args(&refs) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
