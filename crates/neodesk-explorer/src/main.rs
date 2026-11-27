// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-explorer`: File Explorer's resident process (`neodesk-explorer.service` starts it; `neodesk explorer`
//! reaches it through `$XDG_RUNTIME_DIR/neodesk-explorer.sock`, or starts it with `--open` when it is not running).
//!
//! It stays running with no window open, as `explorer.exe` does (Q18), so a key reaches a drawn window in a few
//! milliseconds. SIGTERM and SIGINT end it cleanly (the socket is removed); if the compositor goes away, GTK closes
//! the display and the process ends so systemd starts a fresh one.

mod app;
mod boxes;
mod chrome;
mod clock;
mod dialogs;
mod home;
mod icons;
mod jobs;
mod layout_flyout;
mod menu;
mod mica;
mod model;
mod overflow;
mod properties;
mod ring;
mod services;
mod sidebar;
mod strings;
mod style;
mod tab;
mod tab_width;
mod views;
mod window;

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::process::ExitCode;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::ipc::{self, Listening};
use neodesk_core::paths;

/// The application id (the branding rule: `org.neodesk.FileExplorer`).
const APP_ID: &str = "org.neodesk.FileExplorer";
const OPEN: &str = "--open";

fn fail(message: &str) -> ExitCode {
    glib::g_critical!("neodesk-explorer", "{message}");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let started = ipc::boot_clock_now();
    // first, while this is the only thread; a system whose allocator does not take it only keeps more memory
    let _ = neodesk_core::memory::return_large_buffers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let open: Option<Vec<String>> = match args.split_first() {
        Some((first, rest)) if first == OPEN => Some(rest.to_vec()),
        None => None,
        Some(_) => return fail("usage: neodesk-explorer [--open PATH…]"),
    };
    let dirs = match paths::resolve() {
        Ok(dirs) => dirs,
        Err(err) => return fail(&err.to_string()),
    };
    let socket = match dirs.socket(ipc::EXPLORER_SOCKET) {
        Ok(socket) => socket,
        Err(err) => return fail(&err.to_string()),
    };
    let listening = match Listening::at(&socket) {
        Ok(listening) => Rc::new(listening),
        Err(err) => {
            // already running: hand the request over, as a second copy of explorer.exe would
            if let Some(paths) = open {
                let request =
                    ipc::Request::new("open").with("paths", paths).with("started", started.unwrap_or_default());
                return match ipc::call(&socket, &request, ipc::DEFAULT_TIMEOUT) {
                    Ok(_) => ExitCode::SUCCESS,
                    Err(refused) => fail(&refused.to_string()),
                };
            }
            return fail(&err.to_string());
        }
    };
    // Single instance is the socket's; the application id names the windows and the desktop entry.
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    glib::set_prgname(Some(APP_ID)); // its dialogs are its windows too: GTK names a window without an application by this
    if gtk::init().is_err() {
        return fail("no Wayland display: File Explorer must run inside the graphical session");
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return fail("no Wayland display: File Explorer must run inside the graphical session");
    };
    for signal in [nix::sys::signal::Signal::SIGTERM, nix::sys::signal::Signal::SIGINT] {
        let quitting = app.downgrade();
        glib_unix::unix_signal_add_local(signal as i32, move || {
            if let Some(app) = quitting.upgrade() {
                app.quit();
            }
            glib::ControlFlow::Break
        });
    }
    let quitting = app.downgrade();
    display.connect_closed(move |_, _| {
        if let Some(app) = quitting.upgrade() {
            app.quit();
        }
    });
    let services = services::Services::new(dirs);
    let accent = services.accent();
    style::install(&display, &accent);
    icons::register(&display);
    // text that can be selected is not selected by going to it, as in Windows
    gtk::Settings::for_display(&display).set_gtk_label_select_on_focus(false);
    let (shown, shared) = (display.clone(), Rc::downgrade(&services));
    let shade = move || {
        if let Some(services) = shared.upgrade() {
            let light = services.palette.get() == services::Palette::Light;
            icons::follow_palette(&shown, light);
        }
    };
    shade();
    let cache = services.dirs.cache_dir();
    glib::idle_add_local_once(move || icons::remove_made(&cache));
    services.listen(move |change| {
        if change == services::Change::Theme {
            shade();
        }
        glib::ControlFlow::Continue
    });
    let explorer = app::Explorer::new(&app, Rc::clone(&services));
    let handlers = explorer.handlers();
    let server = Rc::clone(&listening);
    let serving = glib_unix::unix_fd_add_local(listening.listener.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
        let _ = ipc::answer_one(&server.listener, &handlers); // a client that went away has nothing to be told
        glib::ControlFlow::Continue
    });
    let file_manager = explorer.serve_file_manager();
    let held: RefCell<Option<gio::ApplicationHoldGuard>> = RefCell::default();
    let first = RefCell::new(open);
    let opener = Rc::clone(&explorer);
    app.connect_activate(move |app| {
        held.replace(Some(app.hold())); // resident: stays with no window open
        if let Some(paths) = first.take()
            && let Err(missing) = opener.open(&paths, started)
        {
            glib::g_warning!("neodesk-explorer", "{missing}"); // also told on screen; this process stays, resident
        }
    });
    let status = app.run_with_args::<&str>(&[]);
    serving.remove();
    if let Some(id) = file_manager {
        gio::bus_unown_name(id);
    }
    drop(listening);
    if status == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
