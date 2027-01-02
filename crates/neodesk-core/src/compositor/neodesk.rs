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

use super::{Backend, CompositorError, Mode, Monitor, MonitorConfig, Window};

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
/// Read timeout for offscreen PNG capture requests (hi-DPI software/GPU readback + PNG encode).
pub const CAPTURE_IPC_TIMEOUT: Duration = Duration::from_secs(15);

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

fn default_true() -> bool {
    true
}

/// Wire representation of a [`Monitor`] exchanged with `neodesk-comp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // independent orthogonal monitor flags exchanged over IPC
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
    /// Whether this monitor is the primary (main) display.
    #[serde(default)]
    pub primary: bool,
    /// Whether display output power (`zwlr_output_power_v1`) is currently on.
    #[serde(default = "default_true")]
    pub power: bool,
    /// Whether a fullscreen window covers the bar and the resting dock there.
    #[serde(default)]
    pub panels_covered: bool,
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
            primary: m.primary,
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
            primary: m.primary,
            power: true,
            panels_covered: false,
        }
    }
}

/// How far the switching between windows with a held modifier (`Alt+Tab`) is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSwitching {
    /// Handle of the window picked so far.
    pub address: String,
    /// The window switcher goes on from there by itself: it gets all the keys now, letting go of `Alt` too.
    pub handed_over: bool,
    /// The held keys: letting go of one of them switches. Names as [`crate::shortcuts::Modifiers::tokens`] has them.
    pub held: Vec<String>,
}

/// Wire representation of a [`Window`] exchanged with `neodesk-comp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // independent facts about a window exchanged over IPC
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
    /// Owning client Unix PID when known (used for `AppMenu` matching).
    #[serde(default)]
    pub pid: Option<u32>,
    /// Output connector name hosting this window.
    #[serde(default)]
    pub monitor: String,
    /// Layout X in logical pixels.
    #[serde(default)]
    pub x: i32,
    /// Layout Y in logical pixels.
    #[serde(default)]
    pub y: i32,
    /// Window width in logical pixels.
    #[serde(default)]
    pub width: i32,
    /// Window height in logical pixels.
    #[serde(default)]
    pub height: i32,
    /// Whether the window is floating.
    #[serde(default)]
    pub floating: bool,
    /// Whether the window is fullscreen.
    #[serde(default)]
    pub fullscreen: bool,
    /// Whether a modal dialog on the screen has to be answered before this window can be used.
    #[serde(default)]
    pub blocked: bool,
    /// Whether it only helps its app and nobody sees it: what stands for the tray icon of a Windows app, for example.
    #[serde(default)]
    pub auxiliary: bool,
}

/// Wire representation of one compositor workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireWorkspace {
    /// Numeric workspace ID (`1`..`9`, or negative for named workspaces).
    pub id: i64,
    /// Display name (`"1"`, `"2"`, ...).
    pub name: String,
    /// Connector name of the monitor showing this workspace.
    pub monitor: String,
    /// Number of non-minimised windows on this workspace.
    pub windows: usize,
    /// Whether this workspace is currently active.
    pub active: bool,
    /// Whether an app on this workspace requested attention (e.g. opened link / background dialog).
    #[serde(default)]
    pub urgent: bool,
}

/// Wire representation of one active compositor-side idle inhibitor (`zwp_idle_inhibit_manager_v1` surface or Game Mode).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireIdleInhibitor {
    /// Desktop app ID / window class (e.g. `"mpv"`, `"org.neodesk.MediaPlayer"`), or empty when not tied to an app ID.
    pub app_id: String,
    /// Window title (or human-readable label such as `"Game Mode"`).
    pub title: String,
    /// Optional plain-English reason shown in Settings (empty to use the default `"Keeping screen on"`).
    #[serde(default)]
    pub reason: String,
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
            blocked: w.blocked,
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
            pid: None,
            monitor: String::new(),
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            floating: false,
            fullscreen: false,
            blocked: w.blocked,
            auxiliary: false,
        }
    }
}

const fn default_left_button() -> u32 {
    0x110 // BTN_LEFT
}

