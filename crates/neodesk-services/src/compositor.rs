// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The running compositor's sockets, followed from the main loop: Hyprland's request and event sockets, and Sway's
//! IPC (the test compositor), with the outputs and the focused one kept current from their events.
//!
//! Asking the compositor when a key arrives cost the launcher 9 to 32 ms on the owner's machine (`hyprctl` started
//! for every opening). Here the outputs are read once at start through the request socket and kept current from
//! the events, so a key reads them from memory.

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gio::prelude::*;
use neodesk_core::compositor::hyprland::parse_monitors;
use neodesk_core::compositor::neodesk::{
    Event as CompEvent, NeoDeskComp, Reply, Request, WireIdleInhibitor, WireWindow, WireWorkspace,
};
use neodesk_core::compositor::{Backend, CompositorError, Monitor};
use serde_json::Value;

use crate::listeners::{Changed, Coalesce};
use crate::log;

pub mod sight;

const READ_CHUNK: usize = 65536;
/// Hyprland's events after which its outputs are read again (each name is matched as a prefix, so the v2 forms are
/// included).
pub const OUTPUT_EVENTS: [&str; 3] = ["monitoradded", "monitorremoved", "configreloaded"];
/// Hyprland's events that move the keyboard focus to another output (`name,workspace` or `id,name,workspace`).
pub const FOCUS_EVENTS: [&str; 2] = ["focusedmon", "focusedmonv2"];

/// The running Hyprland's socket folder, or None outside Hyprland.
#[must_use]
pub fn hyprland_dir(runtime: Option<&str>, signature: Option<&str>) -> Option<PathBuf> {
    match (runtime, signature) {
        (Some(runtime), Some(signature)) if !runtime.is_empty() && !signature.is_empty() => {
            Some(Path::new(runtime).join("hypr").join(signature))
        }
        _ => None,
    }
}

/// Told every Hyprland event: its name and its data.
pub type Listener = Rc<dyn Fn(&str, &str)>;

/// Hyprland's request socket (answers in about a millisecond) and its event socket.
#[derive(Clone)]
pub struct Hyprland(Rc<HyprlandInner>);

struct HyprlandInner {
    folder: PathBuf,
    events: RefCell<Option<gio::SocketConnection>>,
    listeners: RefCell<Vec<Listener>>,
    unfollowed: String,
}

impl Hyprland {
    /// The Hyprland this session runs in (`HYPRLAND_INSTANCE_SIGNATURE`), or None outside Hyprland; `unfollowed` as
    /// for [`Hyprland::new`].
    #[must_use]
    pub fn of_session(unfollowed: &str) -> Option<Self> {
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        hyprland_dir(runtime.as_deref(), signature.as_deref()).map(|folder| Self::new(folder, unfollowed))
    }

    /// Talk to the Hyprland whose sockets are in `folder`; `unfollowed` says in the journal what is missed if its
    /// events cannot be followed.
    #[must_use]
    pub fn new(folder: PathBuf, unfollowed: &str) -> Self {
        Self(Rc::new(HyprlandInner {
            folder,
            events: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
            unfollowed: unfollowed.to_owned(),
        }))
    }

    /// Send one request (as `hyprctl` would) and return the answer.
    ///
    /// # Errors
    /// The socket cannot be reached or read.
    pub fn request(&self, command: &str) -> std::io::Result<String> {
        let mut conn = UnixStream::connect(self.0.folder.join(".socket.sock"))?;
        conn.write_all(command.as_bytes())?;
        let mut answer = Vec::new();
        let mut chunk = vec![0; READ_CHUNK];
        loop {
            let read = conn.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            answer.extend_from_slice(&chunk[..read]);
        }
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }

    /// Call `handler(event, data)` for every Hyprland event (one event connection, shared).
    pub fn listen(&self, handler: Listener) {
        self.0.listeners.borrow_mut().push(handler);
        if self.0.events.borrow().is_some() {
            return;
        }
        let client = gio::SocketClient::new();
        let address = gio::UnixSocketAddress::new(&self.0.folder.join(".socket2.sock"));
        let connection = match SocketClientExt::connect(&client, &address, gio::Cancellable::NONE) {
            Ok(connection) => connection,
            Err(err) => {
                log::warn(&format!("cannot follow Hyprland's events ({}); {}", err.message(), self.0.unfollowed));
                return;
            }
        };
        let lines = gio::DataInputStream::new(&connection.input_stream());
        self.0.events.replace(Some(connection));
        read_events(Rc::downgrade(&self.0), &lines);
    }

