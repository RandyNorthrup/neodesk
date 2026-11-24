// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Home page (HOME-01, HOME-02, HOME-03, HOME-07, HOME-08), after Files' `HomePage.xaml` and its widgets: Quick
//! access (pinned folders as cards), Drives (each with its capacity bar, red above 90 %), and Favorites (pinned
//! files, as Windows 11's Home shows them). Each widget folds under its header.

use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;
use neodesk_explorer_core::address::Place;
use neodesk_explorer_core::drives;
use neodesk_explorer_core::size;

use crate::services::Services;
use crate::sidebar::{Entry, Host};
use crate::strings;
use crate::views;

const CARD_ICON: i32 = 48;
const FAVORITE_ICON: i32 = 24;
const CARDS_PER_LINE: u32 = 12;

/// The Home page.
pub struct HomePage {
    /// The scrolled page.
    pub widget: gtk::ScrolledWindow,
    content: gtk::Box,
}

fn section(title: &str, body: &impl IsA<gtk::Widget>) -> gtk::Expander {
    let label = gtk::Label::new(Some(title));
    label.add_css_class("explorer-home-header");
    let expander = gtk::Expander::builder().label_widget(&label).expanded(true).child(body).build();
    expander.add_css_class("explorer-home-widget");
    expander
}

fn card(icon: &gio::Icon, title: &str, subtitle: Option<&str>) -> gtk::Button {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-card");
    let image = gtk::Image::from_gicon(icon);
    image.set_pixel_size(CARD_ICON);
    let name = gtk::Label::new(Some(title));
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    body.append(&image);
    body.append(&name);
    if let Some(subtitle) = subtitle {
        let detail = gtk::Label::new(Some(subtitle));
        detail.add_css_class("explorer-card-detail");
        detail.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        body.append(&detail);
    }
    let button = gtk::Button::builder().child(&body).build();
    button.add_css_class("explorer-card-button");
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    button.set_tooltip_text(Some(subtitle.unwrap_or(title)));
    button
}

fn themed(names: &[&str]) -> gio::Icon {
    gio::ThemedIcon::from_names(names).upcast()
}

fn with_menu<H: Host>(button: &gtk::Button, entry: Entry, host: &Rc<H>) {
    let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
    let weak = Rc::downgrade(host);
    let target = button.downgrade();
    secondary.connect_pressed(move |gesture, _, x, y| {
        if let (Some(host), Some(target)) = (weak.upgrade(), target.upgrade()) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            host.entry_menu(&entry, target.upcast_ref(), x, y);
        }
    });
    button.add_controller(secondary);
}

impl HomePage {
    /// An empty page; [`Self::rebuild`] fills it.
    #[must_use]
    pub fn new() -> Self {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.add_css_class("explorer-home");
        let widget = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&content).build();
        widget.update_property(&[gtk::accessible::Property::Label(strings::HOME)]);
        Self { widget, content }
    }

    /// Fill it from the pins, drives and Favorites.
    pub fn rebuild<H: Host>(&self, services: &Rc<Services>, host: &Rc<H>) {
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        let quick = flow();
        for pin in services.pins.folders().unwrap_or_default() {
            let file = gio::File::for_uri(&pin.uri);
            let name = pin.label.clone().unwrap_or_else(|| {
                file.basename().map_or_else(|| pin.uri.clone(), |b| b.to_string_lossy().into_owned())
            });
            let button = card(&themed(&["folder"]), &name, Some(&file.parse_name()));
            let (weak, uri) = (Rc::downgrade(host), pin.uri.clone());
            button.connect_clicked(move |_| {
                if let Some(host) = weak.upgrade() {
                    host.open(Place::Folder(uri.clone()), false);
                }
            });
            with_menu(&button, Entry::Pinned(pin.uri.clone()), host);
            quick.append(&button);
        }
        self.content.append(&section(strings::QUICK_ACCESS, &quick));
        let drive_cards = flow();
        for (index, drive) in services.drives.borrow().iter().enumerate() {
            let mut names: Vec<&str> = drive.icon_names.iter().map(String::as_str).collect();
            names.push("drive-harddisk");
            let usage = drive.root.as_ref().and_then(|r| drives::usage(&gio::File::for_uri(r)));
            let free = usage.map(|u| {
                let text = |b: u64| size::size_string(i64::try_from(b).unwrap_or(i64::MAX), views::SIZE_UNIT);
                strings::with_texts(strings::FREE_OF, &[&text(u.free), &text(u.total)])
            });
            let button = card(&themed(&names), &drive.display_name(), free.as_deref());
            if let (Some(usage), Some(body)) = (usage, button.child().and_downcast::<gtk::Box>()) {
                let bar = gtk::LevelBar::for_interval(0.0, 1.0);
                #[allow(clippy::cast_precision_loss)] // a ratio
                bar.set_value((usage.total - usage.free) as f64 / usage.total as f64);
                bar.add_css_class(if usage.nearly_full { "explorer-drive-full" } else { "explorer-drive-bar" });
                bar.update_property(&[gtk::accessible::Property::Label(free.as_deref().unwrap_or_default())]);
                body.insert_child_after(&bar, body.last_child().and_then(|l| l.prev_sibling()).as_ref());
            }
            let weak = Rc::downgrade(host);
            button.connect_clicked(move |_| {
                if let Some(host) = weak.upgrade() {
                    host.mount_drive(index, false);
                }
            });
            with_menu(&button, Entry::Drive(index), host);
            drive_cards.append(&button);
        }
        self.content.append(&section(strings::DRIVES, &drive_cards));
        let favorites = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for uri in services.pins.favorites().unwrap_or_default() {
            let file = gio::File::for_uri(&uri);
            let name = file.basename().map_or_else(|| uri.clone(), |b| b.to_string_lossy().into_owned());
            let info = file.query_info("standard::icon", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok();
            let icon = info.and_then(|i| i.icon()).unwrap_or_else(|| themed(&["text-x-generic"]));
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            line.add_css_class("explorer-favorite");
            let image = gtk::Image::from_gicon(&icon);
            image.set_pixel_size(FAVORITE_ICON);
            let label = gtk::Label::new(Some(&name));
            label.set_xalign(0.0);
            let location = gtk::Label::new(file.parent().map(|p| p.parse_name().to_string()).as_deref());
            location.add_css_class("explorer-card-detail");
            location.set_hexpand(true);
            location.set_xalign(0.0);
            line.append(&image);
            line.append(&label);
            line.append(&location);
            let button = gtk::Button::builder().child(&line).build();
            button.add_css_class("explorer-favorite-button");
            button.update_property(&[gtk::accessible::Property::Label(&name)]);
            let (weak, target) = (Rc::downgrade(host), uri.clone());
            button.connect_clicked(move |_| {
                if let Some(host) = weak.upgrade() {
                    host.open_file(&target);
                }
            });
            with_menu(&button, Entry::Favorite(uri.clone()), host);
            favorites.append(&button);
        }
        if favorites.first_child().is_some() {
            self.content.append(&section(strings::FAVORITES, &favorites));
        }
    }
}

fn flow() -> gtk::FlowBox {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_max_children_per_line(CARDS_PER_LINE);
    flow.set_homogeneous(true);
    flow.add_css_class("explorer-cards");
    flow
}
