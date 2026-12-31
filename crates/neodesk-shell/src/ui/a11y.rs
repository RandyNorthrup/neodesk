// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Accessible names for widgets whose visible content is not text (icons, tiles, the orb).

use gtk::prelude::*;

/// Give `widget` the accessible name `label` (and a description, when there is one).
///
/// For [`gtk::DropDown`], binds `Relation::LabelledBy` to `label` so screen readers announce the
/// field name alongside the selected option without repeating the value (`#315`).
pub fn name(widget: &impl IsA<gtk::Accessible>, label: &str, description: Option<&str>) {
    neodesk_core::a11y::name(widget, label, description);
}

/// Bind `dropdown`'s accessible name to an existing visible `label` widget via `Relation::LabelledBy`
/// (`#315`).
pub fn dropdown_labelled_by(dropdown: &gtk::DropDown, label: &impl IsA<gtk::Accessible>, description: Option<&str>) {
    neodesk_core::a11y::label_dropdown_with(dropdown, label, description);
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
