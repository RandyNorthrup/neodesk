// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Layer surfaces (wlr-layer-shell, through gtk4-layer-shell): the dock, the overlays and the wallpaper are not
//! windows but layers of the screen.
//!
//! gtk4-layer-shell has to be loaded before libwayland-client; this program links it directly, so the dynamic
//! loader places it ahead of libwayland-client (which only GTK itself pulls in) and no `LD_PRELOAD` re-exec is
//! needed as it was for the Python interpreter.

use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// The background of a surface that only catches clicks (a click outside a flyout or the open dock closes it). A
/// fully transparent GTK window gives the compositor nothing to show: Hyprland never maps it, and the click falls
/// through to whatever is underneath. One step of alpha (1/255) is invisible and makes it a surface.
pub const CATCHER_BACKGROUND: &str = "rgba(0, 0, 0, 0.004)";

/// Every edge.
pub const ALL_EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

/// Whether the compositor implements wlr-layer-shell.
#[must_use]
pub fn is_supported() -> bool {
    gtk4_layer_shell::is_supported()
}

/// Turn `window` (not yet realized) into a layer surface. An overlay that takes the keyboard gets a close request when
/// the compositor closes it (`Alt+F4`): it must hide then and keep its window.
pub fn init(window: &gtk::Window, namespace: &str, layer: Layer, keyboard: KeyboardMode) {
    window.init_layer_shell();
    window.set_namespace(Some(namespace));
    window.set_layer(layer);
    window.set_keyboard_mode(keyboard);
    window.set_respect_close(layer == Layer::Overlay && keyboard != KeyboardMode::None);
}

/// For a `window` that takes the keyboard only at times: `hide` runs when the compositor closes it meanwhile, and the
/// window itself stays.
pub fn on_close(window: &gtk::Window, hide: impl Fn() + 'static) {
    window.set_respect_close(true);
    window.connect_close_request(move |_| {
        hide();
        glib::Propagation::Stop
    });
}

/// Anchor `window` to `edges` (all others unanchored) with `margins` in logical pixels.
pub fn anchor(window: &gtk::Window, edges: &[Edge], margins: &[(Edge, i32)]) {
    for edge in ALL_EDGES {
        window.set_anchor(edge, edges.contains(&edge));
        window.set_margin(edge, margins.iter().find(|(e, _)| *e == edge).map_or(0, |(_, m)| *m));
    }
}

/// Ignore other surfaces' reserved zones (the bar) and cover the whole output.
pub fn cover_others(window: &gtk::Window) {
    window.set_exclusive_zone(-1);
}

/// Stop covering others: the surface keeps to the space the other surfaces leave (the resting dock).
pub fn respect_others(window: &gtk::Window) {
    window.set_exclusive_zone(0);
}

/// Change whether `window` takes keyboard focus.
pub fn set_keyboard(window: &gtk::Window, keyboard: KeyboardMode) {
    window.set_keyboard_mode(keyboard);
}

/// Move a layer surface to another layer (e.g. above a full-screen click catcher).
pub fn set_layer(window: &gtk::Window, layer: Layer) {
    window.set_layer(layer);
}

/// Put `window` on `monitor` (None lets the compositor choose).
pub fn set_monitor(window: &gtk::Window, monitor: Option<&gtk::gdk::Monitor>) {
    window.set_monitor(monitor);
}

/// The connected monitor called `connector` (e.g. eDP-1), or None.
#[must_use]
pub fn monitor_named(connector: &str) -> Option<gtk::gdk::Monitor> {
    if connector.is_empty() {
        return None;
    }
    let display = gtk::gdk::Display::default()?;
    let monitors = display.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .find(|m| m.connector().as_deref() == Some(connector))
}

