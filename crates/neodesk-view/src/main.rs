// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-view`: native GTK 4 Image Viewer (`neodesk view FILE…`).

mod editor;
mod editor_ui;
mod folder;
mod pdf;
mod picture;
mod window;
mod zoom;

use std::cell::Cell;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use neodesk_core::paths;

const APP_ID: &str = "org.neodesk.ImageViewer";
const MARKUP_REQUEST_FILE: &str = "neodesk-view-markup.txt";
const USAGE: &str = "neodesk view FILE\u{2026}   open each file in its own window (--markup opens inline editor)\n";

/// Consume a one-shot runtime markup request written by `neodesk-shell` when a screenshot thumbnail is clicked.
fn consume_markup_request(path: &Path) -> bool {
    let Ok(dirs) = paths::resolve() else {
        return false;
    };
    let Some(runtime_dir) = dirs.runtime_dir else {
        return false;
    };
    let marker = runtime_dir.join(MARKUP_REQUEST_FILE);
    let Ok(raw) = std::fs::read_to_string(&marker) else {
        return false;
    };
    let requested = Path::new(raw.trim());
    let matches =
        requested == path || requested.canonicalize().ok().zip(path.canonicalize().ok()).is_some_and(|(a, b)| a == b);
    if matches {
        let _ = std::fs::remove_file(&marker);
    }
    matches
}

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().collect();
    let start_in_markup = Rc::new(Cell::new(false));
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
        if !after_sep && arg == "--markup" {
            start_in_markup.set(true);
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
    let markup_flag = Rc::clone(&start_in_markup);
    app.connect_open(move |app, files, _| {
        for file in files {
            if let Some(path) = file.path() {
                let open_markup = markup_flag.get() || consume_markup_request(&path);
                let _ = window::ViewerWindow::open_with_markup(app, &path, open_markup);
            }
        }
    });
    app.connect_activate(|app| {
        if let Some(existing) = app.windows().into_iter().next() {
            existing.present();
            return;
        }
        let _ = window::ViewerWindow::open_empty(app);
    });

    let arg_refs: Vec<&str> = gapp_args.iter().map(String::as_str).collect();
    if app.run_with_args(&arg_refs) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
