// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-terminal`: native frosted-glass pure-Rust GTK 4 Terminal (`neodesk terminal [--cwd DIR] [-e CMD...]`).

mod pty;
mod screen;
mod window;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.Terminal";
const USAGE: &str = "neodesk terminal [--cwd DIR] [-e CMD...]   open NeoDesk frosted-glass Terminal\n";

fn parse_args(args: &[String]) -> (Option<PathBuf>, Option<Vec<String>>) {
    let mut cwd = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cwd" | "--working-directory" => {
                if let Some(dir) = args.get(i + 1) {
                    let resolved = neodesk_core::paths::resolve().map_or_else(
                        |_| PathBuf::from(dir),
                        |dirs| neodesk_core::drives::resolve_path_or_original(dir, &dirs),
                    );
                    cwd = Some(resolved);
                    i += 2;
                    continue;
                }
                i += 1;
            }
            "-e" | "--" => {
                let rest = &args[i + 1..];
                return (cwd, (!rest.is_empty()).then(|| rest.to_vec()));
            }
            _ => i += 1,
        }
    }
    (cwd, None)
}

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "-h" || a == "--help") {
        let _ = std::io::stdout().write_all(USAGE.as_bytes());
        return ExitCode::SUCCESS;
    }
    let (cwd, command) = parse_args(&args);

    // NeoDesk Terminal syncs theme/wallpaper directly from config.toml; skip portal queries for instant startup.
    gtk::disable_portals();
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    let provider_slot = std::rc::Rc::new(std::cell::RefCell::new(None::<gtk::CssProvider>));
    let provider_startup = std::rc::Rc::clone(&provider_slot);
    app.connect_startup(move |_| {
        if let Some(display) = gdk::Display::default() {
            provider_startup.replace(Some(window::install_style(&display)));
        }
    });
    app.connect_activate(move |app| {
        let css_provider = provider_slot.borrow().clone();
        let _ = window::TerminalWindow::open(app, css_provider, command.clone(), cwd.clone());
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
