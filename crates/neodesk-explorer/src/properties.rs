// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/Properties/MainPropertiesPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Properties/MainPropertiesPage.xaml.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Properties/MainPropertiesViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Helpers/FilePropertiesHelpers.cs (MIT)

//! The Properties window (PROP-01), Files' `MainPropertiesPage`: a window of its own ("Properties", opened at 800 by
//! 500 and never smaller than 460 by 550) with a 36 px title row (Back and the caption), the list of its pages (a
//! `SidebarView` of 200, icons alone below a width of 600), the page shown on a card, and Save and Cancel below it.
//! Save applies the page shown and closes the window; Cancel and Escape close it.
//!
//! Files' page list (`PropertiesNavigationItemsFactory`) also has Security (PROP-11), Hashes (PROP-14), Details
//! (PROP-10), Customization (PROP-12), Shortcut (PROP-08) and Library (PROP-09), all optional rows of later phases;
//! Compatibility and Signatures have no meaning here (PROP-13, PROP-15). Only General is built, so it is the only
//! page listed, and Back (enabled once the page frame can go back to a page shown before) stays disabled.

use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use neodesk_explorer_core::drives::DriveInfo;
use neodesk_explorer_core::item::Item;

use crate::general_page::{self, Page};
use crate::icons;
use crate::mica::Mica;
use crate::services::{Change, Palette, Services};
use crate::strings;

/// `FilePropertiesHelpers.OpenPropertiesWindow`: the window's least size and the size it opens at.
const MIN_WIDTH: i32 = 460;
const MIN_HEIGHT: i32 = 550;
const OPEN_WIDTH: i32 = 800;
const OPEN_HEIGHT: i32 = 500;
/// The page list's `OpenPaneLength`.
const PANE_WIDTH: i32 = 200;
/// Save's and Cancel's `Width`.
const BUTTON_WIDTH: i32 = 96;
/// `CreateNavigationItem`'s `ThemedIcon`s: 16 by 16.
const NAV_ICON: i32 = 16;
/// The page shown is marked so in the list (`SidebarItem`'s selected state).
const CURRENT: &str = "explorer-current";

/// A page of the list: its name and its `ThemedIcon` (`App.ThemedIcons.Properties.*`).
struct PageEntry {
    title: &'static str,
    icon: &'static str,
}

/// The pages this port has, in Files' order.
const PAGES: [PageEntry; 1] = [PageEntry { title: strings::GENERAL, icon: "Properties.General" }];

/// Properties of `items` (one or more), over `parent`.
pub fn show_items(parent: &gtk::Window, services: &Rc<Services>, items: &[Rc<Item>]) {
    if items.is_empty() {
        return;
    }
    let window = window(parent, services);
    let page = general_page::for_items(parent, services, items, &window);
    fill(&window, page);
}

/// Properties of `drive` (PROP-04), over `parent`.
pub fn show_drive(parent: &gtk::Window, services: &Rc<Services>, drive: &DriveInfo) {
    let window = window(parent, services);
    let page = general_page::for_drive(parent, services, drive, &window);
    fill(&window, page);
}

