// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk compositor (`neodesk-comp`) IPC protocol and [`Backend`] client.
//!
//! `neodesk-comp` listens on `$XDG_RUNTIME_DIR/neodesk-comp.sock` (`0600`) for newline-delimited JSON requests and
//! broadcasts real-time session events on `$XDG_RUNTIME_DIR/neodesk-comp-events.sock` (`0600`). Every NeoDesk
//! component (`neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, Settings) talks to `neodesk-comp` through the
//! same [`Backend`] trait — zero `hyprctl` subprocesses, zero config glue.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Backend, CompositorError, Mode, Monitor, Window};

/// Environment variable set by `neodesk-comp` pointing at its `0600` control socket.
pub const SOCKET_VAR: &str = "NEODESK_COMP_SOCKET";
/// Environment variable set by `neodesk-comp` pointing at its `0600` event broadcast socket.
pub const EVENTS_SOCKET_VAR: &str = "NEODESK_COMP_EVENTS_SOCKET";
/// Default control socket filename inside `$XDG_RUNTIME_DIR`.
pub const SOCKET_NAME: &str = "neodesk-comp.sock";
/// Default event broadcast socket filename inside `$XDG_RUNTIME_DIR`.
pub const EVENTS_SOCKET_NAME: &str = "neodesk-comp-events.sock";
/// Read/write timeout for one IPC round-trip.
pub const IPC_TIMEOUT: Duration = Duration::from_secs(3);

/// Wire representation of a [`Mode`] exchanged with `neodesk-comp`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WireMode {
    /// Pixel width.
    pub width: i64,
    /// Pixel height.
    pub height: i64,
    /// Refresh rate in Hz.
    pub refresh_hz: f64,
}

impl From<WireMode> for Mode {
    fn from(m: WireMode) -> Self {
        Self { width: m.width, height: m.height, refresh_hz: m.refresh_hz }
    }
}

impl From<Mode> for WireMode {
    fn from(m: Mode) -> Self {
        Self { width: m.width, height: m.height, refresh_hz: m.refresh_hz }
    }
}

/// Wire representation of a [`Monitor`] exchanged with `neodesk-comp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireMonitor {
    /// Connector name (e.g. `eDP-1`, `HEADLESS-1`).
    pub name: String,
    /// Make and model description.
    pub description: String,
    /// Active mode.
    pub mode: WireMode,
    /// All advertised modes.
    pub available_modes: Vec<WireMode>,
    /// Layout X in logical pixels.
    pub x: i64,
    /// Layout Y in logical pixels.
    pub y: i64,
    /// Scale factor.
    pub scale: f64,
    /// `wl_output::Transform` (0–7).
    pub transform: i64,
    /// Whether focused.
    pub focused: bool,
    /// Whether enabled.
    pub enabled: bool,
    /// Whether VRR is active.
    pub vrr: bool,
    /// Mirrored connector name, if any.
    pub mirror_of: Option<String>,
}

impl From<WireMonitor> for Monitor {
    fn from(m: WireMonitor) -> Self {
        Self {
            name: m.name,
            description: m.description,
            mode: m.mode.into(),
            available_modes: m.available_modes.into_iter().map(Into::into).collect(),
            x: m.x,
            y: m.y,
            scale: m.scale,
            transform: m.transform,
            focused: m.focused,
            enabled: m.enabled,
            vrr: m.vrr,
            mirror_of: m.mirror_of,
        }
    }
}

impl From<Monitor> for WireMonitor {
    fn from(m: Monitor) -> Self {
        Self {
            name: m.name,
            description: m.description,
            mode: m.mode.into(),
            available_modes: m.available_modes.into_iter().map(Into::into).collect(),
            x: m.x,
            y: m.y,
            scale: m.scale,
            transform: m.transform,
            focused: m.focused,
            enabled: m.enabled,
            vrr: m.vrr,
            mirror_of: m.mirror_of,
        }
    }
}

/// Wire representation of a [`Window`] exchanged with `neodesk-comp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireWindow {
    /// Unique compositor handle (e.g. `"0x1"`).
    pub address: String,
    /// Stable foreign-toplevel identifier.
    pub stable_id: String,
    /// Current app ID / class.
    pub wm_class: String,
    /// Initial app ID / class.
    pub initial_class: String,
    /// Current title.
    pub title: String,
    /// Workspace name (`"1"`..`"9"` or `special:minimized`).
    pub workspace: String,
}

impl From<WireWindow> for Window {
    fn from(w: WireWindow) -> Self {
        Self {
            address: w.address,
            stable_id: w.stable_id,
            wm_class: w.wm_class,
            initial_class: w.initial_class,
            title: w.title,
            workspace: w.workspace,
        }
    }
}

