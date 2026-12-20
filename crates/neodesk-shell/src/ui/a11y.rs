// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Accessible names for widgets whose visible content is not text (icons, tiles, the orb).

use gtk::prelude::*;

/// Give `widget` the accessible name `label` (and a description, when there is one).
pub fn name(widget: &impl IsA<gtk::Accessible>, label: &str, description: Option<&str>) {
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
    if let Some(description) = description.filter(|d| !d.is_empty()) {
        widget.update_property(&[gtk::accessible::Property::Description(description)]);
    }
}

/// The CSS class that turns a widget's animations off (read by the stylesheet).
pub const REDUCED_MOTION_CLASS: &str = "reduced-motion";

/// Turn animations of `widget` and its children off, or on again.
pub fn reduced_motion(widget: &impl IsA<gtk::Widget>, enabled: bool) {
    if enabled {
        widget.add_css_class(REDUCED_MOTION_CLASS);
    } else {
        widget.remove_css_class(REDUCED_MOTION_CLASS);
    }
}

/// Whether GTK's own animation setting is off (the desktop-wide reduced-motion switch).
#[must_use]
pub fn system_prefers_reduced_motion() -> bool {
    gtk::Settings::default().is_some_and(|settings| !settings.is_gtk_enable_animations())
}
