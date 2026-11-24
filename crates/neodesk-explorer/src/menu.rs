// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's menus (Files' `MenuFlyout`s: CTX-01, CTX-02, TB-04, TB-06, NAV-01, NAV-04): a menu model drawn as
//! a popover of named items. GTK's own model menu gives its items no accessible name (GTK 4.24 exposes them as
//! nameless "menu item"s), so a screen reader could not say them (AC-FILES-1-10); here each item is a button with
//! the menu-item role and its label as its name, running the same window action. Sections are divided by
//! separators, submenus open beside their item, and an item's keys are shown at its end, as Windows shows them.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::icons;

/// The keys of a window action, for showing at a menu item's end ("Ctrl+C"), or None.
pub type Keys = fn(&str, Option<&glib::Variant>) -> Option<String>;

fn attribute(model: &gio::MenuModel, index: i32, name: &str) -> Option<glib::Variant> {
    model.item_attribute_value(index, name, None)
}

fn item(label: &str, action: Option<&str>, target: Option<&glib::Variant>, keys: Option<String>) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    content.append(&text);
    if let Some(keys) = keys {
        let shown = gtk::Label::new(Some(&keys));
        shown.add_css_class("explorer-menu-keys");
        content.append(&shown);
    }
    let button = gtk::Button::builder().child(&content).accessible_role(gtk::AccessibleRole::MenuItem).build();
    button.add_css_class("explorer-menu-item");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    if let Some(action) = action {
        button.set_action_name(Some(action));
        button.set_action_target_value(target);
    }
    button
}

fn fill(list: &gtk::Box, model: &gio::MenuModel, keys: Keys, root: &glib::WeakRef<gtk::Popover>) {
    for index in 0..model.n_items() {
        if let Some(section) = model.item_link(index, "section") {
            if list.first_child().is_some() {
                let line = gtk::Separator::new(gtk::Orientation::Horizontal);
                line.add_css_class("explorer-menu-separator");
                list.append(&line);
            }
            fill(list, &section, keys, root);
            continue;
        }
        let label = attribute(model, index, "label").and_then(|v| v.str().map(str::to_owned)).unwrap_or_default();
        if let Some(submenu) = model.item_link(index, "submenu") {
            let opener = item(&label, None, None, None);
            if let Some(content) = opener.child().and_downcast::<gtk::Box>() {
                content.append(&gtk::Image::from_icon_name(&icons::name("glyph.chevron")));
            }
            opener.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
            let inner = popover(&submenu, keys);
            inner.set_parent(&opener);
            let child = inner.downgrade();
            opener.connect_destroy(move |_| {
                if let Some(inner) = child.upgrade() {
                    inner.unparent(); // a popover is not a child GTK takes down with its parent
                }
            });
            inner.set_position(gtk::PositionType::Right);
            let shown = inner.downgrade();
            opener.connect_clicked(move |_| {
                if let Some(inner) = shown.upgrade() {
                    inner.popup();
                }
            });
            // choosing in the submenu closes the whole menu
            let outer = root.clone();
            inner.connect_closed(move |_| {
                if let Some(outer) = outer.upgrade() {
                    outer.popdown();
                }
            });
            list.append(&opener);
            continue;
        }
        let action = attribute(model, index, "action").and_then(|v| v.str().map(str::to_owned));
        let target = attribute(model, index, "target");
        let shown_keys = action.as_deref().and_then(|a| keys(a, target.as_ref()));
        let button = item(&label, action.as_deref(), target.as_ref(), shown_keys);
        let close = root.clone();
        button.connect_clicked(move |_| {
            if let Some(menu) = close.upgrade() {
                menu.popdown();
            }
        });
        list.append(&button);
    }
}

/// `model` as a popover of named items.
#[must_use]
pub fn popover(model: &impl IsA<gio::MenuModel>, keys: Keys) -> gtk::Popover {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("explorer-menu");
    list.set_accessible_role(gtk::AccessibleRole::Menu);
    let menu = gtk::Popover::builder().child(&list).has_arrow(false).build();
    menu.add_css_class("explorer-menu-popover");
    fill(&list, model.upcast_ref(), keys, &menu.downgrade());
    menu
}

/// Show `model` from `widget` (at a point of it, or below it); the menu goes when it closes.
pub fn popup(model: &impl IsA<gio::MenuModel>, keys: Keys, widget: &gtk::Widget, at: Option<(f64, f64)>) {
    let menu = popover(model, keys);
    menu.set_parent(widget);
    if let Some((x, y)) = at {
        #[allow(clippy::cast_possible_truncation)] // widget coordinates
        menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        menu.set_halign(gtk::Align::Start);
    }
    menu.connect_closed(|menu| {
        let menu = menu.clone();
        glib::idle_add_local_once(move || menu.unparent()); // after its action has run
    });
    menu.popup();
    if let Some(first) = menu.child().and_then(|c| c.first_child()) {
        first.grab_focus();
    }
}

/// No keys shown (menus whose items have none).
#[must_use]
pub fn no_keys(_: &str, _: Option<&glib::Variant>) -> Option<String> {
    None
}