/// The window, in File Explorer's palette and backdrop (`AppSystemBackdrop(isSecondaryWindow: true)`), following
/// them while it is open.
fn window(parent: &gtk::Window, services: &Rc<Services>) -> gtk::Window {
    let window = gtk::Window::builder()
        .transient_for(parent)
        .title(strings::PROPERTIES)
        .default_width(OPEN_WIDTH)
        .default_height(OPEN_HEIGHT)
        .build();
    window.add_css_class("explorer");
    window.add_css_class("explorer-properties-window");
    window.add_css_class(services.palette.get().class());
    // GTK draws the frame; the window draws its own title row (`ExtendsContentIntoTitleBar`)
    let no_titlebar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    no_titlebar.set_visible(false);
    window.set_titlebar(Some(&no_titlebar));
    let mica = Mica::new(services, true);
    mica.follow(&window);
    let (weak, shared) = (window.downgrade(), Rc::downgrade(services));
    let backdrop = Rc::clone(&mica);
    services.listen(move |change| {
        let (Some(window), Some(services)) = (weak.upgrade(), shared.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        match change {
            Change::Theme => {
                for palette in [Palette::Dark, Palette::Light] {
                    window.remove_css_class(palette.class());
                }
                window.add_css_class(services.palette.get().class());
            }
            Change::Options => backdrop.options_changed(),
            Change::Look => backdrop.look_changed(),
            _ => {}
        }
        glib::ControlFlow::Continue
    });
    window.set_child(Some(&gtk::Overlay::builder().child(&mica.widget).build()));
    let escape = gtk::EventControllerKey::new();
    escape.connect_key_pressed(|controller, key, _, _| {
        // Page_KeyDown: Escape closes the window
        if key == gtk::gdk::Key::Escape
            && let Some(window) = controller.widget().and_downcast::<gtk::Window>()
        {
            window.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(escape);
    window
}

/// The title row: Back and the caption, with the window's close button (its minimise and maximise are off:
/// `IsMinimizable`, `IsMaximizable`).
fn title_row() -> gtk::WindowHandle {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("explorer-properties-titlebar");
    let back = crate::chrome::icon_button("NavBack", strings::BACK, None);
    back.add_css_class("explorer-properties-back");
    back.set_sensitive(false); // the frame has no page to go back to: General is the only one
    let caption = gtk::Label::new(Some(strings::PROPERTIES));
    caption.add_css_class("explorer-properties-caption");
    caption.set_xalign(0.0);
    caption.set_hexpand(true);
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let close = crate::chrome::icon_button("caption.close", strings::CLOSE_WINDOW, Some("window.close"));
    close.add_css_class("explorer-caption");
    close.add_css_class("explorer-caption-close");
    close.set_valign(gtk::Align::Start);
    row.append(&back);
    row.append(&caption);
    row.append(&close);
    gtk::WindowHandle::builder().child(&row).build()
}

/// The page list (`PropertiesSidebar`): each page's icon and name, the page shown marked and its icon filled.
fn page_list() -> (gtk::Box, gtk::ListBox) {
    let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
    pane.add_css_class("explorer-sidebar-pane");
    pane.add_css_class("explorer-properties-pane");
    let list = gtk::ListBox::new();
    list.add_css_class("explorer-sidebar");
    list.set_selection_mode(gtk::SelectionMode::Single); // the page shown is the list's selected item
    list.update_property(&[gtk::accessible::Property::Label(strings::PROPERTIES)]);
    for (index, page) in PAGES.iter().enumerate() {
        let shown = index == 0; // `SelectedNavigationItem`: General
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.add_css_class("explorer-sidebar-item");
        let icon = if shown { icons::filled(page.icon) } else { icons::name(page.icon) };
        let image = gtk::Image::from_icon_name(&icon);
        image.set_pixel_size(NAV_ICON);
        let label = gtk::Label::new(Some(page.title));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End); // the compact list is narrower than its text
        content.append(&image);
        content.append(&label);
        let row = gtk::ListBoxRow::builder().child(&content).build();
        row.update_property(&[gtk::accessible::Property::Label(page.title)]);
        row.set_tooltip_text(Some(page.title));
        list.append(&row);
        if shown {
            row.add_css_class(CURRENT);
            list.select_row(Some(&row));
        }
    }
    pane.append(&list);
    (pane, list)
}

/// Show `page` in `window`: the title row, the page list beside the card holding the page, and Save and Cancel.
fn fill(window: &gtk::Window, page: Page) {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_size_request(MIN_WIDTH, MIN_HEIGHT);
    root.append(&title_row());
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.set_layout_manager(Some(crate::card_layout::PageLayout::with_pane(PANE_WIDTH)));
    body.set_vexpand(true);
    let (pages, list) = page_list();
    body.append(&pages);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("explorer-properties-content");
    card.append(&page.widget);
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    footer.add_css_class("explorer-properties-footer");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    buttons.add_css_class("explorer-properties-buttons");
    buttons.set_halign(gtk::Align::End);
    buttons.set_hexpand(true);
    buttons.set_valign(gtk::Align::Center);
    let save = gtk::Button::with_label(strings::SAVE);
    save.add_css_class("suggested-action");
    let cancel = gtk::Button::with_label(strings::CANCEL);
    for button in [&save, &cancel] {
        button.set_size_request(BUTTON_WIDTH, -1);
    }
    buttons.append(&save);
    buttons.append(&cancel);
    footer.append(&buttons);
    card.append(&footer);
    body.append(&card);
    let sized = gtk::Overlay::builder().child(&body).vexpand(true).build();
    crate::card_layout::follow_compact(&sized, move |compact| {
        // the compact list shows the icons alone
        let rows = std::iter::successors(list.first_child(), gtk::Widget::next_sibling);
        for label in rows.filter_map(|row| row.first_child().and_then(|content| content.last_child())) {
            label.set_visible(!compact);
        }
    });
    root.append(&sized);
    if let Some(overlay) = window.child().and_downcast::<gtk::Overlay>() {
        overlay.add_overlay(&root);
        overlay.set_measure_overlay(&root, true); // the window's least size is the page's
    }
    let closing = window.downgrade();
    save.connect_clicked(move |_| {
        // SaveChangedPropertiesCommand: the page shown applies its changes, then the window closes
        (page.save)();
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    let closing = window.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    window.present();
}
