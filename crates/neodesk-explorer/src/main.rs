// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-explorer`: File Explorer's resident process (`neodesk-explorer.service` starts it; `neodesk explorer`
//! reaches it through `$XDG_RUNTIME_DIR/neodesk-explorer.sock`, or starts it with `--open` when it is not running).
//!
//! It stays running with no window open, as `explorer.exe` does (Q18), so a key reaches a drawn window in a few
//! milliseconds. SIGTERM and SIGINT end it cleanly (the socket is removed); if the compositor goes away, GTK closes
//! the display and the process ends so systemd starts a fresh one.

mod app;
mod archive;
mod boxes;
mod card_layout;
mod chooser;
mod chrome;
mod cleanup_dialog;
mod clock;
mod dialogs;
mod disk_tools;
mod display;
mod dnd;
mod fonts;
mod format_dialog;
mod general_page;
mod home;
mod icons;
mod jobs;
mod layout_flyout;
mod menu;
mod menu_popover;
mod mica;
mod model;
mod network;
mod overflow;
mod portal;
mod portal_extras;
mod portal_inhibit;
mod properties;
mod properties_extra;
mod quicklook;
mod ring;
mod selection_rectangle;
mod services;
mod session;
mod settings;
mod settings_pages;
mod sidebar;
mod speed_graph;
mod strings;
mod style;
mod tab;
mod tab_width;
mod udisks;
mod usage_ring;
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
/// `[appearance] animations` at which File Explorer animates (`reduced` and `off` turn its animations off).
const FULL_MOTION: &str = "full";

fn fail(message: &str) -> ExitCode {
    glib::g_critical!("neodesk-explorer", "{message}");
    ExitCode::FAILURE
}

/// When the application starts: it stays resident, shows the tabs of a run that crashed (WIN-08: the run before
/// crashed, or was killed: its tabs come back in a window of their own, as Files relaunches) and opens `open`.
fn on_activate(
    app: &gtk::Application,
    explorer: &Rc<app::Explorer>,
    open: Option<Vec<String>>,
    started: Option<f64>,
    state_home: &std::path::Path,
) {
    let held: RefCell<Option<gio::ApplicationHoldGuard>> = RefCell::default();
    let first = RefCell::new(open);
    let opener = Rc::clone(explorer);
    let recovered = RefCell::new(session::begin(state_home, &session::instance()));
    app.connect_activate(move |app| {
        held.replace(Some(app.hold())); // resident: stays with no window open
        if let Some((places, shown)) = recovered.take() {
            opener.open_window(places, None).select(shown);
        }
        if let Some(paths) = first.take()
            && let Err(missing) = opener.open(&paths, started)
        {
            glib::g_warning!("neodesk-explorer", "{missing}"); // also told on screen; this process stays, resident
        }
    });
}

/// "Use system setting" (THEME-02): the desktop's colour-scheme preference, as GTK has it from the settings portal (or
/// `org.gnome.desktop.interface color-scheme` without one), followed while File Explorer runs.
fn follow_colour_scheme(settings: &gtk::Settings, services: &Rc<services::Services>) {
    let tell = |settings: &gtk::Settings, services: &services::Services| {
        services.set_desktop_scheme(match settings.gtk_interface_color_scheme() {
            gtk::InterfaceColorScheme::Light => Some(true),
            gtk::InterfaceColorScheme::Dark => Some(false),
            _ => None,
        });
    };
    tell(settings, services);
    let weak = Rc::downgrade(services);
    settings.connect_gtk_interface_color_scheme_notify(move |settings| {
        if let Some(services) = weak.upgrade() {
            tell(settings, &services);
        }
    });
}

/// File Explorer's icons, and NeoDesk's look that File Explorer takes, followed while it runs: the colour scheme, the accent (THEME-04: at once
/// when NeoDesk's theme changes) and reduced motion (THEME-08, A11Y-04: `WinUI`'s animations, off when NeoDesk's are
/// reduced or off).
fn follow_desktop(display: &gtk::gdk::Display, services: &Rc<services::Services>, accent: gtk::CssProvider) {
    icons::register(display);
    // Keep Explorer's font & manual font-rendering synchronized with GSettings while preserving
    // Explorer's light/dark Win11 file icon theme management (`icons::follow_palette`) (`#159`, `#163`).
    neodesk_services::theming::follow_gsettings_interface(display, false);
    let settings = gtk::Settings::for_display(display);
    follow_colour_scheme(&settings, services);
    let motion = |settings: &gtk::Settings, services: &services::Services| {
        settings.set_gtk_enable_animations(services.config.borrow().appearance.animations == FULL_MOTION);
    };
    motion(&settings, services);
    let shared = Rc::downgrade(services);
    services.listen(move |change| {
        if change == services::Change::Look
            && let Some(services) = shared.upgrade()
        {
            accent.load_from_string(&style::accent_css(&services.accent()));
            motion(&settings, &services);
        }
        glib::ControlFlow::Continue
    });
}

fn main() -> ExitCode {
    let started = ipc::boot_clock_now();
    // first, while this is the only thread; a system whose allocator does not take it only keeps more memory
    let _ = neodesk_core::memory::return_large_buffers();
    neodesk_core::memory::keep_gpu_caches(); // a window or folder opened long after the last keeps GTK's GL programs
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
    // File Explorer IS the `org.freedesktop.impl.portal.desktop.neodesk` backend: disable GTK's own portal client
    // before `gtk::init()` so it never deadlocks for 75 s waiting on `xdg-desktop-portal` to activate itself.
    gtk::disable_portals();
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
    fonts::register(&pangocairo::FontMap::default()); // GTK lays text out with this thread's default font map
    let services = services::Services::new(dirs);
    let accent = style::install(&display, &services.accent());
    follow_desktop(&display, &services, accent);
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
    let file_chooser = explorer.serve_file_chooser();
    let state_home = services.dirs.state_home.clone();
    on_activate(&app, &explorer, open, started, &state_home);
    let status = app.run_with_args::<&str>(&[]);
    services.session.finish(); // the tabs kept last are on disk
    session::end(&state_home); // a clean end: the next start is not a crash's
    serving.remove();
    if let Some(id) = file_chooser {
        gio::bus_unown_name(id);
    }
    if let Some(id) = file_manager {
        gio::bus_unown_name(id);
    }
    drop(listening);
    icons::shutdown();
    if status == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
