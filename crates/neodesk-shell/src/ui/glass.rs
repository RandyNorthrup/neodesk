// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Small glass widgets shared by the dock, All applications and the prompt.

use std::rc::Rc;

use gtk::prelude::*;

use super::a11y;

/// An app tile's icon size.
pub const TILE_ICON_PX: i32 = 56;
/// Space between a sheet's heading and body, and between the body's rows.
pub const SHEET_SPACING: i32 = 14;
/// The icon of an app without one.
pub const FALLBACK_ICON: &str = "application-x-executable";

/// A glass sheet with a heading; returns (sheet, body) where callers add content to `body`.
#[must_use]
pub fn sheet(title: &str) -> (gtk::Box, gtk::Box) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, SHEET_SPACING);
    outer.add_css_class("neodesk-glass");
    outer.add_css_class("neodesk-sheet");
    let heading = gtk::Label::builder().label(title).xalign(0.0).build();
    heading.add_css_class("heading");
    outer.append(&heading);
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(SHEET_SPACING).vexpand(true).build();
    outer.append(&body);
    a11y::name(&outer, title, None);
    (outer, body)
}

/// An app tile: a large icon over its name; activates on click or Enter.
#[must_use]
pub fn tile(label: &str, icon: Option<&gio::Icon>, on_activate: impl Fn() + 'static) -> gtk::Button {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let image = icon.map_or_else(|| gtk::Image::from_icon_name(FALLBACK_ICON), gtk::Image::from_gicon);
    image.set_pixel_size(TILE_ICON_PX);
    column.append(&image);
    let text = gtk::Label::builder().label(label).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(14).build();
    column.append(&text);
    let button = gtk::Button::builder().child(&column).build();
    button.add_css_class("neodesk-tile");
    button.connect_clicked(move |_| on_activate());
    a11y::name(&button, label, None);
    button
}

/// A filter chip; selecting it calls `on_toggled`.
#[must_use]
pub fn chip(label: &str, active: bool, on_toggled: impl Fn() + 'static) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder().label(label).active(active).build();
    button.add_css_class("neodesk-chip");
    button.connect_toggled(move |_| on_toggled());
    button
}

/// One entry of a context menu.
#[derive(Clone)]
pub struct MenuItem {
    /// What it says.
    pub label: String,
    /// Its icon.
    pub icon_name: String,
    /// What choosing it does.
    pub activate: Rc<dyn Fn()>,
    /// Whether it can be chosen.
    pub enabled: bool,
}

impl MenuItem {
    /// An entry that can be chosen.
    pub fn new(label: &str, icon_name: &str, activate: impl Fn() + 'static) -> Self {
        Self { label: label.to_owned(), icon_name: icon_name.to_owned(), activate: Rc::new(activate), enabled: true }
    }

    /// The same entry, greyed out unless `enabled`.
    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// A glass popover menu titled `title` under `parent`; each item closes the menu when chosen.
#[must_use]
pub fn context_menu(parent: &impl IsA<gtk::Widget>, title: &str, items: &[MenuItem]) -> gtk::Popover {
    let popover = gtk::Popover::builder().has_arrow(false).build();
    popover.set_parent(parent);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.add_css_class("neodesk-glass");
    column.add_css_class("neodesk-menu");
    let heading = gtk::Label::builder().label(title).xalign(0.0).build();
    heading.add_css_class("accent-text");
    column.append(&heading);
    for item in items {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&gtk::Image::from_icon_name(&item.icon_name));
        row.append(&gtk::Label::builder().label(item.label.as_str()).xalign(0.0).build());
        let button = gtk::Button::builder().child(&row).sensitive(item.enabled).build();
        a11y::name(&button, &item.label, None);
        let action = Rc::clone(&item.activate);
        let menu = popover.downgrade();
        button.connect_clicked(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
            action();
        });
        column.append(&button);
    }
    popover.set_child(Some(&column));
    a11y::name(&popover, title, None);
    // The menu is made fresh each time it opens: it goes once it closes, so menus never pile up on the tile.
    popover.connect_closed(|menu| {
        let menu = menu.clone();
        glib::idle_add_local_once(move || menu.unparent());
    });
    popover
}
