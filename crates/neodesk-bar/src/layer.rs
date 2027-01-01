// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! gtk4-layer-shell for the bar's windows (`neodesk.ui.layer_shell`): layers, anchors, keyboard modes.

use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// The background of a surface that only catches clicks (a click outside a flyout closes it). A fully transparent
/// GTK window gives the compositor nothing to show: Hyprland never maps it, and the click falls through. One step of
/// alpha (1/255) is invisible and makes it a surface.
pub const CATCHER_BACKGROUND: &str = "rgba(0, 0, 0, 0.004)";

/// Every edge.
pub const ALL_EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

/// Turn `window` (not yet realized) into a layer surface.
pub fn init(window: &gtk4::Window, namespace: &str, layer: Layer, keyboard: KeyboardMode) {
    window.init_layer_shell();
    window.set_namespace(Some(namespace));
    window.set_layer(layer);
    window.set_keyboard_mode(keyboard);
    // The compositor closes a flyout that has the keyboard with Alt+F4: it gets that as a close request.
    window.set_respect_close(layer == Layer::Overlay && keyboard != KeyboardMode::None);
}

/// Anchor `window` to `edges` (all others unanchored) with margins in logical pixels (0 where none is given).
pub fn anchor(window: &gtk4::Window, edges: &[Edge], margins: &[(Edge, i32)]) {
    for edge in ALL_EDGES {
        window.set_anchor(edge, edges.contains(&edge));
        let margin = margins.iter().find(|(e, _)| *e == edge).map_or(0, |(_, m)| *m);
        window.set_margin(edge, margin);
    }
}

/// Keep windows out of this surface's strip (a bar): the compositor tiles them beside it.
pub fn reserve_space(window: &gtk4::Window) {
    window.auto_exclusive_zone_enable();
}

/// Cover the entire output, including over exclusive zones such as the bar (modal scrim overlays).
pub fn cover_everything(window: &gtk4::Window) {
    window.set_exclusive_zone(-1);
}

/// Put `window` on `monitor`.
pub fn set_monitor(window: &gtk4::Window, monitor: &gtk4::gdk::Monitor) {
    window.set_monitor(Some(monitor));
}

/// Change whether `window` takes keyboard focus.
pub fn set_keyboard(window: &gtk4::Window, keyboard: KeyboardMode) {
    window.set_keyboard_mode(keyboard);
}

/// Move a layer surface to another layer.
pub fn set_layer(window: &gtk4::Window, layer: Layer) {
    window.set_layer(layer);
}
