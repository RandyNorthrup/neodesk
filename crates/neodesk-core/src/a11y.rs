// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Shared GTK 4 accessibility helpers (`#315`).
//!
//! In GTK 4, `GtkDropDown` sets an internal `AccessibleRelation::LabelledBy` pointing at its
//! selected-value widget, and `LabelledBy` takes precedence over `AccessibleProperty::Label` when
//! computing a widget's accessible name. Binding `Relation::LabelledBy` to the field's label
//! exposes the field name on the `combo box` while screen readers (such as Orca) read the live
//! selected value from the combo box's child without repeating it.

use gtk::prelude::*;

/// Label `dropdown` with an existing accessible `label` widget (such as a row's visible
/// `GtkLabel`) via `Relation::LabelledBy` so screen readers announce the field name alongside
/// its selected value.
pub fn label_dropdown_with(dropdown: &gtk::DropDown, label: &impl IsA<gtk::Accessible>, description: Option<&str>) {
    let label_acc: &gtk::Accessible = label.as_ref();
    dropdown.update_relation(&[gtk::accessible::Relation::LabelledBy(&[label_acc])]);
    if let Some(description) = description.filter(|d| !d.is_empty()) {
        dropdown.update_property(&[gtk::accessible::Property::Description(description)]);
    }
}

/// Label `dropdown` with plain text `label` when no separate visible `GtkLabel` exists in the
/// layout (for example, compact header-bar or toolbar pickers). Keeps an unattached `GtkLabel`
/// alive for the lifetime of `dropdown` without reference cycles and wires `Relation::LabelledBy`
/// to it.
pub fn label_dropdown(dropdown: &gtk::DropDown, label: &str, description: Option<&str>) {
    let backing = gtk::Label::new(Some(label));
    label_dropdown_with(dropdown, &backing, description);
    // One-way ownership: `dropdown`'s signal handler keeps `backing` alive until `dropdown` is
    // finalized, and `backing` holds no reference back to `dropdown`.
    dropdown.connect_selected_notify(move |_| {
        let _ = &backing;
    });
}

/// Give `widget` the accessible name `label` (and optional `description`), automatically applying
/// [`label_dropdown`] when `widget` is a [`gtk::DropDown`].
pub fn name(widget: &impl IsA<gtk::Accessible>, label: &str, description: Option<&str>) {
    if let Some(dropdown) = widget.as_ref().dynamic_cast_ref::<gtk::DropDown>() {
        label_dropdown(dropdown, label, description);
        return;
    }
    widget.update_property(&[gtk::accessible::Property::Label(label)]);
    if let Some(description) = description.filter(|d| !d.is_empty()) {
        widget.update_property(&[gtk::accessible::Property::Description(description)]);
    }
}