/// Query the compositor's primary monitor connector name (falling back to built-in `eDP-*`, focused, or first enabled),
/// so persistent surfaces like the Dock always anchor deterministically to the primary display when `[dock].monitor` is empty.
#[must_use]
pub fn primary_connector() -> Option<String> {
    use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, Request};

    let comp = NeoDeskComp::from_env()?;
    let Ok(Reply::Monitors { monitors }) = comp.send(&Request::Monitors) else {
        return None;
    };
    let enabled: Vec<_> = monitors.into_iter().filter(|m| m.enabled).collect();
    enabled
        .iter()
        .find(|m| m.primary)
        .or_else(|| enabled.iter().find(|m| m.name.starts_with("eDP")))
        .or_else(|| enabled.iter().find(|m| m.focused))
        .or_else(|| enabled.first())
        .map(|m| m.name.clone())
}

/// Snapshot of the compositor's currently focused monitor and active workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveTarget {
    /// Focused monitor connector name (e.g. `"eDP-1"`, `"DVI-I-1"`), if known.
    pub monitor: Option<String>,
    /// Active workspace name (e.g. `"1"`), if known.
    pub workspace: Option<String>,
}

/// Query the currently focused monitor connector and active workspace from `neodesk-comp`.
///
/// Uses non-blocking local IPC (~60 µs) and gracefully returns [`ActiveTarget::default()`] when
/// running headless or outside `neodesk-comp`.
#[must_use]
pub fn active_target() -> ActiveTarget {
    use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, Request};

    let Some(comp) = NeoDeskComp::from_env() else {
        return ActiveTarget::default();
    };
    let monitor = match comp.send(&Request::Monitors) {
        Ok(Reply::Monitors { monitors }) => monitors.into_iter().find(|m| m.focused).map(|m| m.name),
        _ => None,
    };
    let workspace = match comp.send(&Request::Ping) {
        Ok(Reply::Pong { active_workspace, .. }) if !active_workspace.is_empty() => Some(active_workspace),
        _ => None,
    };
    ActiveTarget { monitor, workspace }
}

/// Returns `true` when an already-visible overlay was opened on a different monitor or workspace than `now`,
/// meaning invoking it again should relocate and focus the single resident instance onto `now` instead of closing it.
#[must_use]
pub fn should_relocate(shown_on: Option<&ActiveTarget>, now: &ActiveTarget) -> bool {
    let Some(prev) = shown_on else {
        return false;
    };
    (now.monitor.is_some() && prev.monitor != now.monitor)
        || (now.workspace.is_some() && prev.workspace != now.workspace)
}

/// Place a layer-shell overlay `window` on the currently active monitor and workspace.
///
/// If `window` is already visible on a different monitor or workspace, it is briefly hidden before re-binding
/// `set_monitor` so `gtk4-layer-shell` re-anchors the single resident instance cleanly onto the active `wl_output`
/// without spawning a second window.
pub fn place_on_active_target(window: &gtk::Window, previous: &mut Option<ActiveTarget>) -> ActiveTarget {
    let target = active_target();
    if window.is_visible() && should_relocate(previous.as_ref(), &target) {
        window.set_visible(false);
    }
    if let Some(ref connector) = target.monitor
        && let Some(mon) = monitor_named(connector)
    {
        set_monitor(window, Some(&mon));
    }
    *previous = Some(target.clone());
    target
}

#[cfg(test)]
mod tests {
    use super::{ActiveTarget, should_relocate};

    #[test]
    fn relocate_triggers_when_monitor_or_workspace_differs() {
        let edp_ws1 = ActiveTarget { monitor: Some("eDP-1".into()), workspace: Some("1".into()) };
        let edp_ws2 = ActiveTarget { monitor: Some("eDP-1".into()), workspace: Some("2".into()) };
        let dvi_ws1 = ActiveTarget { monitor: Some("DVI-I-1".into()), workspace: Some("1".into()) };
        let unknown = ActiveTarget::default();

        assert!(!should_relocate(None, &edp_ws1));
        assert!(!should_relocate(Some(&edp_ws1), &edp_ws1));
        assert!(should_relocate(Some(&edp_ws1), &edp_ws2));
        assert!(should_relocate(Some(&edp_ws1), &dvi_ws1));
        assert!(!should_relocate(Some(&edp_ws1), &unknown));
    }
}
