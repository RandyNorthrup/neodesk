//! `neodesk-shell`: NeoDesk's resident desktop process (`neodesk warm` runs it; `neodesk-warm.service` starts it).
//!
//! It serves `$XDG_RUNTIME_DIR/neodesk-warm.sock` with the Python warm host's requests and replies. If the compositor
//! goes away, GTK closes the display and the process exits so systemd starts a fresh one; SIGTERM and SIGINT end it
//! cleanly (the socket is removed).

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::process::ExitCode;
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use neodesk_core::ipc::{self, Listening};
use neodesk_core::paths;
use neodesk_shell::shell::Shell;

const APP_ID: &str = "org.neodesk.Warm";

fn fail(message: &str) -> ExitCode {
    glib::g_critical!("neodesk-shell", "{message}");
    ExitCode::FAILURE
}

/// `neodesk-shell osd ACTION`: a key's change without the desktop process (it is not running), as `neodesk osd`
/// makes it then; no card is shown.
fn osd_without_host(action: &str) -> ExitCode {
    match neodesk_shell::osd::without_host(action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let mut stderr = std::io::stderr().lock();
            let _ = std::io::Write::write_fmt(&mut stderr, format_args!("neodesk: osd {action}: {err}\n"));
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    neodesk_shell::trace::process_started();
    neodesk_shell::memory::return_large_buffers(); // first, while this is the only thread
    neodesk_shell::memory::keep_gpu_caches(); // and while it still is
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [command, action] = args.as_slice()
        && command == "osd"
    {
        return osd_without_host(action);
    }
    neodesk_shell::preload::gl_driver(); // beside the main thread's start-up (allocator settings are made above)
    let dirs = match paths::resolve() {
        Ok(dirs) => dirs,
        Err(err) => return fail(&err.to_string()),
    };
    // NeoDesk Shell reads theme/animations directly from config.toml; skip GTK's portal client so Dock, Wallpaper,
    // and Launcher never stall behind `xdg-desktop-portal` startup at login.
    gtk::disable_portals();
    // Single instance is enforced by the socket, not D-Bus.
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    // No resources of its own: GTK's start-up would otherwise add their path to the icon theme, which throws its
    // index away (made on a worker, `preload::icon_theme`) and makes it again on the main thread (390 ms measured).
    app.set_resource_base_path(None);
    let socket = match dirs.socket(ipc::WARM_SOCKET) {
        Ok(socket) => socket,
        Err(err) => return fail(&err.to_string()),
    };
    let listening = match Listening::at(&socket) {
        Ok(listening) => Rc::new(listening),
        Err(err) => return fail(&err.to_string()),
    };
    neodesk_shell::trace::startup("socket bound");
    if gtk::init().is_err() {
        return fail("no Wayland display: the warm host must run inside the graphical session");
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return fail("no Wayland display: the warm host must run inside the graphical session");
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
    neodesk_shell::preload::icon_theme(&display); // indexed on a worker while the surfaces are made
    neodesk_shell::trace::startup("GTK started");
    let shell = match Shell::new(&dirs, &display) {
        Ok(shell) => Rc::new(shell),
        Err(_) => return fail("no display: NeoDesk surfaces need the graphical session"),
    };
    neodesk_shell::polkit::ensure_session_keyring_unlocked_async();
    let (serving, server) = (Rc::clone(&shell), Rc::clone(&listening));
    let serving_source =
        glib_unix::unix_fd_add_local(listening.listener.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
            serving.serve_one(&server.listener);
            glib::ControlFlow::Continue
        });
    neodesk_shell::trace::startup("serving");
    let held: RefCell<Option<gio::ApplicationHoldGuard>> = RefCell::default();
    app.connect_startup(|_| neodesk_shell::trace::startup("GTK's application start-up"));
    app.connect_activate(move |app| {
        neodesk_shell::trace::startup("main loop running");
        held.replace(Some(app.hold())); // resident: stay alive with no windows
    });
    let status = app.run_with_args::<&str>(&[]);
    serving_source.remove(); // the socket goes with the last reference to it, which this watch held
    drop(listening);
    if status == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
