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

/// Turn `window` (not yet realized) into a layer surface.
pub fn init(window: &gtk::Window, namespace: &str, layer: Layer, keyboard: KeyboardMode) {
    window.init_layer_shell();
    window.set_namespace(Some(namespace));
    window.set_layer(layer);
    window.set_keyboard_mode(keyboard);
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