    /// Call `changed` (coalesced) after any event whose name contains one of `events`.
    pub fn watch(&self, changed: Changed, events: &'static [&'static str]) {
        let coalesce = Coalesce::new(changed);
        self.listen(Rc::new(move |event, _data| {
            if events.iter().any(|e| event.contains(e)) {
                coalesce.poke();
            }
        }));
    }
}

fn read_events(hyprland: Weak<HyprlandInner>, lines: &gio::DataInputStream) {
    let stream = lines.clone();
    lines.read_line_utf8_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, move |result| {
        let Ok(Some(line)) = result else { return }; // an error, or Hyprland went away
        let Some(inner) = hyprland.upgrade() else { return };
        let (event, data) = line.split_once(">>").unwrap_or((line.as_str(), ""));
        let listeners: Vec<Listener> = inner.listeners.borrow().clone();
        for listener in listeners {
            listener(event, data);
        }
        read_events(hyprland, &stream);
    });
}

// Native NeoDesk compositor (`neodesk-comp`) ------------------------------------------------------------------------

/// Told every native `neodesk-comp` event decoded from its event broadcast socket.
pub type NeoDeskListener = Rc<dyn Fn(&CompEvent)>;

/// Async-event + fast-IPC client talking to a running `neodesk-comp` session.
#[derive(Clone)]
pub struct NeoDeskClient(Rc<NeoDeskClientInner>);

struct NeoDeskClientInner {
    backend: NeoDeskComp,
    events: RefCell<Option<gio::SocketConnection>>,
    listeners: RefCell<Vec<NeoDeskListener>>,
    unfollowed: String,
}

impl NeoDeskClient {
    /// Connect to the running `neodesk-comp` session (`NEODESK_COMP_SOCKET` or `$XDG_RUNTIME_DIR/neodesk-comp.sock`),
    /// or return `None` when not running under `neodesk-comp`.
    #[must_use]
    pub fn of_session(unfollowed: &str) -> Option<Self> {
        NeoDeskComp::from_env().map(|backend| Self::new(backend, unfollowed))
    }

    /// Wrap an explicit [`NeoDeskComp`] socket client.
    #[must_use]
    pub fn new(backend: NeoDeskComp, unfollowed: &str) -> Self {
        Self(Rc::new(NeoDeskClientInner {
            backend,
            events: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
            unfollowed: unfollowed.to_owned(),
        }))
    }

    /// Underlying synchronous [`NeoDeskComp`] request client.
    #[must_use]
    pub fn backend(&self) -> &NeoDeskComp {
        &self.0.backend
    }

    /// Send one typed [`Request`] to `neodesk-comp`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` is unreachable or replies with an error.
    pub fn send(&self, request: &Request) -> Result<Reply, CompositorError> {
        self.0.backend.send(request)
    }

    /// Read all monitors from `neodesk-comp`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] on IPC error.
    pub fn monitors(&self) -> Result<Vec<Monitor>, CompositorError> {
        self.0.backend.monitors()
    }

    /// Read all workspaces and the active workspace name from `neodesk-comp`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] on IPC error.
    pub fn workspaces(&self) -> Result<(Vec<WireWorkspace>, String), CompositorError> {
        self.0.backend.workspaces()
    }

    /// Read the currently focused window (with PID and geometry) from `neodesk-comp`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] on IPC error.
    pub fn active_window(&self) -> Result<Option<WireWindow>, CompositorError> {
        self.0.backend.active_window()
    }

    /// Read all mapped windows (with PID, geometry, and fullscreen state) from `neodesk-comp`.
    ///
    /// # Errors
    /// Returns [`CompositorError`] on IPC error.
    pub fn wire_windows(&self) -> Result<Vec<WireWindow>, CompositorError> {
        self.0.backend.wire_windows()
    }

    /// Read all active compositor-side idle inhibitors (visible `zwp_idle_inhibitor_v1` surfaces and Game Mode).
    ///
    /// # Errors
    /// Returns [`CompositorError`] on IPC error.
    pub fn idle_inhibitors(&self) -> Result<Vec<WireIdleInhibitor>, CompositorError> {
        self.0.backend.idle_inhibitors()
    }

