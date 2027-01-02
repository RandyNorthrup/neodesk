// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Whether anything on an output can be seen: the output's power (DPMS, idle blanking), the session lock, and a
//! fullscreen window covering the output's panels. Followed from the compositor's own events, never asked again
//! and again, so following costs nothing while nothing changes.
//!
//! * Power: wlr-output-power-management's `mode` event for each output (Hyprland sends it whenever an output's DPMS
//!   changes, through its `dpms` dispatcher or another client). Hyprland's event socket says nothing of DPMS.
//! * The lock: Hyprland's lock notifier (`protocols/hyprland-lock-notify-v1.xml`, the protocol hypridle follows),
//!   `locked` once the lock screen is shown on every output, `unlocked` once it is gone. Neither hyprlock nor
//!   Hyprland tells logind (its `LockedHint` stays false), so logind is not asked.
//! * Fullscreen: Hyprland's events that can change which windows are shown where (a window made fullscreen, a
//!   workspace shown, a window opened, closed or moved), after which its windows and outputs are read once.
//!
//! The two Wayland protocols are read on a connection of this process's own, its socket watched by the main loop
//! (no thread, no timer): a compositor without them (Sway, the test compositor, has power management but no lock
//! notifier) simply never reports that state.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsFd, AsRawFd};
use std::rc::{Rc, Weak};

use serde_json::Value;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
    zwlr_output_power_v1::{self, ZwlrOutputPowerV1},
};

use self::protocol::{
    hyprland_lock_notification_v1::{self, HyprlandLockNotificationV1},
    hyprland_lock_notifier_v1::HyprlandLockNotifierV1,
};
use neodesk_core::compositor::neodesk::{Event as CompEvent, Reply, Request};

use super::{Hyprland, NeoDeskClient};
use crate::listeners::{Changed, Coalesce, Listeners};
use crate::log;

#[allow(missing_docs, clippy::all, clippy::pedantic, unused_qualifications, unused_imports)] // generated code
mod protocol {
    //! Hyprland's lock notifier (hyprwm/hyprland-protocols, BSD-3-Clause, its notice kept in the file).
    const _PROTOCOL_XML_DEP: &str = include_str!("../../protocols/hyprland-lock-notify-v1.xml");
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-lock-notify-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/hyprland-lock-notify-v1.xml");
}

const OUTPUT_VERSION: u32 = 4; // `name`
const POWER_VERSION: u32 = 1;
const LOCK_VERSION: u32 = 1;
/// Hyprland's events after which the fullscreen windows are read again (each matched as part of the event's name,
/// so the v2 forms count too).
pub const FULLSCREEN_EVENTS: [&str; 9] = [
    "fullscreen",
    "workspace",
    "focusedmon",
    "activespecial",
    "openwindow",
    "closewindow",
    "movewindow",
    "monitoradded",
    "monitorremoved",
];
/// Hyprland's fullscreen mode that covers the panels (1 is "maximised", which leaves them shown).
const FULLSCREEN_MODE: i64 = 2;

/// What can be seen, followed from the compositor.
#[derive(Clone)]
pub struct Sight(Rc<Inner>);

struct Inner {
    wayland: RefCell<Option<(Connection, EventQueue<State>)>>,
    state: RefCell<State>,
    fullscreen: RefCell<BTreeSet<String>>,
    covered: RefCell<BTreeSet<String>>,
    occupied: RefCell<BTreeSet<String>>,
    focused_monitor: RefCell<Option<String>>,
    game_mode: Cell<bool>,
    neodesk: Option<NeoDeskClient>,
    hyprland: Option<Hyprland>,
    listeners: Listeners,
    watch: RefCell<Option<glib::SourceId>>,
}

#[derive(Default)]
struct State {
    power: Option<ZwlrOutputPowerManagerV1>,
    outputs: Vec<Output>,
    lock: Option<HyprlandLockNotificationV1>,
    locked: bool,
}