impl From<Window> for WireWindow {
    fn from(w: Window) -> Self {
        Self {
            address: w.address,
            stable_id: w.stable_id,
            wm_class: w.wm_class,
            initial_class: w.initial_class,
            title: w.title,
            workspace: w.workspace,
        }
    }
}

/// Typed control requests accepted by `neodesk-comp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// Health check returning compositor name and protocol version.
    Ping,
    /// List all monitors.
    Monitors,
    /// List all mapped windows (most recently focused first).
    Windows,
    /// Focus a window by compositor handle.
    FocusWindow {
        /// Window handle (`Window::address`).
        address: String,
    },
    /// Minimise a window natively (sets `minimised = true` and hides it from layout).
    MinimiseWindow {
        /// Window handle (`Window::address`).
        address: String,
    },
    /// Restore a minimised window back onto the active workspace and focus it.
    RestoreWindow {
        /// Window handle (`Window::address`).
        address: String,
    },
    /// Politely ask a window to close (`xdg_toplevel.close`).
    CloseWindow {
        /// Window handle (`Window::address`).
        address: String,
    },
    /// Switch active workspace (`"1"`..`"9"` or named).
    SwitchWorkspace {
        /// Target workspace name.
        workspace: String,
    },
    /// Move a window silently onto `workspace`.
    MoveWindowToWorkspace {
        /// Window handle (`Window::address`).
        address: String,
        /// Target workspace name.
        workspace: String,
    },
    /// Query current session-lock state (`locked`, `lock_client_alive`).
    LockState,
    /// Toggle native compositor Game Mode (hardware VRR, Direct Scanout preference, idle inhibition).
    SetGameMode {
        /// Whether Game Mode should be active.
        enabled: bool,
    },
    /// Query current native Game Mode and hardware VRR state.
    GameModeState,
    /// Reload `$XDG_CONFIG_HOME/neodesk/shortcuts.toml`.
    ReloadShortcuts,
    /// Request clean compositor shutdown.
    ExitSession,
}

/// Typed replies sent back by `neodesk-comp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Reply {
    /// Request succeeded with no payload.
    Ok,
    /// Pong response.
    Pong {
        /// Compositor identifier (`"neodesk-comp"`).
        compositor: String,
        /// Protocol revision.
        protocol: u32,
        /// Active workspace name.
        active_workspace: String,
        /// Whether session is locked.
        locked: bool,
    },
    /// Monitor list.
    Monitors {
        /// Outputs known to the compositor.
        monitors: Vec<WireMonitor>,
    },
    /// Window list.
    Windows {
        /// Mapped windows ordered most-recently-focused first.
        windows: Vec<WireWindow>,
    },
    /// Session-lock state.
    LockState {
        /// Whether the session is locked (blocks non-lock surfaces & input).
        locked: bool,
        /// Whether a lock client currently holds the active lock surface.
        lock_client_alive: bool,
    },
    /// Native Game Mode and hardware VRR state.
    GameModeState {
        /// Whether native compositor Game Mode is currently enabled.
        enabled: bool,
        /// Whether at least one DRM output currently has hardware VRR enabled.
        vrr_active: bool,
    },
    /// Request was refused or failed.
    Error {
        /// Human-readable error message.
        message: String,
    },
}

/// Real-time events broadcast over `$XDG_RUNTIME_DIR/neodesk-comp-events.sock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A new toplevel window mapped.
    WindowOpened {
        /// Newly opened window.
        window: WireWindow,
    },
    /// A toplevel window closed.
    WindowClosed {
        /// Closed window handle.
        address: String,
    },
    /// Keyboard focus moved to another window (or none).
    ActiveWindowChanged {
        /// Focused window handle (`None` when unfocused).
        address: Option<String>,
        /// Focused app ID / class (`None` when unfocused).
        wm_class: Option<String>,
        /// Focused title (`None` when unfocused).
        title: Option<String>,
    },
    /// Active workspace changed.
    WorkspaceChanged {
        /// Active workspace name.
        workspace: String,
    },
    /// Session lock state transitioned.
    LockChanged {
        /// True when locked.
        locked: bool,
    },
    /// Native compositor Game Mode toggled on or off.
    GameModeChanged {
        /// True when Game Mode is active.
        enabled: bool,
    },
}

/// Client talking to a running `neodesk-comp` instance over its Unix socket.
#[derive(Debug, Clone)]
pub struct NeoDeskComp {
    socket: PathBuf,
}

