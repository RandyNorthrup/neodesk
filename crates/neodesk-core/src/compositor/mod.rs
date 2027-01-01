// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What NeoDesk needs from a compositor, independent of which one runs. Only this module knows Hyprland
//! ([`hyprland`], [`hyprland_settings`]).

use std::fmt;

use serde::{Deserialize, Serialize};

pub mod hyprland;
pub mod hyprland_settings;
pub mod monitors;
pub mod neodesk;

pub use monitors::{MonitorConfig, PrimaryCandidate, choose_primary_monitor, is_builtin_connector};

/// The compositor is not running, refused a request or answered something unexpected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositorError(pub String);

impl fmt::Display for CompositorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CompositorError {}

/// A video mode.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Mode {
    /// Width in pixels.
    pub width: i64,
    /// Height in pixels.
    pub height: i64,
    /// Refresh rate in hertz.
    pub refresh_hz: f64,
}

/// One output as the compositor reports it.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent orthogonal monitor flags reported by the compositor
pub struct Monitor {
    /// Its connector name (`eDP-1`).
    pub name: String,
    /// Make and model.
    pub description: String,
    /// The current mode.
    pub mode: Mode,
    /// Every mode it offers.
    pub available_modes: Vec<Mode>,
    /// Position in the layout.
    pub x: i64,
    /// Position in the layout.
    pub y: i64,
    /// Scale factor.
    pub scale: f64,
    /// 0-7, the `wl_output` transform.
    pub transform: i64,
    /// Whether it has keyboard focus.
    pub focused: bool,
    /// Whether it is on.
    pub enabled: bool,
    /// Variable refresh rate.
    pub vrr: bool,
    /// The output it mirrors, if any.
    pub mirror_of: Option<String>,
    /// Whether this monitor is the primary (main) display for lock screen, login screen and main controls.
    pub primary: bool,
}

impl Monitor {
    /// Size in logical pixels (after scale and rotation), rounded half to even as Python rounds.
    #[must_use]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // pixel sizes are far inside f64's range
    pub fn logical_size(&self) -> (i64, i64) {
        let width = (self.mode.width as f64 / self.scale).round_ties_even() as i64;
        let height = (self.mode.height as f64 / self.scale).round_ties_even() as i64;
        if self.transform % 2 == 0 { (width, height) } else { (height, width) }
    }
}

/// One open window as the compositor reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// The compositor's handle for focusing it.
    pub address: String,
    /// Its ext-foreign-toplevel identifier (`grim -T` captures it), "" when unknown.
    pub stable_id: String,
    /// Its current app id / class.
    pub wm_class: String,
    /// The class it had when it opened.
    pub initial_class: String,
    /// Its title.
    pub title: String,
    /// The workspace's name (`special:<name>` for a scratchpad).
    pub workspace: String,
    /// Whether a modal dialog on the screen has to be answered before this window can be used.
    pub blocked: bool,
}

/// The hidden workspace a minimised window waits on (Hyprland has no minimise: NeoDesk emulates it). The dock shows
/// and restores the windows on it, the switcher leaves them out, and File Explorer minimises its windows onto it.
pub const MINIMISED_WORKSPACE: &str = "special:minimized";

/// Whether `window` is minimised (on [`MINIMISED_WORKSPACE`]).
#[must_use]
pub fn is_minimised(window: &Window) -> bool {
    window.workspace == MINIMISED_WORKSPACE
}

/// Whether `window` is kept out of sight on a special workspace (a hidden scratchpad workspace) rather than
/// minimised: such a window is shown as open nowhere, neither in the dock nor the switcher.
#[must_use]
pub fn is_hidden_away(window: &Window) -> bool {
    window.workspace.starts_with("special:") && !is_minimised(window)
}

/// Whether switching windows (`Alt+Tab`) goes to `window`: not to one that is minimised, which waits in the dock, or
/// hidden away, and as on Windows not to one that a dialog blocks. The dialog stands for both.
#[must_use]
pub fn is_switched_to(window: &Window) -> bool {
    !is_minimised(window) && !is_hidden_away(window) && !window.blocked
}

/// Compositor operations used by the dock, overlays and Settings.
pub trait Backend {
    /// Every output, enabled or not.
    ///
    /// # Errors
    /// The compositor did not answer, or answered something unexpected.
    fn monitors(&self) -> Result<Vec<Monitor>, CompositorError>;

    /// End the graphical session (the compositor quits).
    ///
    /// # Errors
    /// The compositor refused.
    fn exit_session(&self) -> Result<(), CompositorError>;

    /// Every mapped window on a workspace, most recently focused first.
    ///
    /// # Errors
    /// The compositor did not answer, or answered something unexpected.
    fn windows(&self) -> Result<Vec<Window>, CompositorError>;

