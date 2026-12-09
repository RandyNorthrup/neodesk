// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-edit`: native frosted-glass tabbed Text & Codepad Editor (`neodesk edit [FILE…]`).

mod menubar;
mod syntax;
mod window;

use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.neodesk.TextEditor";
const USAGE: &str = "neodesk edit [FILE\u{2026}]   open files in NeoDesk Text Editor\n";

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().collect();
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
    let win_slot: Rc<RefCell<Option<Rc<window::EditorWindow>>>> = Rc::default();
    app.connect_startup(|_| {
        if let Some(display) = gdk::Display::default() {
            window::install_style(&display);
        }
    });
    let slot_open = Rc::clone(&win_slot);
    app.connect_open(move |app, files, _| {
        let paths: Vec<PathBuf> = files.iter().filter_map(gio::File::path).collect();
        if let Some(existing) = slot_open.borrow().as_ref() {
            for p in &paths {
                existing.open_file(p);
            }
        } else {
            let w = window::EditorWindow::open(app, &paths);
            slot_open.replace(Some(w));
        }
    });
    let slot_act = Rc::clone(&win_slot);
    app.connect_activate(move |app| {
        if app.windows().is_empty() {
            let w = window::EditorWindow::open(app, &[]);
            slot_act.replace(Some(w));
        }
    });

    let refs: Vec<&str> = gapp_args.iter().map(String::as_str).collect();
    if app.run_with_args(&refs) == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