struct Output {
    global: u32,
    proxy: wl_output::WlOutput,
    name: String,
    power: Option<ZwlrOutputPowerV1>,
    off: bool,
}

/// What the state says, to tell whether an event changed it.
#[derive(PartialEq, Eq)]
struct Seen {
    locked: bool,
    off: BTreeMap<String, bool>,
}

impl State {
    fn seen(&self) -> Seen {
        Seen { locked: self.locked, off: self.outputs.iter().map(|o| (o.name.clone(), o.off)).collect() }
    }

    fn follow_power(&mut self, handle: &QueueHandle<Self>) {
        let Some(manager) = &self.power else { return };
        for output in &mut self.outputs {
            if output.power.is_none() {
                output.power = Some(manager.get_output_power(&output.proxy, handle, output.global));
            }
        }
    }
}

impl Sight {
    /// Follow the compositor of this session (`WAYLAND_DISPLAY`), preferring native `neodesk-comp` IPC when running
    /// under `neodesk-comp` and falling back to `hyprland` for legacy Hyprland sessions.
    #[must_use]
    pub fn follow(hyprland: Option<Hyprland>) -> Self {
        let neodesk = NeoDeskClient::of_session("fullscreen and lock visibility will not follow neodesk-comp");
        let sight = Self(Rc::new(Inner {
            wayland: RefCell::new(None),
            state: RefCell::new(State::default()),
            fullscreen: RefCell::new(BTreeSet::new()),
            covered: RefCell::new(BTreeSet::new()),
            occupied: RefCell::new(BTreeSet::new()),
            focused_monitor: RefCell::new(None),
            game_mode: Cell::new(false),
            neodesk,
            hyprland,
            listeners: Listeners::default(),
            watch: RefCell::new(None),
        }));
        sight.connect();
        sight.follow_neodesk();
        sight.follow_hyprland();
        sight
    }

    /// Call `changed` whenever what can be seen changes.
    pub fn connect_changed(&self, changed: Changed) {
        self.0.listeners.add(changed);
    }

    /// Whether the session is locked (the lock screen covers every output).
    #[must_use]
    pub fn locked(&self) -> bool {
        self.0.state.borrow().locked
    }

    /// Whether the output called `name` is powered off (DPMS).
    #[must_use]
    pub fn powered_off(&self, name: &str) -> bool {
        self.0.state.borrow().outputs.iter().any(|o| o.name == name && o.off)
    }

    /// Turn every screen on or off. The compositor lights them again by itself when the PC is used.
    ///
    /// # Errors
    /// The compositor can't be reached, or has no such switch.
    pub fn set_power(&self, on: bool) -> Result<(), String> {
        let wayland = self.0.wayland.borrow();
        let (connection, _) = wayland.as_ref().ok_or("there is no connection to the compositor")?;
        let state = self.0.state.borrow();
        if state.power.is_none() {
            return Err("the compositor can't turn screens off".to_owned());
        }
        let mode = if on { zwlr_output_power_v1::Mode::On } else { zwlr_output_power_v1::Mode::Off };
        for power in state.outputs.iter().filter_map(|output| output.power.as_ref()) {
            power.set_mode(mode);
        }
        connection.flush().map_err(|err| err.to_string())
    }

    /// Whether the output called `name` shows a fullscreen window.
    #[must_use]
    pub fn fullscreen(&self, name: &str) -> bool {
        self.0.fullscreen.borrow().contains(name)
    }

    /// Whether a fullscreen window covers the bar and the resting dock of the output called `name`. It doesn't while
    /// another window is in front of it.
    #[must_use]
    pub fn panels_covered(&self, name: &str) -> bool {
        self.0.covered.borrow().contains(name)
    }

    /// Whether ANY connected output currently displays a fullscreen window.
    #[must_use]
    pub fn any_fullscreen(&self) -> bool {
        !self.0.fullscreen.borrow().is_empty()
    }