impl NeoDeskComp {
    /// Connect to a specific socket path (tests pass a private temp socket).
    #[must_use]
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self { socket: socket.into() }
    }

    /// Discover the running `neodesk-comp` socket from [`SOCKET_VAR`] or `$XDG_RUNTIME_DIR/neodesk-comp.sock`.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        if let Some(raw) = std::env::var_os(SOCKET_VAR)
            && !raw.is_empty()
        {
            return Some(Self::new(PathBuf::from(raw)));
        }
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
        let candidate = PathBuf::from(runtime).join(SOCKET_NAME);
        candidate.exists().then(|| Self::new(candidate))
    }

    /// The socket path this client uses.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    /// Send one typed [`Request`] and decode the [`Reply`].
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` is unreachable, times out, or returns malformed JSON.
    pub fn send(&self, request: &Request) -> Result<Reply, CompositorError> {
        let mut stream = UnixStream::connect(&self.socket).map_err(|err| {
            CompositorError(format!("cannot connect to neodesk-comp at {}: {err}", self.socket.display()))
        })?;
        let _ = stream.set_read_timeout(Some(IPC_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IPC_TIMEOUT));
        let mut line = serde_json::to_string(request)
            .map_err(|err| CompositorError(format!("could not encode neodesk-comp request: {err}")))?;
        line.push('\n');
        stream
            .write_all(line.as_bytes())
            .map_err(|err| CompositorError(format!("failed writing to neodesk-comp: {err}")))?;
        let mut reader = BufReader::new(stream);
        let mut response = String::new();
        reader
            .read_line(&mut response)
            .map_err(|err| CompositorError(format!("failed reading neodesk-comp reply: {err}")))?;
        if response.trim().is_empty() {
            return Err(CompositorError("neodesk-comp closed the connection without replying".to_owned()));
        }
        serde_json::from_str(&response).map_err(|err| CompositorError(format!("unexpected neodesk-comp reply: {err}")))
    }

    fn expect_ok(&self, request: &Request) -> Result<(), CompositorError> {
        match self.send(request)? {
            Reply::Ok => Ok(()),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected reply from neodesk-comp: {other:?}"))),
        }
    }
}

impl Backend for NeoDeskComp {
    fn monitors(&self) -> Result<Vec<Monitor>, CompositorError> {
        match self.send(&Request::Monitors)? {
            Reply::Monitors { monitors } => Ok(monitors.into_iter().map(Into::into).collect()),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected monitors reply: {other:?}"))),
        }
    }

    fn exit_session(&self) -> Result<(), CompositorError> {
        self.expect_ok(&Request::ExitSession)
    }

    fn windows(&self) -> Result<Vec<Window>, CompositorError> {
        match self.send(&Request::Windows)? {
            Reply::Windows { windows } => Ok(windows.into_iter().map(Into::into).collect()),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected windows reply: {other:?}"))),
        }
    }

    fn focus_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.expect_ok(&Request::FocusWindow { address: window.address.clone() })
    }

    fn minimise_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.expect_ok(&Request::MinimiseWindow { address: window.address.clone() })
    }

    fn restore_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.expect_ok(&Request::RestoreWindow { address: window.address.clone() })
    }

    fn close_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.expect_ok(&Request::CloseWindow { address: window.address.clone() })
    }

    fn switch_workspace(&self, workspace: &str) -> Result<(), CompositorError> {
        self.expect_ok(&Request::SwitchWorkspace { workspace: workspace.to_owned() })
    }

    fn move_window_to_workspace(&self, window: &Window, workspace: &str) -> Result<(), CompositorError> {
        self.expect_ok(&Request::MoveWindowToWorkspace {
            address: window.address.clone(),
            workspace: workspace.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_request_and_reply_round_trip() {
        let req = Request::MoveWindowToWorkspace { address: "0x42".into(), workspace: "3".into() };
        let encoded = serde_json::to_string(&req).expect("encode request");
        let decoded: Request = serde_json::from_str(&encoded).expect("decode request");
        assert_eq!(decoded, req);

        let reply =
            Reply::Pong { compositor: "neodesk-comp".into(), protocol: 1, active_workspace: "1".into(), locked: false };
        let encoded = serde_json::to_string(&reply).expect("encode reply");
        let decoded: Reply = serde_json::from_str(&encoded).expect("decode reply");
        assert_eq!(decoded, reply);
    }

    #[test]
    fn wire_event_round_trip() {
        let ev = Event::ActiveWindowChanged {
            address: Some("0x7".into()),
            wm_class: Some("org.neodesk.Terminal".into()),
            title: Some("Terminal".into()),
        };
        let encoded = serde_json::to_string(&ev).expect("encode event");
        let decoded: Event = serde_json::from_str(&encoded).expect("decode event");
        assert_eq!(decoded, ev);
    }
}