    /// Subscribe to real-time [`CompEvent`]s broadcast on `neodesk-comp-events.sock` (one shared GLib connection).
    pub fn listen(&self, handler: NeoDeskListener) {
        self.0.listeners.borrow_mut().push(handler);
        if self.0.events.borrow().is_some() {
            return;
        }
        let client = gio::SocketClient::new();
        let address = gio::UnixSocketAddress::new(&self.0.backend.events_socket_path());
        let connection = match SocketClientExt::connect(&client, &address, gio::Cancellable::NONE) {
            Ok(connection) => connection,
            Err(err) => {
                log::warn(&format!("cannot follow neodesk-comp events ({}); {}", err.message(), self.0.unfollowed));
                return;
            }
        };
        let lines = gio::DataInputStream::new(&connection.input_stream());
        self.0.events.replace(Some(connection));
        read_neodesk_events(Rc::downgrade(&self.0), &lines);
    }
}

fn read_neodesk_events(comp: Weak<NeoDeskClientInner>, lines: &gio::DataInputStream) {
    let stream = lines.clone();
    lines.read_line_utf8_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, move |result| {
        let Some(inner) = comp.upgrade() else { return };
        let Ok(Some(line)) = result else {
            inner.events.replace(None);
            return;
        };
        if let Ok(event) = serde_json::from_str::<CompEvent>(line.trim()) {
            let listeners: Vec<NeoDeskListener> = inner.listeners.borrow().clone();
            for listener in listeners {
                listener(&event);
            }
        }
        read_neodesk_events(comp, &stream);
    });
}

// Sway ---------------------------------------------------------------------------------------------------------------

const SWAY_MAGIC: &[u8; 6] = b"i3-ipc";
const SWAY_SUBSCRIBE: u32 = 2;
const SWAY_GET_OUTPUTS: u32 = 3;
const SWAY_HEADER: usize = 14;
const MS_PER_S: f64 = 1000.0;

/// One Sway IPC message: what is asked and the answer's payload.
///
/// # Errors
/// The socket cannot be reached, or the answer is not an IPC message.
pub fn sway_request(socket: &Path, kind: u32, payload: &str) -> std::io::Result<String> {
    let mut conn = UnixStream::connect(socket)?;
    send_sway(&mut conn, kind, payload)?;
    let (_, answer) = read_sway(&mut conn)?;
    Ok(answer)
}

fn send_sway(conn: &mut UnixStream, kind: u32, payload: &str) -> std::io::Result<()> {
    let length = u32::try_from(payload.len()).map_err(std::io::Error::other)?;
    let mut message = Vec::with_capacity(SWAY_HEADER + payload.len());
    message.extend_from_slice(SWAY_MAGIC);
    message.extend_from_slice(&length.to_ne_bytes());
    message.extend_from_slice(&kind.to_ne_bytes());
    message.extend_from_slice(payload.as_bytes());
    conn.write_all(&message)
}

fn read_sway(conn: &mut impl Read) -> std::io::Result<(u32, String)> {
    let mut header = [0u8; SWAY_HEADER];
    conn.read_exact(&mut header)?;
    if &header[..6] != SWAY_MAGIC {
        return Err(std::io::Error::other("not a Sway IPC message"));
    }
    let length = u32::from_ne_bytes([header[6], header[7], header[8], header[9]]);
    let kind = u32::from_ne_bytes([header[10], header[11], header[12], header[13]]);
    let mut payload = vec![0; usize::try_from(length).map_err(std::io::Error::other)?];
    conn.read_exact(&mut payload)?;
    Ok((kind, String::from_utf8_lossy(&payload).into_owned()))
}

/// Sway's outputs (`GET_OUTPUTS`) as monitors.
#[must_use]
pub fn parse_sway_outputs(text: &str) -> Vec<Monitor> {
    let Ok(Value::Array(outputs)) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    outputs
        .iter()
        .filter_map(|output| {
            let mode = output.get("current_mode")?;
            let int = |value: &Value, key: &str| value.get(key).and_then(Value::as_i64).unwrap_or(0);
            #[allow(clippy::cast_precision_loss)] // refresh rates in mHz
            let refresh = int(mode, "refresh") as f64 / MS_PER_S;
            let transform = match output.get("transform").and_then(Value::as_str).unwrap_or("normal") {
                "90" => 1,
                "180" => 2,
                "270" => 3,
                "flipped" => 4,
                "flipped-90" => 5,
                "flipped-180" => 6,
                "flipped-270" => 7,
                _ => 0,
            };
            let rect = output.get("rect")?;
            let current = neodesk_core::compositor::Mode {
                width: int(mode, "width"),
                height: int(mode, "height"),
                refresh_hz: refresh,
            };
            Some(Monitor {
                name: output.get("name")?.as_str()?.to_owned(),
                description: String::new(),
                mode: current,
                available_modes: vec![current],
                x: int(rect, "x"),
                y: int(rect, "y"),
                scale: output.get("scale").and_then(Value::as_f64).unwrap_or(1.0),
                transform,
                focused: output.get("focused").and_then(Value::as_bool).unwrap_or(false),
                enabled: output.get("active").and_then(Value::as_bool).unwrap_or(true),
                vrr: false,
                mirror_of: None,
                primary: false,
            })
        })
        .collect()
}