    /// Whether output `name` currently has zero open non-minimised windows on its active workspace.
    #[must_use]
    pub fn monitor_is_empty(&self, name: &str) -> bool {
        !self.0.occupied.borrow().contains(name)
    }

    /// Name of the monitor that currently holds compositor focus, if known.
    #[must_use]
    pub fn focused_monitor(&self) -> Option<String> {
        self.0.focused_monitor.borrow().clone()
    }

    /// Whether native compositor Game Mode is currently enabled.
    #[must_use]
    pub fn game_mode(&self) -> bool {
        self.0.game_mode.get()
    }

    /// Whether a live wallpaper on output `name` must pause immediately (0% CPU/GPU overhead) so gaming
    /// optimization, Direct Scanout, VRR, and screen blanking/locking suffer zero interference.
    #[must_use]
    pub fn should_pause_wallpaper(&self, name: &str) -> bool {
        wallpaper_should_pause(self.game_mode(), self.locked(), self.powered_off(name), self.fullscreen(name))
    }

    fn connect(&self) {
        let made = Connection::connect_to_env().map_err(|err| err.to_string()).and_then(|connection| {
            let mut queue = connection.new_event_queue::<State>();
            connection.display().get_registry(&queue.handle(), ());
            let mut state = self.0.state.borrow_mut();
            // the globals, then the outputs' names and power and the lock's state
            for _ in 0..2 {
                queue.roundtrip(&mut *state).map_err(|err| err.to_string())?;
            }
            Ok((connection, queue))
        });
        let (connection, queue) = match made {
            Ok(made) => made,
            Err(problem) => return log::warn(&format!("cannot follow the screens' power and the lock: {problem}")),
        };
        let fd = connection.as_fd().as_raw_fd();
        self.0.wayland.replace(Some((connection, queue)));
        let weak = Rc::downgrade(&self.0);
        let condition = glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR;
        let source = glib_unix::unix_fd_add_local(fd, condition, move |_, condition| {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            Self(inner).read(condition)
        });
        self.0.watch.replace(Some(source));
    }

    /// The connection has something to read (or ended).
    fn read(&self, condition: glib::IOCondition) -> glib::ControlFlow {
        let before = self.0.state.borrow().seen();
        let going = {
            let mut wayland = self.0.wayland.borrow_mut();
            let Some((connection, queue)) = wayland.as_mut() else { return glib::ControlFlow::Break };
            let mut state = self.0.state.borrow_mut();
            let read = queue.prepare_read().map_or(Ok(0), wayland_client::backend::ReadEventsGuard::read);
            let read = match read {
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(0),
                other => other,
            };
            let dispatched = read.and_then(|_| {
                queue.dispatch_pending(&mut *state).map_err(|err| match err {
                    wayland_client::DispatchError::Backend(backend) => backend,
                    wayland_client::DispatchError::BadMessage { .. } => {
                        WaylandError::Io(std::io::Error::other(err.to_string()))
                    }
                })
            });
            let flushed = dispatched.and_then(|_| match connection.flush() {
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
                other => other,
            });
            match flushed {
                Ok(()) if !condition.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR) => true,
                Ok(()) => false,
                Err(problem) => {
                    log::warn(&format!("stopped following the screens' power and the lock: {problem}"));
                    false
                }
            }
        };
        if !going {
            self.0.wayland.replace(None);
            self.0.watch.replace(None);
        }
        if self.0.state.borrow().seen() != before {
            self.0.listeners.notify();
        }
        if going { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
    }

