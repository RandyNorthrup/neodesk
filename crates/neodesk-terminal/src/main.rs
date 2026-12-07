// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-terminal`: native frosted-glass pure-Rust GTK 4 Terminal (`neodesk terminal [-- CMD...]`).

mod pty;
mod screen;
mod window;

use std::io::Write;
use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.Terminal";
const USAGE: &str = "neodesk terminal [-e CMD...]   open NeoDesk frosted-glass Terminal\n";

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "-h" || a == "--help") {
        let _ = std::io::stdout().write_all(USAGE.as_bytes());
        return ExitCode::SUCCESS;
    }
    let command: Option<Vec<String>> = match args.first().map(String::as_str) {
        Some("-e" | "--") if args.len() > 1 => Some(args[1..].to_vec()),
        _ => None,
    };

    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    app.connect_startup(|_| {
        if let Some(display) = gdk::Display::default() {
            window::install_style(&display);
        }
    });
    app.connect_activate(move |app| {
        let _ = window::TerminalWindow::open(app, command.clone());
    });
    let app_sig = app.clone();
    glib_unix::unix_signal_add_local(15, move || {
        for win in app_sig.windows() {
            win.close();
        }
        glib::ControlFlow::Break
    });

    if app.run_with_args(&["neodesk-terminal"]) == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