    /// Give `window` the keyboard (showing its workspace).
    ///
    /// # Errors
    /// Not a window the compositor knows, or it refused.
    fn focus_window(&self, window: &Window) -> Result<(), CompositorError>;

    /// Swap the currently active window directly with `window` (exchanging tiled cells on the same workspace,
    /// or exchanging workspaces/slots across workspaces and monitors) and focus `window`.
    ///
    /// # Errors
    /// Not a window the compositor knows, or it refused.
    fn swap_window(&self, window: &Window) -> Result<(), CompositorError> {
        self.focus_window(window)
    }

    /// Minimise `window` onto [`MINIMISED_WORKSPACE`] (one already minimised stays so).
    ///
    /// # Errors
    /// Not a window the compositor knows, or it refused.
    fn minimise_window(&self, window: &Window) -> Result<(), CompositorError>;

    /// Bring `window` to the user with the keyboard: a minimised one comes back onto the active workspace.
    ///
    /// # Errors
    /// Not a window the compositor knows, or it refused.
    fn restore_window(&self, window: &Window) -> Result<(), CompositorError>;

    /// Ask the compositor to close `window`.
    ///
    /// # Errors
    /// Not a window the compositor knows, or it refused.
    fn close_window(&self, window: &Window) -> Result<(), CompositorError>;

    /// Focus workspace `workspace` (e.g. `"1"`, `"2"`, or a named workspace).
    ///
    /// # Errors
    /// The compositor refused or does not support workspace switching.
    fn switch_workspace(&self, _workspace: &str) -> Result<(), CompositorError> {
        Err(CompositorError("workspace switching is not supported".to_owned()))
    }

    /// Switch `monitor` (or the currently focused monitor when `None`) to `workspace`, swapping with another
    /// monitor if that workspace is currently shown there.
    ///
    /// # Errors
    /// The compositor refused or does not support workspace switching.
    fn switch_workspace_on(&self, workspace: &str, _monitor: Option<&str>) -> Result<(), CompositorError> {
        self.switch_workspace(workspace)
    }

    /// Move `window` silently onto `workspace` without following focus.
    ///
    /// # Errors
    /// The compositor refused or does not support moving windows across workspaces.
    fn move_window_to_workspace(&self, _window: &Window, _workspace: &str) -> Result<(), CompositorError> {
        Err(CompositorError("moving windows across workspaces is not supported".to_owned()))
    }

    /// Whether this backend applies monitor configuration directly through [`Self::configure_monitor`].
    fn supports_configure_monitor(&self) -> bool {
        false
    }

    /// Apply a display configuration (mode, scale, position, rotation, VRR, enabled, mirroring) to one monitor.
    ///
    /// # Errors
    /// The monitor is unknown, a requested value is invalid or unsupported, or the compositor refused.
    fn configure_monitor(&self, _config: &MonitorConfig) -> Result<(), CompositorError> {
        Err(CompositorError("configuring monitors is not supported".to_owned()))
    }

    /// The output with keyboard focus (the first enabled one if none reports focus).
    ///
    /// # Errors
    /// No enabled output, or the monitors could not be read.
    fn focused_monitor(&self) -> Result<Monitor, CompositorError> {
        let enabled: Vec<Monitor> = self.monitors()?.into_iter().filter(|m| m.enabled).collect();
        let focused = enabled.iter().find(|m| m.focused).or_else(|| enabled.first());
        focused.cloned().ok_or_else(|| CompositorError("the compositor reports no enabled output".to_owned()))
    }
}

/// The `[compositor] backend` the config file asks for (`auto` when unreadable).
fn configured_backend() -> String {
    crate::paths::resolve()
        .ok()
        .and_then(|dirs| crate::config::load(&dirs.config_file()).ok())
        .map_or_else(|| "auto".to_owned(), |cfg| cfg.compositor.backend)
}