    fn follow_neodesk(&self) {
        let Some(comp) = self.0.neodesk.clone() else { return };
        if let Ok(Reply::LockState { locked, .. }) = comp.send(&Request::LockState) {
            self.0.state.borrow_mut().locked = locked;
        }
        if let Ok(Reply::GameModeState { enabled, .. }) = comp.send(&Request::GameModeState) {
            self.0.game_mode.set(enabled);
        }
        self.read_neodesk_fullscreen(&comp);
        let weak: Weak<Inner> = Rc::downgrade(&self.0);
        let again = Coalesce::new(Rc::new(move || {
            if let Some(inner) = weak.upgrade()
                && let Some(comp) = inner.neodesk.clone()
            {
                Self(inner).read_neodesk_fullscreen(&comp);
            }
        }));
        let weak_ev = Rc::downgrade(&self.0);
        comp.listen(Rc::new(move |event| match event {
            CompEvent::LockChanged { locked } => {
                if let Some(inner) = weak_ev.upgrade() {
                    let mut state = inner.state.borrow_mut();
                    if state.locked != *locked {
                        state.locked = *locked;
                        drop(state);
                        inner.listeners.notify();
                    }
                }
            }
            CompEvent::WindowOpened { .. }
            | CompEvent::WindowClosed { .. }
            | CompEvent::WorkspaceChanged { .. }
            | CompEvent::ActiveWindowChanged { .. }
            | CompEvent::WindowFullscreenChanged { .. }
            | CompEvent::PanelsCoveredChanged { .. } => again.poke(),
            CompEvent::GameModeChanged { enabled } => {
                if let Some(inner) = weak_ev.upgrade()
                    && inner.game_mode.replace(*enabled) != *enabled
                {
                    inner.listeners.notify();
                }
            }
            CompEvent::EscapePressed
            | CompEvent::IdleInhibitorsChanged
            | CompEvent::WindowNotResponding { .. }
            | CompEvent::WindowResponding { .. }
            | CompEvent::WorkspaceUrgent { .. }
            | CompEvent::ShiftStateChanged { .. }
            | CompEvent::WindowSwitching { .. }
            | CompEvent::WindowGeometryChanged { .. } => {}
        }));
    }

    fn read_neodesk_fullscreen(&self, comp: &NeoDeskClient) {
        let Ok((workspaces, active)) = comp.workspaces() else { return };
        let Ok(windows) = comp.wire_windows() else { return };
        let Ok(Reply::Monitors { monitors }) = comp.send(&Request::Monitors) else { return };
        let covered: BTreeSet<String> = monitors.into_iter().filter(|m| m.panels_covered).map(|m| m.name).collect();
        let active_ws: BTreeSet<&str> =
            workspaces.iter().filter(|w| w.active || w.name == active).map(|w| w.name.as_str()).collect();
        let focused_mon =
            workspaces.iter().find(|w| w.name == active && !w.monitor.is_empty()).map(|w| w.monitor.clone());
        let mut found_fs = BTreeSet::new();
        let mut found_occ = BTreeSet::new();
        for w in windows {
            if w.workspace.starts_with("special:") || w.monitor.is_empty() || !active_ws.contains(w.workspace.as_str())
            {
                continue;
            }
            found_occ.insert(w.monitor.clone());
            if w.fullscreen {
                found_fs.insert(w.monitor);
            }
        }
        let changed = *self.0.fullscreen.borrow() != found_fs
            || *self.0.covered.borrow() != covered
            || *self.0.occupied.borrow() != found_occ
            || *self.0.focused_monitor.borrow() != focused_mon;
        if changed {
            self.0.fullscreen.replace(found_fs);
            self.0.covered.replace(covered);
            self.0.occupied.replace(found_occ);
            self.0.focused_monitor.replace(focused_mon);
            self.0.listeners.notify();
        }
    }

    fn follow_hyprland(&self) {
        if self.0.neodesk.is_some() {
            return;
        }
        let Some(hyprland) = self.0.hyprland.clone() else { return };
        self.read_fullscreen(&hyprland);
        let weak: Weak<Inner> = Rc::downgrade(&self.0);
        let again = Coalesce::new(Rc::new(move || {
            if let Some(inner) = weak.upgrade()
                && let Some(hyprland) = inner.hyprland.clone()
            {
                Self(inner).read_fullscreen(&hyprland);
            }
        }));
        hyprland.listen(Rc::new(move |event, _data| {
            if FULLSCREEN_EVENTS.iter().any(|e| event.contains(e)) {
                again.poke();
            }
        }));
    }

