// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-comp` — NeoDesk's native pure-Rust Wayland compositor built on Smithay.
//!
//! Owns display management, input, global OS shortcuts (`$XDG_CONFIG_HOME/neodesk/shortcuts.toml`),
//! window tiling/minimising, `wlr-layer-shell` overlays, atomic `ext-session-lock-v1`
//! lock resilience, and NeoDesk's typed compositor IPC sockets (`neodesk-comp.sock` &
//! `neodesk-comp-events.sock`) with zero third-party compositor dependency and zero idle wakeups.

pub mod backend;
pub mod blur;
pub mod capture_render;
pub mod cursor;
pub mod decor;
pub mod drm;
pub mod effects;
#[cfg(test)]
mod gpu_test;
pub mod handlers;
pub mod ipc;
pub mod layout;
pub mod protocols;
pub mod state;
pub mod touch;
pub mod xwayland;

use std::path::PathBuf;
use std::time::Duration;

/// One frame at 60 Hz: the event loop's wake-up cap and the presentation interval hinted to clients.
pub(crate) const FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Write one diagnostic line to stderr (the systemd journal in a bare-metal session).
pub(crate) fn log_line(msg: &str) {
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("neodesk-comp: {msg}\n").as_bytes());
}

/// Which display backend `neodesk-comp` runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Auto-detect: uses [`Self::Nested`] when inside an existing Wayland/X11 session, otherwise [`Self::Drm`].
    Auto,
    /// Headless software compositor (`PixmanRenderer`) — ideal for automated testing and CI.
    Headless,
    /// Nested desktop window (`winit` + OpenGL ES 2.0 `GlesRenderer`) for live development.
    Nested,
    /// Bare-metal hardware display via DRM/KMS + GBM + EGL + `libinput` + `libseat` + `udev`.
    Drm,
}

/// Startup configuration for a `neodesk-comp` instance.
#[derive(Debug, Clone)]
pub struct CompConfig {
    /// Display backend mode.
    pub backend: BackendKind,
    /// Initial virtual/nested output width in physical pixels.
    pub width: i32,
    /// Initial virtual/nested output height in physical pixels.
    pub height: i32,
    /// Output scale factor (e.g. `1.0`, `2.0`).
    pub scale: f64,
    /// Output refresh rate in millihertz (e.g. `60_000`).
    pub refresh_mhz: i32,
    /// Optional explicit Wayland socket name (defaults to auto-selected `wayland-N`).
    pub wayland_socket: Option<String>,
    /// Optional explicit control IPC socket path (defaults to `$XDG_RUNTIME_DIR/neodesk-comp.sock`).
    pub ipc_socket: Option<PathBuf>,
    /// Optional explicit event IPC socket path (defaults to `$XDG_RUNTIME_DIR/neodesk-comp-events.sock`).
    pub events_socket: Option<PathBuf>,
    /// Optional command spawned automatically once sockets are listening.
    pub startup_command: Vec<String>,
    /// Greeter session mode (for `greetd`): skip user desktop services/XWayland and exit when the startup command exits.
    pub greeter: bool,
    /// More headless outputs beside the first, laid out left to right (`--output WxH[@SCALE]`).
    pub extra_outputs: Vec<VirtualOutput>,
}

/// One more headless output: its size in physical pixels and its scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualOutput {
    /// Width in physical pixels.
    pub width: i32,
    /// Height in physical pixels.
    pub height: i32,
    /// Scale factor.
    pub scale: f64,
}

impl Default for CompConfig {
    fn default() -> Self {
        Self {
            backend: BackendKind::Auto,
            width: 1280,
            height: 800,
            scale: 1.0,
            refresh_mhz: 60_000,
            wayland_socket: None,
            ipc_socket: None,
            events_socket: None,
            startup_command: Vec::new(),
            greeter: false,
            extra_outputs: Vec::new(),
        }
    }
}