// The outputs, kept current ------------------------------------------------------------------------------------------

enum Source {
    NeoDesk(NeoDeskClient),
    Hyprland(Hyprland),
    Sway(PathBuf),
}

struct OutputsInner {
    source: Source,
    monitors: RefCell<Vec<Monitor>>,
    sway_events: RefCell<Option<gio::SocketConnection>>,
    reads: Cell<u64>,
}

/// The compositor's outputs and which one has the keyboard, kept current from its events.
#[derive(Clone)]
pub struct Outputs(Rc<OutputsInner>);

impl Outputs {
    /// Follow the running compositor (`neodesk-comp` first, then Hyprland or Sway): None under none.
    #[must_use]
    pub fn follow() -> Option<Self> {
        if let Some(comp) = NeoDeskClient::of_session("the focused output is read when asked") {
            return Some(Self::neodesk(&comp));
        }
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        if let Some(folder) = hyprland_dir(runtime.as_deref(), signature.as_deref()) {
            return Some(Self::hyprland(&Hyprland::new(folder, "the focused output is read when asked")));
        }
        let sway = std::env::var_os("SWAYSOCK").filter(|s| !s.is_empty())?;
        Some(Self::sway(Path::new(&sway)))
    }

    /// Follow `neodesk-comp`'s outputs.
    #[must_use]
    pub fn neodesk(comp: &NeoDeskClient) -> Self {
        let outputs = Self::new(Source::NeoDesk(comp.clone()));
        let weak = Rc::downgrade(&outputs.0);
        comp.listen(Rc::new(move |event| {
            if matches!(event, CompEvent::WorkspaceChanged { .. } | CompEvent::ActiveWindowChanged { .. })
                && let Some(inner) = weak.upgrade()
            {
                Self(inner).read();
            }
        }));
        outputs
    }

    /// Follow Hyprland's outputs.
    #[must_use]
    pub fn hyprland(hyprland: &Hyprland) -> Self {
        let outputs = Self::new(Source::Hyprland(hyprland.clone()));
        let weak = Rc::downgrade(&outputs.0);
        hyprland.listen(Rc::new(move |event, data| {
            let Some(inner) = weak.upgrade() else { return };
            let outputs = Self(inner);
            if FOCUS_EVENTS.contains(&event) {
                outputs.focus(focused_name(event, data));
            } else if OUTPUT_EVENTS.iter().any(|e| event.starts_with(e)) {
                outputs.read();
            }
        }));
        outputs
    }

    /// Follow Sway's outputs (the test compositor).
    #[must_use]
    pub fn sway(socket: &Path) -> Self {
        let outputs = Self::new(Source::Sway(socket.to_path_buf()));
        outputs.follow_sway(socket);
        outputs
    }

    fn new(source: Source) -> Self {
        let outputs = Self(Rc::new(OutputsInner {
            source,
            monitors: RefCell::new(Vec::new()),
            sway_events: RefCell::new(None),
            reads: Cell::new(0),
        }));
        outputs.read();
        outputs
    }

    /// The output with the keyboard (the first enabled one when none says so); None when there is none.
    #[must_use]
    pub fn focused(&self) -> Option<Monitor> {
        let monitors = self.0.monitors.borrow();
        let enabled: Vec<&Monitor> = monitors.iter().filter(|m| m.enabled).collect();
        enabled.iter().find(|m| m.focused).or_else(|| enabled.first()).map(|m| (*m).clone())
    }

    /// Every output.
    #[must_use]
    pub fn all(&self) -> Vec<Monitor> {
        self.0.monitors.borrow().clone()
    }

    /// How many times the outputs were read from the compositor (they are read at start and after output events).
    #[must_use]
    pub fn reads(&self) -> u64 {
        self.0.reads.get()
    }