    fn read_fullscreen(&self, hyprland: &Hyprland) {
        let ask = |request: &str| hyprland.request(request).map_err(|err| err.to_string());
        let found = ask("j/clients").and_then(|clients| {
            ask("j/monitors").map(|monitors| (covered(&clients, &monitors), occupied_hypr(&clients, &monitors)))
        });
        let (found_fs, found_occ) = match found {
            Ok(pair) => pair,
            Err(problem) => {
                log::warn(&format!("cannot read Hyprland's fullscreen windows: {problem}"));
                return;
            }
        };
        if *self.0.fullscreen.borrow() != found_fs || *self.0.occupied.borrow() != found_occ {
            self.0.covered.replace(found_fs.clone());
            self.0.fullscreen.replace(found_fs);
            self.0.occupied.replace(found_occ);
            self.0.listeners.notify();
        }
    }
}

/// The outputs whose panels a fullscreen window covers, from Hyprland's `j/clients` and `j/monitors`: an output
/// shows its active workspace and its special workspace (over it); a window there in fullscreen mode covers the
/// panels under the overlay layer (maximised windows leave them shown). Nonsense reads as no window.
#[must_use]
pub fn covered(clients: &str, monitors: &str) -> BTreeSet<String> {
    let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
    let id = |value: &Value, key: &str| value.get(key).and_then(|w| w.get("id")).and_then(Value::as_i64);
    let clients = parse(clients);
    let fullscreen: Vec<i64> = clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c.get("mapped").and_then(Value::as_bool).unwrap_or(false))
        .filter(|c| c.get("fullscreen").and_then(Value::as_i64) == Some(FULLSCREEN_MODE))
        .filter_map(|c| id(c, "workspace"))
        .collect();
    parse(monitors)
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| {
            [id(m, "activeWorkspace"), id(m, "specialWorkspace")]
                .into_iter()
                .flatten()
                .any(|shown| shown != 0 && fullscreen.contains(&shown))
        })
        .filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

