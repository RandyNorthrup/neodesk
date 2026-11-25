// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Properties window (PROP-01, PROP-02, PROP-03, PROP-04), after Files' `MainPropertiesPage.xaml` and
//! `GeneralPage.xaml`: for one or more items, their name, type, location, size, size on disk, what they contain,
//! their dates and the Read-only and Hidden attributes; for a drive, its used and free space, capacity and file
//! system. Sizes of folders are counted on a worker and grow as they are counted.

use std::rc::Rc;

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::dates::{self, Moment};
use neodesk_explorer_core::drives::{self, DriveInfo};
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::properties::{self, Totals};
use neodesk_explorer_core::size;

use crate::clock::Clock;
use crate::strings;
use crate::views::SIZE_UNIT;

const WIDTH: i32 = 420;
const ICON: i32 = 48;

fn long_size(bytes: u64) -> String {
    size::long_size_string(i64::try_from(bytes).unwrap_or(i64::MAX), SIZE_UNIT)
}

/// Show `value` in `shown`, named for a screen reader with what it is a value of.
fn set_value(shown: &gtk::Label, label: &str, value: &str) {
    shown.set_text(value);
    shown.update_property(&[gtk::accessible::Property::Label(&format!("{label} {value}"))]);
}

fn grid_row(grid: &gtk::Grid, row: i32, label: &str, value: &str) -> gtk::Label {
    let name = gtk::Label::new(Some(label));
    name.set_xalign(0.0);
    name.add_css_class("explorer-property-name");
    let shown = gtk::Label::new(Some(value));
    shown.set_xalign(0.0);
    shown.set_selectable(true);
    crate::views::wraps(&shown);
    shown.set_hexpand(true);
    shown.add_css_class("explorer-property-value");
    set_value(&shown, label, value);
    grid.attach(&name, 0, row, 1, 1);
    grid.attach(&shown, 1, row, 1, 1);
    shown
}

fn window_for(parent: &gtk::Window, title: &str) -> (gtk::Window, gtk::Box) {
    let window = gtk::Window::builder().transient_for(parent).title(title).default_width(WIDTH).build();
    window.add_css_class("explorer");
    window.add_css_class("explorer-dialog");
    for class in parent.css_classes() {
        if class.starts_with("fluent-") {
            window.add_css_class(&class);
        }
    }
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("explorer-dialog-content");
    let page = gtk::Label::new(Some(strings::GENERAL));
    page.add_css_class("explorer-dialog-title");
    page.set_xalign(0.0);
    content.add_css_class("explorer-properties-page");
    content.append(&page);
    let escape = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    escape.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape
            && let Some(window) = closing.upgrade()
        {
            window.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(escape);
    (window, content)
}

/// `content` in `window`, scrolled when it is taller than there is room for (a long location on a small screen), with
/// `buttons` always below it.
fn show_in(window: &gtk::Window, content: &gtk::Box, buttons: Option<&gtk::Box>) {
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .vexpand(true)
        .child(content)
        .build();
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(&scroller);
    if let Some(buttons) = buttons {
        page.append(buttons);
    }
    window.set_child(Some(&page));
}

/// A card of the page (Files' `GeneralPage.xaml`), at the end of `content`.
fn card(content: &gtk::Box) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("explorer-properties-card");
    content.append(&card);
    card
}

/// The dates of `item`, kept true while `window` shows them (Files' `GeneralPage.xaml.cs` says them again every second).
fn date_rows(window: &gtk::Window, grid: &gtk::Grid, item: &Item, next: &mut impl FnMut() -> i32) {
    let now = Moment::now();
    let clock = Clock::new();
    for (label, value) in
        [(strings::CREATED, item.created), (strings::MODIFIED, item.modified), (strings::ACCESSED, item.accessed)]
    {
        let Some(moment) = value.map(Moment::local) else { continue };
        let shown = grid_row(grid, next(), label, &dates::short_label(now, moment));
        clock.keep(&shown, move |shown, now| {
            let text = dates::short_label(now, moment);
            if shown.text() != text {
                set_value(shown, label, &text);
            }
            Some(moment)
        });
    }
    window.connect_map(move |_| clock.wake()); // it is kept with the window
}

