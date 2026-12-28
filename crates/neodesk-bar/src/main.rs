// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-bar` (run by `neodesk bar`, started by neodesk-bar.service): the bar in a process of its own, as Waybar
//! was (`neodesk.bar.main` and the Python command's `bar`).
//!
//! A process of its own: a problem in the bar never takes the dock and menus with it, and programs started from the
//! bar keep running when it restarts (they run in scopes of their own). It does nothing while `[bar] enabled` is
//! false (Waybar is still the bar: never a second one), follows the config file (the theme and `[bar]` apply at once,
//! and turning the bar off ends it), and ends on SIGTERM or SIGINT or when the compositor goes away.

use std::cell::Cell;
use std::io::{self, Write};
use std::process::ExitCode;
use std::rc::Rc;

use gtk4::gdk;
use gtk4::prelude::*;
use neodesk_bar::bars::{Bars, Feeds};
use neodesk_bar::nm::Nm;
use neodesk_bar::sources::{self, Hyprland, NeoDeskClient};
use neodesk_bar::{dbus, log, theming};
use neodesk_core::config::{self, Config};
use neodesk_core::config_watch::Follow;
use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::theme::model;

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

fn say(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
}

fn complain(text: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "neodesk: {text}");
}

/// The theme `settings` name (Rose Gold when it does not load: never for a valid config).
fn use_theme(settings: &Config) {
    match model::builtin(&settings.appearance.theme) {
        Ok(theme) => theming::use_theme(theme),
        Err(err) => log::warn(&format!("the bar keeps its theme: {err}")),
    }
}

/// The bar's sources on this machine (None where a service is missing, e.g. no system bus).
fn feeds() -> Feeds {
    let context = glib::MainContext::default();
    let system_bus = context.block_on(dbus::connect(zbus::Address::system())).ok();
    let session_bus = context.block_on(dbus::connect(zbus::Address::session())).ok();
    let network = system_bus.clone().map(|bus| context.block_on(Nm::new(bus)));
    let neodesk_comp = NeoDeskClient::of_session("the bar will not see workspace or active-window changes");
    let hyprland = if neodesk_comp.is_none() {
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        let folder = sources::hyprland_dir(runtime.as_deref(), signature.as_deref());
        folder.filter(|f| f.is_dir()).map(|f| Hyprland::new(f, "the bar will not see workspace changes"))
    } else {
        None
    };
    Feeds { neodesk_comp, hyprland, network: network.map(|n: Rc<Nm>| n), system_bus, session_bus }
}

/// Show the bar on every monitor until SIGTERM/SIGINT, until the bar is turned off, or until the compositor goes away.
fn serve(dirs: &XdgDirs, settings: &Config) -> u8 {
    // The bar reads theme/settings directly from config.toml; never stall login waiting on xdg-desktop-portal.
    gtk4::disable_portals();
    if gtk4::init().is_err() {
        log::warn("no Wayland display: the bar must run inside the graphical session");
        return EXIT_FAILED;
    }
    let Some(display) = gdk::Display::default() else {
        log::warn("no Wayland display: the bar must run inside the graphical session");
        return EXIT_FAILED;
    };
    neodesk_services::theming::follow_gsettings_interface(&display, true);
    use_theme(settings);
    let shown = Bars::new_with_config(settings, &display, feeds(), dirs.home.clone());
    shown.show();
    // Return start-up shader/thumbnail allocations to the OS and reclaim after flyouts/previews hide.
    neodesk_core::memory::settle();
    let toplevels = gtk4::Window::toplevels();
    for i in 0..toplevels.n_items() {
        if let Some(win) = toplevels.item(i).and_downcast::<gtk4::Window>() {
            win.connect_hide(|_| neodesk_core::memory::settle());
        }
    }
    toplevels.connect_items_changed(|list, pos, _removed, added| {
        for i in pos..pos + added {
            if let Some(win) = list.item(i).and_downcast::<gtk4::Window>() {
                win.connect_hide(|_| neodesk_core::memory::settle());
            }
        }
    });
    let main_loop = glib::MainLoop::new(None, false);
    let follow = {
        let (main_loop, shown) = (main_loop.clone(), shown.clone());
        Follow::new(
            &dirs.config_file(),
            "the bar",
            Box::new(move |changed: Config| {
                if changed.bar.enabled {
                    use_theme(&changed);
                    shown.apply_config(&changed);
                } else {
                    main_loop.quit();
                }
            }),
        )
    };
    let follow = match follow {
        Ok(follow) => Some(follow),
        Err(err) => {
            log::warn(&format!("the bar cannot follow the config file: {}", err.message()));
            None
        }
    };
    for signal in [SIGTERM, SIGINT] {
        let main_loop = main_loop.clone();
        glib_unix::unix_signal_add_local(signal, move || {
            main_loop.quit();
            glib::ControlFlow::Break
        });
    }
    let closed_error = Rc::new(Cell::new(false));
    {
        let (main_loop, closed_error) = (main_loop.clone(), Rc::clone(&closed_error));
        display.connect_closed(move |_, is_error| {
            if is_error {
                log::warn("the Wayland display closed with a protocol error");
                closed_error.set(true);
            }
            main_loop.quit();
        });
    }
    main_loop.run();
    if let Some(follow) = follow {
        follow.cancel();
    }
    if closed_error.get() { EXIT_FAILED } else { EXIT_OK }
}

fn run() -> u8 {
    let dirs = match paths::resolve() {
        Ok(dirs) => dirs,
        Err(err) => {
            complain(&err.to_string());
            return EXIT_FAILED;
        }
    };
    let settings = match config::load(&dirs.config_file()) {
        Ok(settings) => settings,
        Err(err) => {
            complain(&err.to_string());
            return EXIT_FAILED;
        }
    };
    if !settings.bar.enabled {
        // Waybar is still the bar: never show a second one
        say("neodesk: the bar is off ([bar] enabled = false in the config)");
        return EXIT_OK;
    }
    serve(&dirs, &settings)
}

fn main() -> ExitCode {
    let _ = neodesk_core::memory::return_large_buffers();
    ExitCode::from(run())
}