/// Outputs currently showing at least one mapped window on their active workspace (Hyprland fallback).
#[must_use]
pub fn occupied_hypr(clients: &str, monitors: &str) -> BTreeSet<String> {
    let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
    let id = |value: &Value, key: &str| value.get(key).and_then(|w| w.get("id")).and_then(Value::as_i64);
    let clients = parse(clients);
    let workspaces_with_windows: Vec<i64> = clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c.get("mapped").and_then(Value::as_bool).unwrap_or(false))
        .filter(|c| !c.get("hidden").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|c| id(c, "workspace"))
        .collect();
    parse(monitors)
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| {
            [id(m, "activeWorkspace"), id(m, "specialWorkspace")]
                .into_iter()
                .flatten()
                .any(|shown| shown != 0 && workspaces_with_windows.contains(&shown))
        })
        .filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_output" if version >= OUTPUT_VERSION => {
                    let proxy = registry.bind(name, OUTPUT_VERSION, handle, ());
                    state.outputs.push(Output { global: name, proxy, name: String::new(), power: None, off: false });
                    state.follow_power(handle);
                }
                "zwlr_output_power_manager_v1" => {
                    state.power = Some(registry.bind(name, POWER_VERSION, handle, ()));
                    state.follow_power(handle);
                }
                "hyprland_lock_notifier_v1" => {
                    let notifier: HyprlandLockNotifierV1 = registry.bind(name, LOCK_VERSION, handle, ());
                    state.lock = Some(notifier.get_lock_notification(handle, ()));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(index) = state.outputs.iter().position(|o| o.global == name) {
                    let output = state.outputs.remove(index);
                    if let Some(power) = output.power {
                        power.destroy();
                    }
                    output.proxy.release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(output) = state.outputs.iter_mut().find(|o| o.proxy == *proxy)
        {
            output.name = name;
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, u32> for State {
    fn event(
        state: &mut Self,
        power: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.iter_mut().find(|o| o.global == *global) else { return };
        match event {
            zwlr_output_power_v1::Event::Mode { mode } => {
                output.off = matches!(mode, WEnum::Value(zwlr_output_power_v1::Mode::Off));
            }
            zwlr_output_power_v1::Event::Failed => {
                // the compositor will not tell this output's power (another client controls it): it counts as on
                log::warn(&format!("the power of {} cannot be followed", output.name));
                output.off = false;
                power.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<HyprlandLockNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &HyprlandLockNotificationV1,
        event: hyprland_lock_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            hyprland_lock_notification_v1::Event::Locked => state.locked = true,
            hyprland_lock_notification_v1::Event::Unlocked => state.locked = false,
        }
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputPowerManagerV1,
        _: <ZwlrOutputPowerManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<HyprlandLockNotifierV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &HyprlandLockNotifierV1,
        _: <HyprlandLockNotifierV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Pure live-wallpaper pause predicate: pauses whenever Game Mode is active, the session is locked, the monitor
/// is powered off (DPMS), or a fullscreen window covers that monitor.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)] // four independent compositor pause triggers: Game Mode, lock, DPMS, fullscreen
pub const fn wallpaper_should_pause(game_mode: bool, locked: bool, powered_off: bool, fullscreen: bool) -> bool {
    game_mode || locked || powered_off || fullscreen
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn monitor(name: &str, active: i64, special: i64) -> Value {
        json!({"name": name, "activeWorkspace": {"id": active}, "specialWorkspace": {"id": special}})
    }

    fn client(workspace: i64, fullscreen: i64, mapped: bool) -> Value {
        json!({"workspace": {"id": workspace}, "fullscreen": fullscreen, "mapped": mapped})
    }

    #[test]
    fn a_fullscreen_window_covers_the_output_whose_workspace_it_is_on() {
        let monitors = json!([monitor("eDP-1", 1, 0), monitor("DP-1", 2, 0)]).to_string();
        let clients = json!([client(1, 0, true), client(2, 2, true)]).to_string();
        assert_eq!(covered(&clients, &monitors), BTreeSet::from(["DP-1".to_owned()]));
    }

    #[test]
    fn a_maximised_or_hidden_or_unmapped_window_covers_nothing() {
        let monitors = json!([monitor("eDP-1", 1, 0)]).to_string();
        let maximised = json!([client(1, 1, true)]).to_string();
        assert!(covered(&maximised, &monitors).is_empty(), "maximised leaves the panels shown");
        let elsewhere = json!([client(3, 2, true)]).to_string();
        assert!(covered(&elsewhere, &monitors).is_empty(), "on a workspace not shown");
        let unmapped = json!([client(1, 2, false)]).to_string();
        assert!(covered(&unmapped, &monitors).is_empty());
    }

    #[test]
    fn a_fullscreen_window_on_the_shown_special_workspace_covers_its_output() {
        let monitors = json!([monitor("eDP-1", 1, -98)]).to_string();
        let clients = json!([client(-98, 2, true)]).to_string();
        assert_eq!(covered(&clients, &monitors), BTreeSet::from(["eDP-1".to_owned()]));
    }

    #[test]
    fn nonsense_answers_cover_nothing() {
        assert!(covered("Hyprland is not answering", "[]").is_empty());
        assert!(covered("[]", "{").is_empty());
    }

    #[test]
    fn live_wallpaper_pauses_for_game_mode_fullscreen_lock_and_dpms_off() {
        assert!(!wallpaper_should_pause(false, false, false, false));
        assert!(wallpaper_should_pause(true, false, false, false), "Game Mode pauses all live wallpapers");
        assert!(wallpaper_should_pause(false, true, false, false), "locked session pauses live wallpapers");
        assert!(wallpaper_should_pause(false, false, true, false), "DPMS off pauses live wallpapers");
        assert!(wallpaper_should_pause(false, false, false, true), "fullscreen game pauses live wallpaper");
    }
}