    fn read(&self) {
        let found = match &self.0.source {
            Source::NeoDesk(comp) => match comp.monitors() {
                Ok(monitors) => monitors,
                Err(err) => {
                    log::warn(&format!("cannot read neodesk-comp outputs: {err}"));
                    Vec::new()
                }
            },
            Source::Hyprland(hyprland) => match hyprland.request("j/monitors all") {
                Ok(text) => parse_monitors(&text).unwrap_or_default(),
                Err(err) => {
                    log::warn(&format!("cannot read Hyprland's outputs: {err}"));
                    Vec::new()
                }
            },
            Source::Sway(socket) => {
                sway_request(socket, SWAY_GET_OUTPUTS, "").map_or_default(|t| parse_sway_outputs(&t))
            }
        };
        self.0.reads.set(self.0.reads.get() + 1);
        self.0.monitors.replace(found);
    }

    fn focus(&self, name: &str) {
        let mut monitors = self.0.monitors.borrow_mut();
        if !monitors.iter().any(|m| m.name == name) {
            drop(monitors);
            self.read(); // an output it has not told us about yet
            return;
        }
        for monitor in monitors.iter_mut() {
            monitor.focused = monitor.name == name;
        }
    }

    fn follow_sway(&self, socket: &Path) {
        let client = gio::SocketClient::new();
        let address = gio::UnixSocketAddress::new(socket);
        let Ok(connection) = SocketClientExt::connect(&client, &address, gio::Cancellable::NONE) else { return };
        let subscribe = {
            let payload = r#"["workspace","output"]"#;
            let mut message = Vec::new();
            message.extend_from_slice(SWAY_MAGIC);
            message.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(0).to_ne_bytes());
            message.extend_from_slice(&SWAY_SUBSCRIBE.to_ne_bytes());
            message.extend_from_slice(payload.as_bytes());
            message
        };
        if connection.output_stream().write_all(&subscribe, gio::Cancellable::NONE).is_err() {
            return;
        }
        let input = connection.input_stream();
        self.0.sway_events.replace(Some(connection));
        read_sway_events(Rc::downgrade(&self.0), input);
    }
}

fn read_sway_events(outputs: Weak<OutputsInner>, input: gio::InputStream) {
    let header = vec![0u8; SWAY_HEADER];
    input.clone().read_all_async(header, glib::Priority::DEFAULT, gio::Cancellable::NONE, move |result| {
        let Ok((header, read, None)) = result else { return };
        if read != SWAY_HEADER || &header[..6] != SWAY_MAGIC {
            return;
        }
        let length = u32::from_ne_bytes([header[6], header[7], header[8], header[9]]);
        let payload = vec![0u8; usize::try_from(length).unwrap_or(0)];
        let stream = input.clone();
        input.read_all_async(payload, glib::Priority::DEFAULT, gio::Cancellable::NONE, move |result| {
            if result.is_err() {
                return;
            }
            let Some(inner) = outputs.upgrade() else { return };
            Outputs(inner).read(); // a workspace or an output changed: the focused output may have moved
            read_sway_events(outputs, stream);
        });
    });
}

/// The output named by a focus event's data.
#[must_use]
pub fn focused_name<'a>(event: &str, data: &'a str) -> &'a str {
    let mut parts = data.split(',');
    if event == "focusedmonv2" {
        parts.next(); // its id
    }
    parts.next().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_focus_event_names_its_output() {
        assert_eq!(focused_name("focusedmon", "eDP-1,3"), "eDP-1");
        assert_eq!(focused_name("focusedmonv2", "1,HDMI-A-1,4"), "HDMI-A-1");
        assert_eq!(focused_name("focusedmon", ""), "");
    }

    #[test]
    fn sways_outputs_read_as_monitors() {
        let text = r#"[{"name":"HEADLESS-1","active":true,"focused":true,"scale":2.0,"transform":"normal",
            "rect":{"x":0,"y":0,"width":640,"height":400},
            "current_mode":{"width":1280,"height":800,"refresh":60000}}]"#;
        let found = parse_sway_outputs(text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "HEADLESS-1");
        assert!(found[0].focused);
        assert_eq!(found[0].logical_size(), (640, 400));
    }

    #[test]
    fn sway_messages_are_framed_as_i3_ipc() {
        let (mut ours, mut theirs) = UnixStream::pair().expect("a socket pair");
        send_sway(&mut ours, SWAY_GET_OUTPUTS, "").expect("sent");
        let (kind, payload) = read_sway(&mut theirs).expect("read");
        assert_eq!((kind, payload.as_str()), (SWAY_GET_OUTPUTS, ""));
    }
}