/// Typed control requests accepted by `neodesk-comp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// Health check returning compositor name and protocol version.
    Ping,
    /// List all monitors.
    Monitors,
    /// List all mapped windows (most recently focused first).
    Windows,
    /// List all workspaces and identify the active one.
    Workspaces,
    /// Query the currently focused window (with PID and geometry).
    ActiveWindow,
    /// Snap/position a window cleanly to a logical rectangle.
    SnapWindow {
        /// Window handle (`Window::address`).
        address: String,
        /// Whether to float the window before positioning.
        floating: bool,
        /// Target X in logical pixels.
        x: i32,
        /// Target Y in logical pixels.
        y: i32,
        /// Target width in logical pixels.
        width: i32,
        /// Target height in logical pixels.
        height: i32,
    },
    /// Focus a window by compositor handle.
    FocusWindow {
        /// Window handle (`Window::address`).
        address: String,
    },
    /// How far the switching between windows with a held modifier (`Alt+Tab`) is ([`Reply::WindowSwitching`]).
    WindowSwitching,
    /// The window switcher stays open though the held key was let go: something is typed in it.
    WindowSwitcherStays,
    /// Toggle floating vs tiled mode on `address` (or the currently active window when `None`).
    ToggleFloating {
        /// Optional window handle (`Window::address`).
        #[serde(default)]
        address: Option<String>,
    },
    /// Swap the currently active window directly with `address` (exchanging cells or workspaces/slots).
    SwapWindow {
        /// Target window handle (`Window::address`).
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
    /// End the program of a window that does not respond, as the user decided. What is not saved in it is lost.
    EndProgram {
        /// Window handle (`Window::address`).
        address: String,
    },
    /// Switch active workspace (`"1"`..`"9"` or named) on `monitor` (or the focused monitor when `None`).
    SwitchWorkspace {
        /// Target workspace name.
        workspace: String,
        /// Optional connector name of the monitor whose bar/action initiated the switch.
        #[serde(default)]
        monitor: Option<String>,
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
    /// Notify `ext-idle-notify-v1` listeners of synthetic user activity (e.g. `org.freedesktop.ScreenSaver.SimulateUserActivity`).
    NotifyUserActivity,
    /// Toggle native compositor Game Mode (hardware VRR, Direct Scanout preference, idle inhibition).
    SetGameMode {
        /// Whether Game Mode should be active.
        enabled: bool,
    },
    /// Query current native Game Mode and hardware VRR state.
    GameModeState,
    /// List visible surfaces currently holding a Wayland `zwp_idle_inhibitor_v1` (plus Game Mode when enabled).
    IdleInhibitors,
    /// Reload `$XDG_CONFIG_HOME/neodesk/shortcuts.toml`.
    ReloadShortcuts,
    /// Live-reload `$XDG_CONFIG_HOME/neodesk/config.toml` (`[compositor]` gaps, cursor theme/size, Game Mode, visual effects) and shortcuts without restarting the compositor.
    ReloadConfig,
    /// Configure a monitor's mode, scale, position, rotation, VRR, enabled state, or mirroring.
    ConfigureMonitor {
        /// Desired configuration for one output connector.
        config: MonitorConfig,
    },
    /// Render one window (on any active or background workspace) offscreen directly to a PNG file without
    /// switching workspaces or moving the window.
    CaptureWindow {
        /// Window handle (`address` or `stable_id`).
        address: String,
        /// Destination PNG path.
        path: String,
    },
    /// Render all mapped windows of any workspace (active or background) offscreen directly to a PNG file
    /// without switching workspaces or moving windows.
    CaptureWorkspace {
        /// Target workspace name (`"1"`..`"9"` or named).
        workspace: String,
        /// Optional monitor connector name to size/scale the capture against.
        #[serde(default)]
        monitor: Option<String>,
        /// Destination PNG path.
        path: String,
    },
    /// Send a pointer click directly to a window on any workspace at window-local logical coordinates `(x, y)`
    /// without moving the visible cursor or switching workspaces.
    WindowClick {
        /// Window handle (`address` or `stable_id`).
        address: String,
        /// Window-local logical X coordinate.
        x: f64,
        /// Window-local logical Y coordinate.
        y: f64,
        /// Linux input button code (`0x110` left, `0x111` right, `0x112` middle).
        #[serde(default = "default_left_button")]
        button: u32,
    },
    /// Send a keyboard key press+release directly to a window on any workspace without switching workspaces
    /// or moving the window.
    WindowKey {
        /// Window handle (`address` or `stable_id`).
        address: String,
        /// Linux evdev keycode (e.g. `28` = Enter, `1` = Escape, `15` = Tab).
        keycode: u32,
        /// Optional modifier names (`"ctrl"`, `"shift"`, `"alt"`, `"super"`).
        #[serde(default)]
        modifiers: Vec<String>,
    },
    /// Type UTF-8 text directly into a window on any workspace without switching workspaces or moving the window.
    WindowType {
        /// Window handle (`address` or `stable_id`).
        address: String,
        /// Text to type.
        text: String,
    },
    /// Inject a system-wide Linux evdev key press or release through the compositor's live keyboard
    /// and shortcut pipeline (strictly rejected while locked; powers Windows `SendInput` hotkeys and
    /// multimedia controls across native Linux apps).
    InjectKey {
        /// Linux evdev keycode (`1..=767`, e.g. `115` = `KEY_VOLUMEUP`, `164` = `KEY_PLAYPAUSE`, `30` = `KEY_A`).
        keycode: u32,
        /// `true` for key press, `false` for key release.
        pressed: bool,
    },
    /// Inject a Unicode scalar value (e.g. Windows `SendInput` `KEYEVENTF_UNICODE`) into the currently
    /// focused window via evdev (ASCII/Enter/Tab) or `zwp_text_input_v3` `commit_string` (non-ASCII).
    InjectUnicode {
        /// Unicode scalar value (`char as u32`).
        codepoint: u32,
    },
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
    /// Workspace list.
    Workspaces {
        /// Active and occupied workspaces.
        workspaces: Vec<WireWorkspace>,
        /// Name of the active workspace.
        active: String,
    },
    /// Currently focused window metadata (`window: None` when unfocused).
    ActiveWindow {
        /// Focused window, if any.
        window: Option<WireWindow>,
    },
    /// Switching between windows with a held modifier (`Alt+Tab`).
    WindowSwitching {
        /// How far it is (`None`: not switching).
        switching: Option<WindowSwitching>,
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
    /// Active compositor-side idle inhibitors (visible `zwp_idle_inhibitor_v1` surfaces and Game Mode).
    IdleInhibitors {
        /// Currently active inhibitors keeping screens awake.
        inhibitors: Vec<WireIdleInhibitor>,
    },
    /// Offscreen PNG capture completed.
    Captured {
        /// Destination PNG path written atomically.
        path: String,
        /// Physical image width in pixels.
        width: u32,
        /// Physical image height in pixels.
        height: u32,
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
    /// The app of a window hangs: it has not answered since it was asked to close the window. Sent again when it is
    /// asked again.
    WindowNotResponding {
        /// The window.
        window: WireWindow,
    },
    /// The app of a window that did not respond does again.
    WindowResponding {
        /// Window handle (`WireWindow::address`).
        address: String,
    },
    /// A tiled window's target compositor geometry changed (split, close, seam drag, or bar resize).
    WindowGeometryChanged {
        /// Window handle (`WireWindow::address`).
        address: String,
        /// Current app ID / class (`WireWindow::wm_class`).
        wm_class: String,
        /// New logical tile width.
        width: i32,
        /// New logical tile height.
        height: i32,
    },
    /// A window went fullscreen, or is not anymore.
    WindowFullscreenChanged {
        /// Window handle (`WireWindow::address`).
        address: String,
        /// Whether it is fullscreen now.
        fullscreen: bool,
    },
    /// A fullscreen window covers the bar and the resting dock of a monitor, or does not anymore
    /// ([`WireMonitor::panels_covered`]). A window that opens fullscreen covers them from its first picture on.
    PanelsCoveredChanged {
        /// Connector name of the monitor.
        monitor: String,
        /// Whether they are covered now.
        covered: bool,
    },
    /// Keyboard focus moved to another window (or none).
    ActiveWindowChanged {
        /// Focused window handle (`None` when unfocused).
        address: Option<String>,
        /// Focused app ID / class (`None` when unfocused).
        wm_class: Option<String>,
        /// Focused title (`None` when unfocused).
        title: Option<String>,
        /// Owning client Unix PID (`None` when unfocused or unknown).
        #[serde(default)]
        pid: Option<u32>,
    },
    /// Switching between windows with a held modifier (`Alt+Tab`) started, went on to another window, or is over.
    /// Not sent any more once the window switcher has taken over.
    WindowSwitching {
        /// The picked window's handle (`None`: over, because the switch was made or given up).
        address: Option<String>,
    },
    /// Active workspace changed.
    WorkspaceChanged {
        /// Active workspace name.
        workspace: String,
    },
    /// A workspace's attention/urgency state changed (e.g. background link opened in Chrome).
    WorkspaceUrgent {
        /// Workspace name (`"1"`..`"9"`).
        workspace: String,
        /// Whether this workspace currently demands attention.
        urgent: bool,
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
    /// The set of visible compositor-side idle inhibitors (`zwp_idle_inhibit_manager_v1`) changed.
    IdleInhibitorsChanged,
    /// Physical Escape key was pressed (used by clipboard typing to abort immediately without stealing focus).
    EscapePressed,
    /// Physical Shift modifier transitioned (used by the Top Bar slide-out menu hover+Shift alternate mode).
    ShiftStateChanged {
        /// True when Shift is currently pressed.
        pressed: bool,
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

    /// Derive the companion event-broadcast socket path from environment or sibling of [`Self::socket_path`].
    #[must_use]
    pub fn events_socket_path(&self) -> PathBuf {
        if let Some(raw) = std::env::var_os(EVENTS_SOCKET_VAR)
            && !raw.is_empty()
        {
            return PathBuf::from(raw);
        }
        self.socket.parent().map_or_else(|| PathBuf::from(EVENTS_SOCKET_NAME), |dir| dir.join(EVENTS_SOCKET_NAME))
    }

    /// Query all mapped windows with full geometry, PID, floating, and fullscreen metadata.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` fails to respond.
    pub fn wire_windows(&self) -> Result<Vec<WireWindow>, CompositorError> {
        match self.send(&Request::Windows)? {
            Reply::Windows { windows } => Ok(windows),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected windows reply: {other:?}"))),
        }
    }

    /// Query all workspaces and the active workspace name.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` fails to respond.
    pub fn workspaces(&self) -> Result<(Vec<WireWorkspace>, String), CompositorError> {
        match self.send(&Request::Workspaces)? {
            Reply::Workspaces { workspaces, active } => Ok((workspaces, active)),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected workspaces reply: {other:?}"))),
        }
    }

    /// Query the currently focused window (with PID and geometry).
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` fails to respond.
    pub fn active_window(&self) -> Result<Option<WireWindow>, CompositorError> {
        match self.send(&Request::ActiveWindow)? {
            Reply::ActiveWindow { window } => Ok(window),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected active_window reply: {other:?}"))),
        }
    }

    /// Position and resize a window cleanly in logical pixels (native Window Snap).
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the window is unknown or `neodesk-comp` refuses.
    pub fn snap_window(
        &self,
        address: &str,
        floating: bool,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<(), CompositorError> {
        self.expect_ok(&Request::SnapWindow { address: address.to_owned(), floating, x, y, width, height })
    }

    /// Toggle floating vs tiled mode on `address` (or the focused window when `None`).
    ///
    /// # Errors
    /// Returns [`CompositorError`] if no target window exists or `neodesk-comp` refuses.
    pub fn toggle_floating(&self, address: Option<&str>) -> Result<(), CompositorError> {
        self.expect_ok(&Request::ToggleFloating { address: address.map(str::to_owned) })
    }

    /// Ask `neodesk-comp` to live-reload config, input/touchpad preferences, effects, and shortcuts.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` is unreachable or rejects the reload.
    pub fn reload_config(&self) -> Result<(), CompositorError> {
        self.expect_ok(&Request::ReloadConfig)
    }

    /// Capture any window (on any active or background workspace) offscreen directly to a PNG file.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the session is locked, the window is unknown, or capture fails.
    pub fn capture_window(&self, address: &str, path: &Path) -> Result<(u32, u32), CompositorError> {
        match self
            .send(&Request::CaptureWindow { address: address.to_owned(), path: path.to_string_lossy().into_owned() })?
        {
            Reply::Captured { width, height, .. } => Ok((width, height)),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected capture_window reply: {other:?}"))),
        }
    }

    /// Capture any workspace (active or background) offscreen directly to a PNG file without switching workspaces.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the session is locked or capture fails.
    pub fn capture_workspace(
        &self,
        workspace: &str,
        monitor: Option<&str>,
        path: &Path,
    ) -> Result<(u32, u32), CompositorError> {
        match self.send(&Request::CaptureWorkspace {
            workspace: workspace.to_owned(),
            monitor: monitor.map(str::to_owned),
            path: path.to_string_lossy().into_owned(),
        })? {
            Reply::Captured { width, height, .. } => Ok((width, height)),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected capture_workspace reply: {other:?}"))),
        }
    }

    /// Send a pointer click directly to a window on any workspace without moving the cursor or switching workspaces.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the session is locked or the window is unknown.
    pub fn window_click(&self, address: &str, x: f64, y: f64, button: u32) -> Result<(), CompositorError> {
        self.expect_ok(&Request::WindowClick { address: address.to_owned(), x, y, button })
    }

    /// Send a key press+release directly to a window on any workspace without switching workspaces.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the session is locked or the window is unknown.
    pub fn window_key(&self, address: &str, keycode: u32, modifiers: &[String]) -> Result<(), CompositorError> {
        self.expect_ok(&Request::WindowKey { address: address.to_owned(), keycode, modifiers: modifiers.to_vec() })
    }

    /// Type text directly into a window on any workspace without switching workspaces.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the session is locked or the window is unknown.
    pub fn window_type(&self, address: &str, text: &str) -> Result<(), CompositorError> {
        self.expect_ok(&Request::WindowType { address: address.to_owned(), text: text.to_owned() })
    }

    /// Inject a system-wide Linux evdev key press or release through the live compositor keyboard pipeline.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the session is locked or `keycode` is invalid.
    pub fn inject_key(&self, keycode: u32, pressed: bool) -> Result<(), CompositorError> {
        self.expect_ok(&Request::InjectKey { keycode, pressed })
    }

    /// Inject one Unicode scalar value into the currently focused window.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the session is locked or `codepoint` is not a valid scalar value.
    pub fn inject_unicode(&self, codepoint: u32) -> Result<(), CompositorError> {
        self.expect_ok(&Request::InjectUnicode { codepoint })
    }

    /// Query all active compositor-side idle inhibitors (visible `zwp_idle_inhibitor_v1` surfaces and Game Mode).
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` fails to respond.
    pub fn idle_inhibitors(&self) -> Result<Vec<WireIdleInhibitor>, CompositorError> {
        match self.send(&Request::IdleInhibitors)? {
            Reply::IdleInhibitors { inhibitors } => Ok(inhibitors),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected idle_inhibitors reply: {other:?}"))),
        }
    }

    /// Send one typed [`Request`] and decode the [`Reply`].
    ///
    /// # Errors
    /// Returns [`CompositorError`] if `neodesk-comp` is unreachable, times out, or returns malformed JSON.
    pub fn send(&self, request: &Request) -> Result<Reply, CompositorError> {
        let mut stream = UnixStream::connect(&self.socket).map_err(|err| {
            CompositorError(format!("cannot connect to neodesk-comp at {}: {err}", self.socket.display()))
        })?;
        let read_timeout = match request {
            Request::CaptureWindow { .. } | Request::CaptureWorkspace { .. } => CAPTURE_IPC_TIMEOUT,
            _ => IPC_TIMEOUT,
        };
        let _ = stream.set_read_timeout(Some(read_timeout));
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

    /// How far the switching between windows with a held modifier (`Alt+Tab`) is; `None` when it is over.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the compositor does not answer as expected.
    pub fn window_switching(&self) -> Result<Option<WindowSwitching>, CompositorError> {
        match self.send(&Request::WindowSwitching)? {
            Reply::WindowSwitching { switching } => Ok(switching),
            Reply::Error { message } => Err(CompositorError(message)),
            other => Err(CompositorError(format!("unexpected window switching reply: {other:?}"))),
        }
    }

    /// Say that the window switcher stays open though the held key was let go: it gets the keys pressed since then.
    ///
    /// # Errors
    /// Returns [`CompositorError`] if the compositor does not answer as expected.
    pub fn window_switcher_stays(&self) -> Result<(), CompositorError> {
        self.expect_ok(&Request::WindowSwitcherStays)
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

    fn swap_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.expect_ok(&Request::SwapWindow { address: window.address.clone() })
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
        self.switch_workspace_on(workspace, None)
    }

    fn switch_workspace_on(&self, workspace: &str, monitor: Option<&str>) -> Result<(), CompositorError> {
        self.expect_ok(&Request::SwitchWorkspace {
            workspace: workspace.to_owned(),
            monitor: monitor.map(str::to_owned),
        })
    }

    fn move_window_to_workspace(&self, window: &Window, workspace: &str) -> Result<(), CompositorError> {
        self.expect_ok(&Request::MoveWindowToWorkspace {
            address: window.address.clone(),
            workspace: workspace.to_owned(),
        })
    }

    fn supports_configure_monitor(&self) -> bool {
        true
    }

    fn configure_monitor(&self, config: &MonitorConfig) -> Result<(), CompositorError> {
        self.expect_ok(&Request::ConfigureMonitor { config: config.clone() })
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

        let mon_req = Request::ConfigureMonitor {
            config: MonitorConfig {
                name: "DP-4".into(),
                enabled: true,
                mode: Some(Mode { width: 3440, height: 1440, refresh_hz: 100.0 }),
                position: Some((1280, 0)),
                scale: Some(1.25),
                transform: Some(0),
                vrr: Some(true),
                mirror_of: None,
                primary: Some(true),
            },
        };
        let encoded = serde_json::to_string(&mon_req).expect("encode configure_monitor");
        let decoded: Request = serde_json::from_str(&encoded).expect("decode configure_monitor");
        assert_eq!(decoded, mon_req);

        let sw_req = Request::SwitchWorkspace { workspace: "2".into(), monitor: Some("DP-1".into()) };
        let encoded = serde_json::to_string(&sw_req).expect("encode switch_workspace");
        let decoded: Request = serde_json::from_str(&encoded).expect("decode switch_workspace");
        assert_eq!(decoded, sw_req);

        let legacy_sw: Request =
            serde_json::from_str(r#"{"cmd":"switch_workspace","workspace":"4"}"#).expect("decode legacy switch");
        assert_eq!(legacy_sw, Request::SwitchWorkspace { workspace: "4".into(), monitor: None });

        let ik: Request =
            serde_json::from_str(r#"{"cmd":"inject_key","keycode":115,"pressed":true}"#).expect("decode inject_key");
        assert_eq!(ik, Request::InjectKey { keycode: 115, pressed: true });
        let iu: Request =
            serde_json::from_str(r#"{"cmd":"inject_unicode","codepoint":8364}"#).expect("decode inject_unicode");
        assert_eq!(iu, Request::InjectUnicode { codepoint: 0x20AC });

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
            pid: Some(4242),
        };
        let encoded = serde_json::to_string(&ev).expect("encode event");
        let decoded: Event = serde_json::from_str(&encoded).expect("decode event");
        assert_eq!(decoded, ev);
    }

    #[test]
    fn wire_conversions_and_socket_helpers_round_trip() {
        let mode = Mode { width: 2560, height: 1600, refresh_hz: 60.0 };
        let wmode = WireMode::from(mode);
        assert_eq!(Mode::from(wmode), mode);

        let monitor = Monitor {
            name: "eDP-1".into(),
            description: "Built-in".into(),
            mode,
            available_modes: vec![mode],
            x: 0,
            y: 0,
            scale: 2.0,
            transform: 0,
            focused: true,
            enabled: true,
            vrr: false,
            mirror_of: None,
            primary: true,
        };
        let wmon = WireMonitor::from(monitor.clone());
        assert_eq!(Monitor::from(wmon), monitor);

        let window = Window {
            address: "0x10".into(),
            stable_id: "s-10".into(),
            wm_class: "org.neodesk.App".into(),
            initial_class: "org.neodesk.App".into(),
            title: "App".into(),
            workspace: "1".into(),
            blocked: true,
        };
        let wwin = WireWindow::from(window.clone());
        assert_eq!(Window::from(wwin), window);

        let client = NeoDeskComp::new("/tmp/neodesk-test-dir/neodesk-comp.sock");
        assert_eq!(client.socket_path(), Path::new("/tmp/neodesk-test-dir/neodesk-comp.sock"));
        let ev_path = client.events_socket_path();
        assert!(ev_path.ends_with(EVENTS_SOCKET_NAME) || std::env::var_os(EVENTS_SOCKET_VAR).is_some());
        assert!(client.supports_configure_monitor());
        let _ = NeoDeskComp::from_env();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn neodesk_comp_client_handles_all_ipc_requests_and_errors_over_unix_socket() {
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("neodesk-comp.sock");
        let listener = UnixListener::bind(&sock).expect("bind unix socket");

        let sample_wmon = WireMonitor {
            name: "HEADLESS-1".into(),
            description: "Headless".into(),
            mode: WireMode { width: 1280, height: 800, refresh_hz: 60.0 },
            available_modes: vec![WireMode { width: 1280, height: 800, refresh_hz: 60.0 }],
            x: 0,
            y: 0,
            scale: 1.0,
            transform: 0,
            focused: true,
            enabled: true,
            vrr: false,
            mirror_of: None,
            primary: true,
            power: true,
            panels_covered: false,
        };
        let sample_wwin = WireWindow {
            address: "0x1".into(),
            stable_id: "w-1".into(),
            wm_class: "org.neodesk.Terminal".into(),
            initial_class: "org.neodesk.Terminal".into(),
            title: "Terminal".into(),
            workspace: "1".into(),
            blocked: false,
            auxiliary: false,
            pid: Some(1234),
            monitor: "HEADLESS-1".into(),
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            floating: false,
            fullscreen: false,
        };
        let sample_ws = WireWorkspace {
            id: 1,
            name: "1".into(),
            monitor: "HEADLESS-1".into(),
            windows: 1,
            active: true,
            urgent: false,
        };

        let srv_mon = sample_wmon.clone();
        let srv_win = sample_wwin.clone();
        let srv_ws = sample_ws.clone();

        // Spawn an in-process mock neodesk-comp answering 22 requests covering normal, error, unexpected,
        // empty EOF, and invalid JSON responses.
        let server = std::thread::spawn(move || {
            for idx in 0..27 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                reader.read_line(&mut line).expect("read req");
                let req: Request = serde_json::from_str(&line).expect("parse req");

                if idx == 24 {
                    // Simulate EOF without reply.
                    drop(stream);
                    continue;
                }
                if idx == 25 {
                    // Simulate invalid JSON reply.
                    let _ = stream.write_all(b"{not-json}\n");
                    continue;
                }
                if idx == 26 {
                    // Simulate unexpected reply type for Windows.
                    let mut out = serde_json::to_string(&Reply::Ok).unwrap();
                    out.push('\n');
                    let _ = stream.write_all(out.as_bytes());
                    continue;
                }

                let reply = match req {
                    Request::Monitors if idx == 22 => Reply::Error { message: "denied".into() },
                    Request::Monitors => Reply::Monitors { monitors: vec![srv_mon.clone()] },
                    Request::Windows if idx == 23 => Reply::Error { message: "locked".into() },
                    Request::Windows => Reply::Windows { windows: vec![srv_win.clone()] },
                    Request::Workspaces => Reply::Workspaces { workspaces: vec![srv_ws.clone()], active: "1".into() },
                    Request::ActiveWindow => Reply::ActiveWindow { window: Some(srv_win.clone()) },
                    Request::CaptureWindow { path, .. } | Request::CaptureWorkspace { path, .. } => {
                        Reply::Captured { path, width: 1280, height: 800 }
                    }
                    Request::Ping => Reply::Pong {
                        compositor: "neodesk-comp".into(),
                        protocol: 1,
                        active_workspace: "1".into(),
                        locked: false,
                    },
                    Request::FocusWindow { ref address } if address == "0xbad" => {
                        Reply::Error { message: "unknown window".into() }
                    }
                    _ => Reply::Ok,
                };
                let mut out = serde_json::to_string(&reply).unwrap();
                out.push('\n');
                stream.write_all(out.as_bytes()).expect("write reply");
            }
        });

        let client = NeoDeskComp::new(&sock);
        let win = Window::from(sample_wwin.clone());
        let cfg = MonitorConfig {
            name: "HEADLESS-1".into(),
            enabled: true,
            mode: None,
            position: None,
            scale: Some(1.0),
            transform: None,
            vrr: None,
            mirror_of: None,
            primary: Some(true),
        };

        // 0..21: happy paths across every method + Backend impl
        assert_eq!(client.monitors().unwrap().len(), 1); // 0
        assert_eq!(client.windows().unwrap().len(), 1); // 1
        assert_eq!(client.wire_windows().unwrap(), vec![sample_wwin.clone()]); // 2
        assert_eq!(client.workspaces().unwrap(), (vec![sample_ws], "1".to_owned())); // 3
        assert_eq!(client.active_window().unwrap(), Some(sample_wwin)); // 4
        client.snap_window("0x1", true, 10, 20, 640, 480).unwrap(); // 5
        client.reload_config().unwrap(); // 6
        assert_eq!(client.capture_window("0x1", Path::new("/tmp/w.png")).unwrap(), (1280, 800)); // 7
        assert_eq!(client.capture_workspace("1", Some("HEADLESS-1"), Path::new("/tmp/ws.png")).unwrap(), (1280, 800)); // 8
        client.window_click("0x1", 10.0, 20.0, 0x110).unwrap(); // 9
        client.window_key("0x1", 28, &["ctrl".to_owned()]).unwrap(); // 10
        client.window_type("0x1", "hello").unwrap(); // 11
        client.focus_window(&win).unwrap(); // 12
        client.swap_window(&win).unwrap(); // 13
        client.minimise_window(&win).unwrap(); // 14
        client.restore_window(&win).unwrap(); // 15
        client.close_window(&win).unwrap(); // 16
        client.switch_workspace("2").unwrap(); // 17
        client.switch_workspace_on("3", Some("HEADLESS-1")).unwrap(); // 18
        client.move_window_to_workspace(&win, "2").unwrap(); // 19
        client.configure_monitor(&cfg).unwrap(); // 20
        client.exit_session().unwrap(); // 21

        // 22..26: error, EOF, malformed JSON, unexpected reply
        assert_eq!(client.monitors().unwrap_err().0, "denied"); // 22
        assert_eq!(client.wire_windows().unwrap_err().0, "locked"); // 23
        assert!(client.send(&Request::Ping).is_err()); // 24 (EOF)
        assert!(client.send(&Request::Ping).is_err()); // 25 (malformed JSON)
        assert!(client.windows().is_err()); // 26 (unexpected Reply::Ok)

        server.join().expect("server join");

        // Missing socket returns connection error.
        let missing = NeoDeskComp::new(dir.path().join("does-not-exist.sock"));
        assert!(missing.send(&Request::Ping).is_err());
    }
}