/// Properties of `items` (one or more), over `parent`.
pub fn show_items(parent: &gtk::Window, items: &[Rc<Item>]) {
    let Some(first) = items.first() else { return };
    let title = if items.len() == 1 {
        format!("{} {}", first.name, strings::PROPERTIES)
    } else {
        strings::PROPERTIES.to_owned()
    };
    let (window, content) = window_for(parent, &title);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let icon = gtk::Image::from_gicon(&crate::views::icon_for(first));
    icon.set_pixel_size(ICON);
    let name = gtk::Entry::new();
    let folders = i64::try_from(items.iter().filter(|i| i.is_dir).count()).unwrap_or(i64::MAX);
    let files = i64::try_from(items.len()).unwrap_or(i64::MAX) - folders;
    name.set_text(&if items.len() == 1 {
        first.name.clone()
    } else {
        strings::format(strings::FILES_AND_FOLDERS, &[files, folders])
    });
    name.set_editable(false);
    name.set_hexpand(true);
    name.update_property(&[gtk::accessible::Property::Label(strings::NAME)]);
    head.append(&icon);
    head.append(&name);
    let top = card(&content);
    head.add_css_class("explorer-properties-head");
    top.append(&head);
    let grid = gtk::Grid::new();
    grid.add_css_class("explorer-properties");
    let mut row = 0;
    let mut next = || {
        row += 1;
        row
    };
    let parent_folder =
        first.path.as_ref().and_then(|p| p.parent()).map(|p| p.display().to_string()).unwrap_or_default();
    if items.len() == 1 {
        let kind = if first.is_dir {
            first.type_name.clone()
        } else {
            format!("{} (.{})", first.type_name, first.extension())
        };
        grid_row(&grid, next(), strings::ITEM_TYPE, kind.trim_end_matches(" (.)"));
        grid_row(&grid, next(), strings::LOCATION, &parent_folder);
    } else {
        grid_row(&grid, next(), strings::LOCATION, &strings::with_texts(strings::ALL_IN, &[&parent_folder]));
    }
    let size_label = grid_row(&grid, next(), strings::SIZE_LABEL, "");
    let disk_label = grid_row(&grid, next(), strings::SIZE_ON_DISK, "");
    let any_folder = items.iter().any(|i| i.is_dir);
    let contains = any_folder.then(|| grid_row(&grid, next(), strings::CONTAINS, ""));
    if items.len() == 1 {
        date_rows(&window, &grid, first, &mut next);
    }
    let facts = card(&content);
    facts.append(&grid);
    let (read_only, hidden, paths) = attributes(&content, items);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    buttons.add_css_class("explorer-properties-buttons");
    buttons.set_halign(gtk::Align::End);
    let ok = gtk::Button::with_label(strings::OK);
    let cancel = gtk::Button::with_label(strings::CANCEL);
    buttons.append(&ok);
    buttons.append(&cancel);
    show_in(&window, &content, Some(&buttons));
    let (closing, error_parent) = (window.downgrade(), parent.downgrade());
    ok.connect_clicked(move |_| {
        let mut failed = Vec::new();
        for path in &paths {
            if let Err(err) = properties::set_read_only(path, read_only.is_active()) {
                failed.push(format!("{}: {err}", path.display()));
            }
            if let Err(err) = properties::set_hidden(path, hidden.is_active()) {
                failed.push(format!("{}: {err}", path.display()));
            }
        }
        if let (false, Some(parent)) = (failed.is_empty(), error_parent.upgrade()) {
            crate::dialogs::tell(&parent, strings::PROPERTIES, &failed.join("\n"));
        }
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
    count(&window, items, &size_label, &disk_label, contains.as_ref());
}

/// The Read-only and Hidden attributes (PROP-03), ticked when every item has them.
fn attributes(content: &gtk::Box, items: &[Rc<Item>]) -> (gtk::CheckButton, gtk::CheckButton, Vec<std::path::PathBuf>) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("explorer-properties-attributes");
    let name = gtk::Label::new(Some(strings::ATTRIBUTES));
    name.add_css_class("explorer-property-name");
    row.append(&name);
    let read_only = gtk::CheckButton::with_label(strings::READ_ONLY);
    let hidden = gtk::CheckButton::with_label(strings::HIDDEN);
    let paths: Vec<std::path::PathBuf> = items.iter().filter_map(|i| i.path.clone()).collect();
    read_only.set_active(paths.iter().all(|p| properties::is_read_only(p).unwrap_or(false)));
    hidden.set_active(paths.iter().all(|p| properties::is_hidden(p).unwrap_or(false)));
    row.append(&read_only);
    row.append(&hidden);
    card(content).append(&row);
    (read_only, hidden, paths)
}

fn count(
    window: &gtk::Window,
    items: &[Rc<Item>],
    size_label: &gtk::Label,
    disk_label: &gtk::Label,
    contains: Option<&gtk::Label>,
) {
    let uris: Vec<String> = items.iter().map(|i| i.uri.clone()).collect();
    let cancellable = gio::Cancellable::new();
    let (sender, mut receiver) = futures_channel::mpsc::unbounded::<Totals>();
    let worker_cancel = cancellable.clone();
    std::thread::spawn(move || {
        let files: Vec<gio::File> = uris.iter().map(|u| gio::File::for_uri(u)).collect();
        properties::measure(&files, &worker_cancel, |totals| {
            let _ = sender.unbounded_send(*totals); // the window was closed
        });
    });
    window.connect_close_request(move |_| {
        cancellable.cancel();
        glib::Propagation::Proceed
    });
    let (size_label, disk_label, contains) =
        (size_label.downgrade(), disk_label.downgrade(), contains.map(gtk::Label::downgrade));
    glib::spawn_future_local(async move {
        while let Some(totals) = receiver.next().await {
            let (Some(size_label), Some(disk_label)) = (size_label.upgrade(), disk_label.upgrade()) else { return };
            set_value(&size_label, strings::SIZE_LABEL, &long_size(totals.size));
            set_value(&disk_label, strings::SIZE_ON_DISK, &long_size(totals.on_disk));
            if let Some(label) = contains.as_ref().and_then(glib::WeakRef::upgrade) {
                let files = i64::try_from(totals.files).unwrap_or(i64::MAX);
                let folders = i64::try_from(totals.folders).unwrap_or(i64::MAX);
                let counted = strings::format(strings::FILES_AND_FOLDERS, &[files, folders]);
                set_value(&label, strings::CONTAINS, &counted);
            }
        }
    });
}

/// Properties of a drive (PROP-04).
pub fn show_drive(parent: &gtk::Window, drive: &DriveInfo) {
    let (window, content) = window_for(parent, &format!("{} {}", drive.display_name(), strings::PROPERTIES));
    let grid = gtk::Grid::new();
    grid.add_css_class("explorer-properties");
    grid_row(&grid, 0, strings::NAME, &drive.display_name());
    let root = drive.root.as_ref().map(|r| gio::File::for_uri(r));
    let kind = root
        .as_ref()
        .and_then(|r| r.query_filesystem_info("filesystem::type", gio::Cancellable::NONE).ok())
        .and_then(|i| i.attribute_string("filesystem::type"))
        .map(|t| t.to_string())
        .unwrap_or_default();
    grid_row(&grid, 1, &format!("{}:", strings::FILE_SYSTEM), &kind);
    if let Some(usage) = root.as_ref().and_then(drives::usage) {
        grid_row(&grid, 2, strings::USED_SPACE, &long_size(usage.total - usage.free));
        grid_row(&grid, 3, strings::FREE_SPACE, &long_size(usage.free));
        grid_row(&grid, 4, strings::CAPACITY, &long_size(usage.total));
        let bar = gtk::LevelBar::for_interval(0.0, 1.0);
        #[allow(clippy::cast_precision_loss)] // a ratio
        bar.set_value((usage.total - usage.free) as f64 / usage.total as f64);
        bar.add_css_class(if usage.nearly_full { "explorer-drive-full" } else { "explorer-drive-bar" });
        grid.attach(&bar, 0, 5, 2, 1);
    }
    card(&content).append(&grid);
    show_in(&window, &content, None);
    window.present();
}
