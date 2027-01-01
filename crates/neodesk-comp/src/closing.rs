// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Closing windows.
//!
//! An app is asked to close its window, and it may ask back: for unsaved work, for example. No app is ended because it
//! takes its time. What tells an app that thinks from one that hangs is the ping of `xdg_wm_base` and of X11
//! (`_NET_WM_PING`): an app that runs answers it whatever it does with the request. One that has not answered for
//! [`ANSWERS_WITHIN`] is reported ([`Event::WindowNotResponding`]), the shell asks the user, and only the user ends it
//! ([`NeoDeskComp::end_program_of`]).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use neodesk_core::compositor::neodesk::Event;
use smithay::desktop::{PingError, Window, WindowSurfaceType, layer_map_for_output};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::rustix::process::{Pid, Signal, getpid, kill_process};
use smithay::reexports::wayland_server::Resource;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shell::xdg::ShellClient;
use smithay::xwayland::X11Surface;

use crate::handlers::KeyboardFocusTarget;
use crate::state::NeoDeskComp;

/// An app that has not answered for this long hangs (the time after which Windows says so, too).
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// Programs that run Windows apps (`wine`, `wine64`, `wine-preloader`, ...) start with this.
const WINDOWS_APP_RUNNER: &str = "wine";

/// Whether the app of a window answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Answer {
    /// It did the last time, or it was not asked yet.
    #[default]
    Given,
    /// It was asked at this time.
    Awaited(Instant),
    /// It did not within [`ANSWERS_WITHIN`], and the user was told.
    Missing,
}

/// Tells the connections of Wayland apps from each other: [`ShellClient`] cannot be compared.
struct ShellClientId(u64);

fn shell_client_id(client: &ShellClient) -> Option<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    client
        .with_data(|data| {
            data.insert_if_missing_threadsafe(|| ShellClientId(NEXT.fetch_add(1, Ordering::Relaxed)));
            data.get::<ShellClientId>().map(|id| id.0)
        })
        .ok()
        .flatten()
}

impl NeoDeskComp {
    /// Close what has the keyboard: an overlay such as Start or Settings, or else the active window.
    /// `false`: there is neither.
    pub fn close_what_has_the_keyboard(&mut self) -> bool {
        if self.close_overlay_with_the_keyboard() {
            return true;
        }
        self.focused_window_address().is_some_and(|address| self.close_window_by_address(&address))
    }