/// Select the active compositor backend for this session. `auto` (the default) uses native
/// [`neodesk::NeoDeskComp`] when its socket is live, falling back to [`hyprland::Hyprland`] for legacy
/// Hyprland sessions; `native` and `hyprland` force that backend, and a forced native session whose
/// socket is not live yet still names the default socket so requests fail loudly instead of silently
/// driving the wrong compositor.
#[must_use]
pub fn active_backend() -> Box<dyn Backend> {
    let configured = configured_backend();
    let native = neodesk::NeoDeskComp::from_env();
    if configured == "hyprland" {
        return Box::new(hyprland::Hyprland::default());
    }
    if let Some(comp) = native {
        return Box::new(comp);
    }
    if configured == "native"
        && let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
    {
        return Box::new(neodesk::NeoDeskComp::new(std::path::PathBuf::from(runtime).join(neodesk::SOCKET_NAME)));
    }
    Box::new(hyprland::Hyprland::default())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    struct StubBackend {
        monitors: Result<Vec<Monitor>, CompositorError>,
        focused: RefCell<Vec<String>>,
    }

    impl Backend for StubBackend {
        fn monitors(&self) -> Result<Vec<Monitor>, CompositorError> {
            self.monitors.clone()
        }

        fn exit_session(&self) -> Result<(), CompositorError> {
            Ok(())
        }

        fn windows(&self) -> Result<Vec<Window>, CompositorError> {
            Ok(Vec::new())
        }

        fn focus_window(&self, window: &Window) -> Result<(), CompositorError> {
            self.focused.borrow_mut().push(window.address.clone());
            Ok(())
        }

        fn minimise_window(&self, _window: &Window) -> Result<(), CompositorError> {
            Ok(())
        }

        fn restore_window(&self, _window: &Window) -> Result<(), CompositorError> {
            Ok(())
        }

        fn close_window(&self, _window: &Window) -> Result<(), CompositorError> {
            Ok(())
        }
    }

    fn sample_monitor(name: &str, enabled: bool, focused: bool, transform: i64, scale: f64) -> Monitor {
        Monitor {
            name: name.to_owned(),
            description: "Test Monitor".to_owned(),
            mode: Mode { width: 2560, height: 1600, refresh_hz: 60.0 },
            available_modes: vec![Mode { width: 2560, height: 1600, refresh_hz: 60.0 }],
            x: 0,
            y: 0,
            scale,
            transform,
            focused,
            enabled,
            vrr: false,
            mirror_of: None,
            primary: focused,
        }
    }

    fn sample_window(workspace: &str) -> Window {
        Window {
            address: "0x1234".to_owned(),
            stable_id: "win-1".to_owned(),
            wm_class: "org.neodesk.Test".to_owned(),
            initial_class: "org.neodesk.Test".to_owned(),
            title: "Test".to_owned(),
            workspace: workspace.to_owned(),
            blocked: false,
        }
    }

    #[test]
    fn error_display_monitor_logical_size_and_window_predicates() {
        let err = CompositorError("no compositor".to_owned());
        assert_eq!(err.to_string(), "no compositor");

        let landscape = sample_monitor("eDP-1", true, true, 0, 2.0);
        assert_eq!(landscape.logical_size(), (1280, 800));
        let portrait = sample_monitor("eDP-1", true, true, 1, 2.0);
        assert_eq!(portrait.logical_size(), (800, 1280));

        assert!(is_minimised(&sample_window(MINIMISED_WORKSPACE)));
        assert!(!is_hidden_away(&sample_window(MINIMISED_WORKSPACE)));
        assert!(is_hidden_away(&sample_window("special:scratch")));
        assert!(!is_hidden_away(&sample_window("1")));

        assert!(is_switched_to(&sample_window("1")));
        assert!(!is_switched_to(&sample_window(MINIMISED_WORKSPACE)));
        assert!(!is_switched_to(&sample_window("special:scratch")));
        assert!(!is_switched_to(&Window { blocked: true, ..sample_window("1") }));
    }

    #[test]
    fn backend_default_methods_and_focused_monitor_selection() {
        let win = sample_window("1");
        let stub = StubBackend {
            monitors: Ok(vec![
                sample_monitor("DP-1", false, true, 0, 1.0),
                sample_monitor("eDP-1", true, false, 0, 2.0),
                sample_monitor("HDMI-A-1", true, true, 0, 1.0),
            ]),
            focused: RefCell::new(Vec::new()),
        };

        stub.swap_window(&win).unwrap();
        assert_eq!(*stub.focused.borrow(), vec!["0x1234"]);
        assert!(stub.switch_workspace("2").is_err());
        assert!(stub.switch_workspace_on("2", Some("eDP-1")).is_err());
        assert!(stub.move_window_to_workspace(&win, "2").is_err());
        assert!(!stub.supports_configure_monitor());
        assert!(
            stub.configure_monitor(&MonitorConfig {
                name: "eDP-1".into(),
                enabled: true,
                mode: None,
                position: None,
                scale: None,
                transform: None,
                vrr: None,
                mirror_of: None,
                primary: None,
            })
            .is_err()
        );
        assert_eq!(stub.focused_monitor().unwrap().name, "HDMI-A-1");

        let fallback = StubBackend {
            monitors: Ok(vec![sample_monitor("eDP-1", true, false, 0, 2.0)]),
            focused: RefCell::new(Vec::new()),
        };
        assert_eq!(fallback.focused_monitor().unwrap().name, "eDP-1");

        let none_enabled = StubBackend {
            monitors: Ok(vec![sample_monitor("eDP-1", false, false, 0, 2.0)]),
            focused: RefCell::new(Vec::new()),
        };
        assert!(none_enabled.focused_monitor().is_err());

        // Exercise active_backend() smoke path without mutating process env.
        let _backend = active_backend();
    }
}
