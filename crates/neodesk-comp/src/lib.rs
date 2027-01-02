// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-comp` — NeoDesk's native pure-Rust Wayland compositor built on Smithay.
//!
//! Owns display management, input, global OS shortcuts (`$XDG_CONFIG_HOME/neodesk/shortcuts.toml`),
//! window tiling/minimising, `wlr-layer-shell` overlays, atomic `ext-session-lock-v1`
//! lock resilience, and NeoDesk's typed compositor IPC sockets (`neodesk-comp.sock` &
//! `neodesk-comp-events.sock`) with zero third-party compositor dependency and zero idle wakeups.

pub mod a11y_keys;
pub mod backend;
pub mod blur;
pub mod capture_render;
pub mod closing;
pub mod cursor;
pub mod decor;
pub mod drm;
pub mod effects;
mod frames;
#[cfg(test)]
mod gpu_test;
pub mod handlers;
mod held_pictures;
mod hover;
pub mod input_prefs;
pub mod ipc;
pub mod layout;
mod menus;
pub mod night_light;
pub mod protocols;
mod screens_off;
pub mod smooth_scroll;
pub mod state;
pub mod stop_signals;
pub mod switching;
mod takeover;
pub mod touch;
pub mod virtual_keyboard;
pub mod x11_active;
pub mod x11_address;
pub mod x11_server;
pub mod x11_tray;
pub mod xwayland;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// One frame at 60 Hz: the event loop's wake-up cap and the presentation interval hinted to clients.
pub(crate) const FRAME_INTERVAL: Duration = Duration::from_millis(16);

static QUIET_STDIO: AtomicBool = AtomicBool::new(false);

/// ANSI sequence to hide the Linux VT cursor and clear the visible screen before/after DRM handoff.
const CLEAR_VT_SEQ: &[u8] = b"\x1b[?25l\x1b[2J\x1b[H";

/// True when `--quiet` / `NEODESK_SILENT_SESSION=1` silenced VT stdio.
#[must_use]
pub fn is_quiet_stdio() -> bool {
    QUIET_STDIO.load(Ordering::Relaxed)
}

/// Clear the controlling virtual terminal and hide its blinking cursor when attached to a real TTY,
/// ensuring zero text or cursor flash between Plymouth, greeter, and desktop session handoffs.
pub fn silence_vt_console() {
    use std::io::{IsTerminal as _, Write as _};

    if std::io::stdout().is_terminal() {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(CLEAR_VT_SEQ);
        let _ = out.flush();
    } else if std::io::stdin().is_terminal()
        && let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty")
    {
        let _ = tty.write_all(CLEAR_VT_SEQ);
        let _ = tty.flush();
    }
}

/// Silence diagnostic stdout/stderr output onto VT1 (redirecting to `$XDG_STATE_HOME/neodesk/comp.log`
/// or `/dev/null`) so login-to-desktop handoff shows zero terminal text or commands.
pub fn enable_quiet_stdio() {
    QUIET_STDIO.store(true, Ordering::Relaxed);
    silence_vt_console();
    let target = neodesk_core::paths::resolve()
        .ok()
        .and_then(|dirs| {
            let state_dir = dirs.state_dir();
            std::fs::create_dir_all(&state_dir).ok()?;
            std::fs::OpenOptions::new().create(true).append(true).open(state_dir.join("comp.log")).ok()
        })
        .or_else(|| std::fs::OpenOptions::new().write(true).open("/dev/null").ok());
    if let Some(file) = target {
        let _ = nix::unistd::dup2_stdout(&file);
        let _ = nix::unistd::dup2_stderr(&file);
    }
}

/// Write one diagnostic line to stderr (suppressed when `--quiet` is active without a redirected log file).
pub(crate) fn log_line(msg: &str) {
    if !QUIET_STDIO.load(Ordering::Relaxed) {
        let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("neodesk-comp: {msg}\n").as_bytes());
    }
}

/// A line for the journal, in a quiet session too: something the user would miss does not work.
pub(crate) fn problem_line(msg: &str) {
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
    /// Suppress VT1 stdout/stderr output (for silent boot/login handoff).
    pub quiet: bool,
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
            quiet: false,
            extra_outputs: Vec::new(),
        }
    }
}