    /// Ask the app of a window to close it. `false`: there is no such window.
    pub fn close_window_by_address(&mut self, address: &str) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address && !w.is_unmapped()) else {
            return false;
        };
        let window = &self.windows[idx].window;
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_close();
        } else if let Some(x11) = window.x11_surface() {
            let _ = x11.close();
        }
        self.expect_answer(idx);
        self.needs_redraw = true;
        true
    }

    /// Whether the active window belongs to a Windows app, which closes its window by itself on `Alt+F4` and may use
    /// that key for something else. If so, it is now expected to do something.
    pub(crate) fn windows_app_gets_close_key(&mut self) -> bool {
        if self.overlay_with_the_keyboard(|_| ()).is_some() {
            return false;
        }
        let Some(idx) =
            self.focused_window_address().and_then(|address| self.windows.iter().position(|w| w.address == address))
        else {
            return false;
        };
        let runs_windows_app = self.client_pid_for(&self.windows[idx]).is_some_and(|pid| {
            std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|program| {
                program.file_name().is_some_and(|name| name.to_string_lossy().starts_with(WINDOWS_APP_RUNNER))
            })
        });
        if runs_windows_app {
            self.expect_answer(idx);
        }
        runs_windows_app
    }

    /// End the program of a window that hangs. What is not saved in it is lost.
    ///
    /// # Errors
    /// There is no such window, or its program cannot be ended.
    pub fn end_program_of(&self, address: &str) -> Result<(), String> {
        let window = self
            .windows
            .iter()
            .find(|w| w.address == address && !w.is_unmapped())
            .ok_or_else(|| format!("unknown window '{address}'"))?;
        // An X11 app says by itself which process it is, and is wrong about it in a sandbox: ask the X server.
        let pid = window
            .window
            .x11_surface()
            .and_then(|x11| x11.get_client_pid().ok())
            .or_else(|| self.client_pid_for(window))
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(Pid::from_raw)
            .filter(|&pid| pid != Pid::INIT && pid != getpid() && !self.draws_the_desktop(pid))
            .ok_or("the program of this window cannot be ended")?;
        crate::log_line(&format!("ending the program of window {address} (pid {pid})"));
        kill_process(pid, Signal::KILL).map_err(|err| err.to_string())
    }

    /// The app of window `idx` was asked something: find out whether it runs.
    fn expect_answer(&mut self, idx: usize) {
        let window = &mut self.windows[idx];
        match window.window.send_ping(SERIAL_COUNTER.next_serial()) {
            Ok(()) | Err(PingError::PingAlreadyPending(_)) => {}
            Err(_) => return, // an X11 app that does not know pings
        }
        match window.answer {
            Answer::Given => {
                let asked = Instant::now();
                window.answer = Answer::Awaited(asked);
                let address = window.address.clone();
                let _ =
                    self.loop_handle.insert_source(Timer::from_duration(ANSWERS_WITHIN), move |_, &mut (), comp| {
                        comp.no_answer(&address, asked);
                        TimeoutAction::Drop
                    });
            }
            Answer::Awaited(_) => {}
            Answer::Missing => self.report_missing_answer(idx),
        }
    }

    fn no_answer(&mut self, address: &str, asked: Instant) {
        let waiting = Answer::Awaited(asked);
        if let Some(idx) = self.windows.iter().position(|w| w.address == address && w.answer == waiting) {
            self.windows[idx].answer = Answer::Missing;
            self.report_missing_answer(idx);
        }
    }

    fn report_missing_answer(&mut self, idx: usize) {
        let window = self.wire_window_for(&self.windows[idx]);
        crate::log_line(&format!("window {} ({}) does not respond", window.address, window.wm_class));
        self.emit_event(&Event::WindowNotResponding { window });
    }

    /// A Wayland app answered: it has one connection for all of its windows.
    pub(crate) fn shell_client_answered(&mut self, client: &ShellClient) {
        let Some(id) = shell_client_id(client) else { return };
        self.answered(|window| window.toplevel().is_some_and(|t| shell_client_id(&t.client()) == Some(id)));
    }

    /// An X11 app answered for `surface`.
    pub(crate) fn x11_window_answered(&mut self, surface: &X11Surface) {
        self.answered(|window| window.x11_surface() == Some(surface));
    }

    fn answered(&mut self, by: impl Fn(&Window) -> bool) {
        let mut runs_again = Vec::new();
        for window in self.windows.iter_mut().filter(|w| by(&w.window)) {
            if std::mem::take(&mut window.answer) == Answer::Missing {
                runs_again.push(window.address.clone());
            }
        }
        for address in runs_again {
            self.emit_event(&Event::WindowResponding { address });
        }
    }

    fn close_overlay_with_the_keyboard(&self) -> bool {
        self.overlay_with_the_keyboard(|layer| layer.layer_surface().send_close()).is_some()
    }

    /// What `look` says about the overlay that has the keyboard (`None`: none has it). The bar and the dock are no
    /// overlays: they stay.
    fn overlay_with_the_keyboard<T>(&self, look: impl FnOnce(&smithay::desktop::LayerSurface) -> T) -> Option<T> {
        let Some(KeyboardFocusTarget::Wayland(surface)) = self.seat.get_keyboard()?.current_focus() else {
            return None;
        };
        self.outputs
            .iter()
            .find_map(|output| {
                let layers = layer_map_for_output(output);
                layers
                    .layer_for_surface(&surface, WindowSurfaceType::ALL)
                    .filter(|l| l.layer() == Layer::Overlay)
                    .cloned()
            })
            .map(|layer| look(&layer))
    }

    /// Whether the program `pid` shows panels or overlays: NeoDesk's own bar and shell, which also have windows.
    fn draws_the_desktop(&self, pid: Pid) -> bool {
        self.outputs.iter().any(|output| {
            layer_map_for_output(output).layers().any(|layer| {
                self.display_handle
                    .get_client(layer.wl_surface().id())
                    .ok()
                    .and_then(|client| client.get_credentials(&self.display_handle).ok())
                    .is_some_and(|of| of.pid == pid.as_raw_nonzero().get())
            })
        })
    }
}
