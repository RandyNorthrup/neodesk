// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/Properties/GeneralPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Properties/GeneralPage.xaml.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Properties/BasePropertiesPage.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Properties/Items/CombinedProperties.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Properties/Items/DriveProperties.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Data/Models/SelectedItemsPropertiesViewModel.cs (MIT)

//! Properties' General page (PROP-02, PROP-03, PROP-04), Files' `GeneralPage`: a card with the icon, the name (one
//! item or a drive; changed by Save) and what the items are; "More details" (where they are, their size, size on disk
//! and dates); for a drive its used and free space around a ring, and "Cleanup your drive contents" and "Format
//! drive"; for items the Attributes, Read-only and Hidden, each ticked, clear or (a mixed selection) indeterminate.
//!
//! Save writes an attribute only when it was changed to a decided value, and a name only when it is not blank and
//! new (`neodesk_explorer_core::properties`). Folder sizes are counted on a worker and grow as they are counted.

use std::path::PathBuf;
use std::rc::Rc;

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::dates::Moment;
use neodesk_explorer_core::drives::{self, DriveInfo, DriveKind};
use neodesk_explorer_core::hidden;
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::location::Location;
use neodesk_explorer_core::operations::Touched;
use neodesk_explorer_core::properties::{self, RenameError, Totals, Tristate};
use neodesk_explorer_core::{format, size};

use crate::clock::Clock;
use crate::services::{Change, Services};
use crate::{display, icons, strings};

/// The file icon's size (`ItemSize` 48).
const ICON: i32 = 48;
/// `WinUI`'s Expander: down in 333 ms, up in 167 ms.
const EXPAND_MS: u32 = 333;
const COLLAPSE_MS: u32 = 167;
/// Grid columns of the cards: name, value (and the drive card's ring before them and the Bytes button after them).
const NAME_COLUMN: i32 = 0;
const VALUE_COLUMN: i32 = 1;
const RING_COLUMN: i32 = 0;
const LEGEND_COLUMN: i32 = 1;
const SIZE_COLUMN: i32 = 2;
const BYTES_COLUMN: i32 = 3;
/// The drive card's three rows the ring spans (`Grid.RowSpan` 3).
const DRIVE_ROWS: i32 = 3;
/// The class of a drive's name box that cannot be changed (no pointer-over look: nothing there answers a click).
const READ_ONLY_NAME: &str = "explorer-properties-name-fixed";

/// A page: what it shows, and what Save does with what was changed on it.
pub struct Page {
    /// The page, scrolled.
    pub widget: gtk::Widget,
    /// Apply what was changed (`SaveChangesAsync`).
    pub save: Box<dyn Fn()>,
}

fn long_size(bytes: u64) -> String {
    size::long_size_string(i64::try_from(bytes).unwrap_or(i64::MAX), display::size_unit())
}

fn short_size(bytes: u64) -> String {
    size::size_string(i64::try_from(bytes).unwrap_or(i64::MAX), display::size_unit())
}

/// Show `value` in `shown`, named for a screen reader with what it is a value of.
fn set_value(shown: &gtk::Label, label: &str, value: &str) {
    shown.set_text(value);
    shown.update_property(&[gtk::accessible::Property::Label(&format!("{label} {value}"))]);
}

/// A property's name (`PropertyName`: 14 px, semi-bold, the secondary text colour).
fn name_label(text: &str) -> gtk::Label {
    let name = gtk::Label::new(Some(text));
    name.set_xalign(0.0);
    name.add_css_class("explorer-property-name");
    name
}

/// A row of a card's grid: the name and its value (`PropertyValueTextBlock`, selectable).
fn grid_row(grid: &gtk::Grid, row: i32, label: &str, value: &str) -> gtk::Label {
    grid.attach(&name_label(label), NAME_COLUMN, row, 1, 1);
    let shown = gtk::Label::new(None);
    shown.set_xalign(0.0);
    shown.set_selectable(true);
    crate::views::wraps(&shown);
    shown.set_hexpand(true);
    shown.add_css_class("explorer-property-value");
    set_value(&shown, label, value);
    grid.attach(&shown, VALUE_COLUMN, row, 1, 1);
    shown
}

fn grid() -> gtk::Grid {
    let grid = gtk::Grid::new();
    grid.add_css_class("explorer-properties");
    grid
}

/// A card of the page (`CardBackgroundFillColorDefaultBrush`, a border, corner 4), at the end of `page`.
fn card(page: &gtk::Box, child: &impl IsA<gtk::Widget>) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("explorer-properties-card");
    card.append(child);
    page.append(&card);
}

/// `WinUI`'s Expander: a header that opens and closes the content below it.
fn expander(page: &gtk::Box, title: &str, open: bool, content: &impl IsA<gtk::Widget>) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.add_css_class("explorer-properties-expander");
    let header_content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let heading = gtk::Label::new(Some(title));
    heading.set_xalign(0.0);
    heading.set_hexpand(true);
    let chevron = gtk::Image::from_icon_name(&icons::name("glyph.chevrondown"));
    chevron.add_css_class("explorer-properties-chevron");
    header_content.append(&heading);
    header_content.append(&chevron);
    let header = gtk::Button::builder().child(&header_content).build();
    header.add_css_class("explorer-properties-expander-header");
    header.update_property(&[gtk::accessible::Property::Label(title)]);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-properties-expander-content");
    body.append(content);
    let revealer = gtk::Revealer::builder()
        .child(&body)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .reveal_child(open)
        .build();
    outer.append(&header);
    outer.append(&revealer);
    let set = {
        let (outer, header, revealer) = (outer.clone(), header.clone(), revealer.clone());
        move |opened: bool| {
            revealer.set_transition_duration(if opened { EXPAND_MS } else { COLLAPSE_MS });
            revealer.set_reveal_child(opened);
            header.update_state(&[gtk::accessible::State::Expanded(Some(opened))]);
            if opened {
                outer.add_css_class("expanded");
            } else {
                outer.remove_css_class("expanded");
            }
        }
    };
    set(open);
    let shown = revealer.clone();
    header.connect_clicked(move |_| set(!shown.reveals_child()));
    page.append(&outer);
}

/// The page's column of cards (`StackPanel` Padding 12, Spacing 4), scrolled.
fn page_box() -> (gtk::ScrolledWindow, gtk::Box) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("explorer-properties-page");
    let scroller =
        gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&page).build();
    (scroller, page)
}

/// The icon in its 56 by 56 bordered box.
fn icon_box(icon: &gio::Icon) -> gtk::Box {
    let image = gtk::Image::from_gicon(&icons::largest(icon));
    image.set_pixel_size(ICON);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    frame.add_css_class("explorer-properties-icon-box");
    frame.set_halign(gtk::Align::Start);
    frame.set_valign(gtk::Align::Center);
    frame.append(&image);
    frame
}

/// The name box (`ItemFileName`, placeholder "Item Name").
fn name_box(text: &str) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.add_css_class("explorer-properties-name");
    entry.set_text(text);
    entry.set_placeholder_text(Some(strings::ITEM_NAME));
    entry.set_hexpand(true);
    entry.update_property(&[gtk::accessible::Property::Label(strings::ITEM_NAME)]);
    entry
}

/// The overview card: icon, name box and count, then Type (and File system for a drive).
struct Overview {
    grid: gtk::Grid,
    name: Option<gtk::Entry>,
    count: gtk::Label,
    rows: i32,
}

fn overview(icon: &gio::Icon, name: Option<&str>) -> Overview {
    let grid = grid();
    grid.attach(&icon_box(icon), NAME_COLUMN, 0, 1, 1);
    let top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    top.add_css_class("explorer-properties-name-panel");
    top.set_valign(gtk::Align::Center);
    let name = name.map(name_box);
    if let Some(entry) = &name {
        top.append(entry);
    }
    let count = gtk::Label::new(None);
    count.set_xalign(0.0);
    count.set_visible(false); // shown once there is a count (FilesAndFoldersCountVisibility)
    top.append(&count);
    grid.attach(&top, VALUE_COLUMN, 0, 1, 1);
    Overview { grid, name, count, rows: 1 }
}

impl Overview {
    /// A row below the name: "Type:" or "File system:" and its value (`Margin` 4,0,0,0 on the name).
    fn row(&mut self, label: &str, value: &str) {
        let shown = grid_row(&self.grid, self.rows, label, value);
        if let Some(name) = self.grid.child_at(NAME_COLUMN, self.rows) {
            name.add_css_class("explorer-properties-overview-name");
        }
        shown.set_selectable(true);
        self.rows += 1;
    }
}

/// A blank name box gets its item's name back when it loses the keyboard (`ItemFileName_LosingFocus`).
fn restore_when_blank(entry: &gtk::Entry, original: &str) {
    let focus = gtk::EventControllerFocus::new();
    let (entry_weak, original) = (entry.downgrade(), original.to_owned());
    focus.connect_leave(move |_| {
        if let Some(entry) = entry_weak.upgrade()
            && entry.text().trim().is_empty()
        {
            entry.set_text(&original);
        }
    });
    entry.add_controller(focus);
}

/// The dates of `item`, kept true while `window` shows them (Files says them again every second).
fn date_rows(window: &gtk::Window, grid: &gtk::Grid, item: &Item, row: &mut i32) {
    let now = Moment::now();
    let clock = Clock::new();
    for (label, value) in
        [(strings::CREATED, item.created), (strings::MODIFIED, item.modified), (strings::ACCESSED, item.accessed)]
    {
        let Some(moment) = value.map(Moment::local) else { continue };
        let shown = grid_row(grid, *row, label, &display::date(now, moment));
        *row += 1;
        clock.keep(&shown, move |shown, now| {
            let text = display::date(now, moment);
            if shown.text() != text {
                set_value(shown, label, &text);
            }
            Some(moment)
        });
    }
    window.connect_map(move |_| clock.wake()); // it is kept with the window
}

/// The divider between a card's groups of rows (Height 1, `DividerStrokeColorDefaultBrush`).
fn divider() -> gtk::Separator {
    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    line.add_css_class("explorer-properties-divider");
    line
}

/// Where the items are: the folder of each (a Recycle Bin item's original folder).
fn folder_of(item: &Item) -> Option<String> {
    match &item.trash {
        Some(trash) => std::path::Path::new(&trash.original_path).parent().map(|folder| folder.display().to_string()),
        None => item.path.as_ref().and_then(|p| p.parent()).map(|folder| folder.display().to_string()),
    }
}

/// An attribute's check box: its value shown, indeterminate for `None`; a click decides it (`IsThreeState` off).
fn attribute_check(value: Tristate, name: &str) -> gtk::CheckButton {
    let check = gtk::CheckButton::new();
    check.set_active(value == Some(true));
    check.set_inconsistent(value.is_none());
    check.set_halign(gtk::Align::End);
    check.set_valign(gtk::Align::Center);
    check.update_property(&[gtk::accessible::Property::Label(name)]);
    check.connect_toggled(|check| check.set_inconsistent(false));
    check
}

/// What a check box says now.
fn edited(check: &gtk::CheckButton) -> Tristate {
    (!check.is_inconsistent()).then(|| check.is_active())
}

/// The Attributes expander (closed): Read-only (only for files: `IsReadOnlyEnabled`) and Hidden, each a text with its
/// check box at the end, a divider between them.
fn attributes(
    page: &gtk::Box,
    read_only: Tristate,
    read_only_enabled: bool,
    hidden: Tristate,
) -> [gtk::CheckButton; 2] {
    let rows = gtk::Grid::new();
    rows.add_css_class("explorer-properties-attributes");
    let read_only_check = attribute_check(read_only, strings::READ_ONLY_NAME);
    read_only_check.set_sensitive(read_only_enabled);
    let hidden_check = attribute_check(hidden, strings::HIDDEN);
    for (row, text, check) in [(0, strings::READ_ONLY, &read_only_check), (2, strings::HIDDEN, &hidden_check)] {
        let label = gtk::Label::new(Some(text));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        crate::views::wraps(&label);
        rows.attach(&label, 0, row, 1, 1);
        rows.attach(check, 1, row, 1, 1);
    }
    rows.attach(&divider(), 0, 1, 2, 1);
    expander(page, strings::ATTRIBUTES, false, &rows);
    [read_only_check, hidden_check]
}

/// What the selected items are (`ItemType`): one item's type, or "All type of …" / "Different types".
fn type_of(items: &[Rc<Item>]) -> String {
    let first = &items[0].type_name;
    if items.len() == 1 {
        first.clone()
    } else if items.iter().all(|item| item.type_name == *first) {
        strings::with_texts(strings::ALL_TYPE_OF, &[first])
    } else {
        strings::DIFFERENT_TYPES.to_owned()
    }
}

/// The General page of `items` (one or more) in `window`; Save tells what failed over `parent`.
pub fn for_items(parent: &gtk::Window, services: &Rc<Services>, items: &[Rc<Item>], window: &gtk::Window) -> Page {
    let (scroller, page) = page_box();
    let first = &items[0];
    let single = items.len() == 1;
    // CombinedItemsIcon: multi-item overview uses the bundled Fluent Copy (two-page) icon.
    let icon = if single { crate::views::icon_for(first) } else { gio::ThemedIcon::new(&icons::name("Copy")).upcast() };
    let initial_name = if first.is_desktop_shortcut { &first.name } else { &first.edit_name };
    let mut top = overview(&icon, single.then_some(initial_name.as_str()));
    if let Some(entry) = &top.name {
        restore_when_blank(entry, initial_name);
    }
    top.row(strings::ITEM_TYPE, &type_of(items));
    let count = top.count.clone();
    card(&page, &top.grid);
    // More details: only when the items are in one folder (ItemLocation)
    let folders: Vec<Option<String>> = items.iter().map(|item| folder_of(item)).collect();
    let location = match folders.first() {
        Some(Some(folder)) if folders.iter().all(|f| f.as_deref() == Some(folder.as_str())) => Some(folder.clone()),
        _ => None,
    };
    let mut sizes = None;
    if let Some(location) = location {
        let details = grid();
        let shown = if single { location } else { strings::with_texts(strings::ALL_IN, &[&location]) };
        grid_row(&details, 0, strings::LOCATION, &shown);
        let size_label = grid_row(&details, 1, strings::SIZE_LABEL, "");
        let disk_label = grid_row(&details, 2, strings::SIZE_ON_DISK, "");
        details.attach(&divider(), NAME_COLUMN, 3, 2, 1);
        let mut row = 4;
        if single {
            date_rows(window, &details, first, &mut row);
        }
        expander(&page, strings::MORE_DETAILS, true, &details);
        sizes = Some((size_label, disk_label));
    }
    let paths: Vec<PathBuf> = items.iter().filter_map(|i| i.path.clone()).collect();
    let all_files = items.iter().all(|i| !i.is_dir);
    // Read-only is a file's attribute: shown (and changed) only when every item is a file
    let read_only = if all_files {
        properties::combined(paths.iter().map(|p| properties::is_read_only(p).unwrap_or(false)))
    } else {
        None
    };
    let hidden = properties::combined(paths.iter().map(|p| hidden::is_hidden(p).unwrap_or(false)));
    let [read_only_check, hidden_check] = attributes(&page, read_only, all_files, hidden);
    let selected_folders = if single { 0 } else { items.iter().filter(|i| i.is_dir).count() };
    let counts = !single || first.is_dir;
    count_sizes(window, items, sizes, counts.then_some((count, selected_folders)));
    let (parent_weak, shared) = (parent.downgrade(), Rc::downgrade(services));
    let renamed = top
        .name
        .clone()
        .map(|entry| (entry, Location::from_uri(&first.uri), initial_name.clone(), first.is_desktop_shortcut));
    let save = move || {
        let (Some(parent), Some(services)) = (parent_weak.upgrade(), shared.upgrade()) else { return };
        let mut failed = Vec::new();
        // SaveBaseAsync and SaveCombinedAsync: Hidden, then Read-only, each only when changed to a decided value
        if let Some(hidden) = properties::to_write(hidden, edited(&hidden_check)) {
            for path in &paths {
                if let Err(err) = hidden::set_hidden(path, hidden) {
                    failed.push(format!("{}: {err}", path.display()));
                }
                // the item's folder keeps its hidden list (`.hidden`): written, its date changed
                if let Some(folder) = Location::from_path(path).parent() {
                    crate::jobs::touched(&services, &Touched::in_folder(&folder));
                }
            }
        }
        if let Some(read_only) = properties::to_write(read_only, edited(&read_only_check)) {
            for path in &paths {
                if let Err(err) = properties::set_read_only(path, read_only) {
                    failed.push(format!("{}: {err}", path.display()));
                }
            }
        }
        if !failed.is_empty() {
            crate::dialogs::tell(&parent, strings::PROPERTIES, &failed.join("\n"));
        }
        let Some((entry, location, original, is_desktop_shortcut)) = &renamed else { return };
        if *is_desktop_shortcut {
            match properties::rename_desktop_shortcut(location, original, &entry.text()) {
                Ok(Some((_, Some(record)))) => crate::jobs::record(&services, record),
                Ok(Some((renamed_loc, None))) => {
                    if let Some(folder) = renamed_loc.parent() {
                        crate::jobs::touched(&services, &Touched::in_folder(&folder));
                    }
                }
                Ok(None) => {}
                Err(RenameError::Invalid) => {
                    crate::dialogs::tell(&parent, strings::CANNOT_BE_DONE, strings::NAME_NOT_ALLOWED);
                }
                Err(RenameError::Failed(err)) => crate::dialogs::tell(&parent, strings::RENAME_FAILED, &err.message),
            }
        } else {
            match properties::rename(location, original, &entry.text()) {
                Ok(Some((_, record))) => crate::jobs::record(&services, record),
                Ok(None) => {}
                Err(RenameError::Invalid) => {
                    crate::dialogs::tell(&parent, strings::CANNOT_BE_DONE, strings::NAME_NOT_ALLOWED);
                }
                Err(RenameError::Failed(err)) => crate::dialogs::tell(&parent, strings::RENAME_FAILED, &err.message),
            }
        }
    };
    Page { widget: scroller.upcast(), save: Box::new(save) }
}

/// Count what `items` hold on a worker while `window` is open: the sizes (`sizes`) and the count of files and
/// folders under the name (`count`, with the selected folders, which a selection of several counts too).
fn count_sizes(
    window: &gtk::Window,
    items: &[Rc<Item>],
    sizes: Option<(gtk::Label, gtk::Label)>,
    count: Option<(gtk::Label, usize)>,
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
    let sizes = sizes.map(|(size, disk)| (size.downgrade(), disk.downgrade()));
    let count = count.map(|(label, selected)| (label.downgrade(), selected));
    glib::spawn_future_local(async move {
        while let Some(totals) = receiver.next().await {
            if let Some((Some(size), Some(disk))) = sizes.as_ref().map(|(s, d)| (s.upgrade(), d.upgrade())) {
                set_value(&size, strings::SIZE_LABEL, &long_size(totals.size));
                set_value(&disk, strings::SIZE_ON_DISK, &long_size(totals.on_disk));
            }
            if let Some((Some(label), selected)) = count.as_ref().map(|(l, s)| (l.upgrade(), *s)) {
                let files = i64::try_from(totals.files).unwrap_or(i64::MAX);
                let folders = i64::try_from(totals.folders.saturating_add(selected as u64)).unwrap_or(i64::MAX);
                label.set_text(&strings::format(strings::FILES_AND_FOLDERS, &[files, folders]));
                label.set_visible(true);
            }
        }
    });
}

/// `DriveType{Type}`: what sort of drive it is.
fn drive_type(drive: &DriveInfo) -> &'static str {
    if drive.root.is_none() {
        return strings::DRIVE_TYPE_UNMOUNTED;
    }
    match drive.kind {
        DriveKind::Fixed => strings::DRIVE_TYPE_FIXED,
        DriveKind::Removable | DriveKind::Device => strings::DRIVE_TYPE_REMOVABLE,
        DriveKind::Network => strings::DRIVE_TYPE_NETWORK,
    }
}

/// "(C:)": the letter as the drive's name shows it (`GetDriveLetterToken`).
fn letter_token(drive: &DriveInfo) -> Option<String> {
    drive.letter.map(|letter| format!("({letter}:)"))
}

/// `name` without `token` at either end (`RemoveDriveLetterToken`).
fn without_token(name: &str, token: &str) -> String {
    if let Some(rest) = name.strip_prefix(token) {
        rest.trim_start().to_owned()
    } else if let Some(rest) = name.strip_suffix(token) {
        rest.trim_end().to_owned()
    } else {
        name.to_owned()
    }
}

/// The drive's name box: the letter dropped while it has the keyboard and put back after (`GettingFocus`,
/// `LosingFocus`); blank, it gets the name back.
fn drive_name_box(entry: &gtk::Entry, original: &str, token: Option<String>) {
    let focus = gtk::EventControllerFocus::new();
    if let Some(token) = token.clone() {
        let weak = entry.downgrade();
        focus.connect_enter(move |_| {
            if let Some(entry) = weak.upgrade() {
                entry.set_text(&without_token(&entry.text(), &token));
            }
        });
    }
    let (weak, original) = (entry.downgrade(), original.to_owned());
    focus.connect_leave(move |_| {
        let Some(entry) = weak.upgrade() else { return };
        let text = entry.text();
        if text.trim().is_empty() {
            entry.set_text(&original);
        } else if let Some(token) = &token {
            // the letter goes back on the side it came from
            if original.starts_with(token.as_str()) {
                entry.set_text(&format!("{token} {text}"));
            } else if original.ends_with(token.as_str()) {
                entry.set_text(&format!("{text} {token}"));
            }
        }
    });
    entry.add_controller(focus);
}

/// A legend row of the drive card: the swatch and its name, the short size, and Bytes, whose flyout says the long one.
fn legend(grid: &gtk::Grid, row: i32, swatch: Option<&str>, label: &str, bytes: u64) {
    let named = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    named.add_css_class("explorer-properties-legend");
    if let Some(class) = swatch {
        let square = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        square.add_css_class("explorer-properties-swatch");
        square.add_css_class(class);
        square.set_valign(gtk::Align::Center);
        named.append(&square);
    } else {
        named.add_css_class("explorer-properties-capacity");
    }
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    named.append(&text);
    named.set_valign(gtk::Align::Center);
    grid.attach(&named, LEGEND_COLUMN, row, 1, 1);
    let value = gtk::Label::new(None);
    value.set_xalign(0.0);
    value.set_hexpand(true);
    value.set_selectable(true);
    value.add_css_class("explorer-property-value");
    set_value(&value, label, &short_size(bytes));
    grid.attach(&value, SIZE_COLUMN, row, 1, 1);
    // Use the bundled Fluent Info icon for the exact byte-count popover button.
    let image = gtk::Image::from_icon_name(&icons::name("Info"));
    let long = gtk::Label::new(Some(&long_size(bytes)));
    long.set_selectable(true);
    // a Button's Flyout opens above it (`FlyoutPlacementMode.Top`, WinUI's default)
    let flyout = gtk::Popover::builder().child(&long).position(gtk::PositionType::Top).build();
    flyout.add_css_class("explorer-properties-flyout");
    let button = gtk::MenuButton::builder().child(&image).popover(&flyout).build();
    button.add_css_class("explorer-properties-bytes");
    button.set_tooltip_text(Some(strings::BYTES));
    button.update_property(&[gtk::accessible::Property::Label(strings::BYTES)]);
    button.set_valign(gtk::Align::Center);
    grid.attach(&button, BYTES_COLUMN, row, 1, 1);
}

/// The drive card (`DiskDetailsGrid`): the ring of the space used, and used space, free space and capacity.
fn drive_card(page: &gtk::Box, usage: drives::Usage) {
    let grid = gtk::Grid::new();
    grid.add_css_class("explorer-properties-drive");
    let used = usage.total - usage.free;
    let ring = crate::usage_ring::UsageRing::new(properties::used_percent(used, usage.total));
    grid.attach(&ring.widget, RING_COLUMN, 0, 1, DRIVE_ROWS);
    legend(&grid, 0, Some("explorer-properties-swatch-used"), strings::USED_SPACE, used);
    legend(&grid, 1, Some("explorer-properties-swatch-free"), strings::FREE_SPACE, usage.free);
    legend(&grid, 2, None, strings::CAPACITY, usage.total);
    card(page, &grid);
}

/// A clickable `SettingsCard` with its header and the action icon (Segoe E8A7) at its end.
fn action_card(page: &gtk::Box, header: &str, clicked: impl Fn() + 'static) {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let text = gtk::Label::new(Some(header));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.add_css_class("explorer-settings-card-header");
    // Use the bundled Fluent OpenInWindow icon for the SettingsCard action button.
    let icon = gtk::Image::from_icon_name(&icons::name("OpenInWindow"));
    icon.add_css_class("explorer-properties-action-icon");
    content.append(&text);
    content.append(&icon);
    let button = gtk::Button::builder().child(&content).build();
    button.add_css_class("explorer-settings-card");
    button.add_css_class("explorer-properties-action");
    button.update_property(&[gtk::accessible::Property::Label(header)]);
    button.connect_clicked(move |_| clicked());
    page.append(&button);
}

/// The file system of the drive at `root` (`System.Volume.FileSystem`), when it says: as Windows names it for a local
/// drive ([`neodesk_explorer_core::filesystems::format_name`]), GIO's name for others (a share).
fn file_system(root: &gio::File) -> Option<String> {
    if let Some(name) = root.path().as_deref().and_then(neodesk_explorer_core::filesystems::format_name) {
        return Some(name);
    }
    root.query_filesystem_info("filesystem::type", gio::Cancellable::NONE)
        .ok()
        .and_then(|info| info.attribute_string("filesystem::type"))
        .map(|kind| kind.to_string())
        .filter(|kind| !kind.is_empty())
}

/// Whether `drive` is on the running system's physical disk, so shown but never formatted nor relabelled (the owner's
/// rule, 2026-11-30); a disk that cannot be read counts as the system's.
fn beside_system(services: &Services, drive: &DriveInfo) -> bool {
    drive
        .device
        .as_deref()
        .is_some_and(|device| !matches!(drives::on_system_disk(device, &services.dirs.home), Ok(false)))
}

/// Whether `drive` is the system drive (C:, mounted on `/`).
fn system_drive(drive: &DriveInfo) -> bool {
    drive.mount_point.as_deref() == Some(std::path::Path::new("/"))
}

/// Whether "Cleanup" is offered for `drive` (`OpenStorageSenseAction`, `CleanupVisibility`: not for a network drive),
/// here and in Home's drive menu (HOME-07), and only while it is mounted: Windows lists no drive without a mounted
/// volume, so Files never shows one, and a volume not mounted has nothing on it to clean (made here).
#[must_use]
pub fn cleanup_offered(drive: &DriveInfo) -> bool {
    drive.kind != DriveKind::Network && drive.root.is_some()
}

/// Whether "Format" is offered for `drive` (`FormatDriveAction`, [`format::offered_for`]: not the system drive, nor a
/// network drive, nor one on the system's disk), here and in Home's drive menu (HOME-07).
#[must_use]
pub fn format_offered(services: &Services, drive: &DriveInfo) -> bool {
    format::offered_for(drive, system_drive(drive), beside_system(services, drive))
}

/// Whether `drive`'s name may be changed: as for Format, not the system drive nor one on the system's disk (the
/// owner's rule); otherwise its name box is read-only and takes no keyboard, as Windows shows a label it cannot change.
fn relabel_offered(services: &Services, drive: &DriveInfo) -> bool {
    !system_drive(drive) && !beside_system(services, drive)
}

/// The General page of `drive` in `window`; Save tells what failed over `parent`.
pub fn for_drive(parent: &gtk::Window, services: &Rc<Services>, drive: &DriveInfo, window: &gtk::Window) -> Page {
    let (scroller, page) = page_box();
    let names: Vec<&str> = drive.icon_names.iter().map(String::as_str).collect();
    let icon: gio::Icon = gio::ThemedIcon::from_names(&names).upcast();
    let shown_name = drive.display_name();
    let mut top = overview(&icon, Some(&shown_name));
    let token = letter_token(drive);
    let relabel = relabel_offered(services, drive);
    if let Some(entry) = &top.name {
        if relabel {
            drive_name_box(entry, &shown_name, token.clone());
        } else {
            // read-only: no caret, no letter taken off, nothing typed into it (`can_focus` covers the text inside)
            entry.set_editable(false);
            entry.set_can_focus(false);
            entry.add_css_class(READ_ONLY_NAME);
        }
    }
    top.row(strings::ITEM_TYPE, drive_type(drive));
    let root = drive.root.as_ref().map(|r| gio::File::for_uri(r));
    if let Some(kind) = root.as_ref().and_then(file_system) {
        top.row(strings::DRIVE_FILE_SYSTEM, &kind);
    }
    card(&page, &top.grid);
    if let Some(usage) = root.as_ref().and_then(drives::usage) {
        drive_card(&page, usage);
    }
    let window_weak = window.downgrade();
    if cleanup_offered(drive) {
        let (drive, shared, window_weak) = (drive.clone(), Rc::downgrade(services), window_weak.clone());
        action_card(&page, strings::CLEANUP_DRIVE, move || {
            if let (Some(window), Some(services)) = (window_weak.upgrade(), shared.upgrade()) {
                crate::cleanup_dialog::show(&window, &services, &drive);
            }
        });
    }
    if drive.device.is_some() {
        action_card(&page, "Optimize, scan & repair drive", move || {
            let _ = std::process::Command::new("neodesk").args(["settings", "maintenance"]).spawn();
        });
    }
    if format_offered(services, drive) {
        let (drive, shared) = (drive.clone(), Rc::downgrade(services));
        action_card(&page, strings::FORMAT_DRIVE, move || {
            if let (Some(window), Some(services)) = (window_weak.upgrade(), shared.upgrade()) {
                crate::format_dialog::show(&window, &services, &drive);
            }
        });
    }
    let (parent_weak, shared) = (parent.downgrade(), Rc::downgrade(services));
    let entry = top.name.clone();
    let (original, device) = (drive.label.clone(), drive.device.clone());
    let save = move || {
        // SaveDrive: a new label without the letter, given through udisks2 (polkit asks)
        let (Some(entry), Some(parent), true) = (entry.as_ref(), parent_weak.upgrade(), relabel) else { return };
        let typed = entry.text().to_string();
        let typed = token.as_deref().map_or(typed.clone(), |token| without_token(&typed, token));
        let Some(label) = properties::new_name(&original, &typed).map(str::to_owned) else { return };
        let Some(device) = device.clone() else {
            // a share or a phone has no filesystem label of its own to give
            crate::dialogs::tell(&parent, strings::PROPERTIES, strings::CANNOT_BE_DONE);
            return;
        };
        let (parent_weak, shared) = (parent.downgrade(), shared.clone());
        let home = shared.upgrade().map_or_default(|services| services.dirs.home.clone());
        glib::spawn_future_local(async move {
            let result = crate::udisks::set_label(device, label, home).await;
            if let Some(services) = shared.upgrade() {
                services.refresh_drives(); // the system drive's label is read again (no volume monitor tells)
                services.notify(Change::Drives);
            }
            if let (Err(why), Some(parent)) = (result, parent_weak.upgrade()) {
                crate::dialogs::tell(&parent, strings::PROPERTIES, &why);
            }
        });
    };
    Page { widget: scroller.upcast(), save: Box::new(save) }
}

#[cfg(test)]
mod tests {
    use super::{cleanup_offered, without_token};
    use neodesk_explorer_core::drives::{DriveInfo, DriveKind};
    use std::path::PathBuf;

    fn drive(kind: DriveKind, root: Option<&str>) -> DriveInfo {
        DriveInfo {
            id: None,
            letter: Some('D'),
            label: "Backup".to_owned(),
            root: root.map(str::to_owned),
            mount_point: root.map(|r| PathBuf::from(r.trim_start_matches("file://"))),
            kind,
            can_eject: false,
            icon_names: Vec::new(),
            device: Some(PathBuf::from("/dev/sdb1")),
            fstype: Some("ext4".to_owned()),
            block_size_bytes: None,
        }
    }

    #[test]
    fn cleanup_is_offered_only_for_a_mounted_drive_that_is_not_a_share() {
        assert!(cleanup_offered(&drive(DriveKind::Fixed, Some("file:///run/media/u/Backup"))));
        assert!(cleanup_offered(&drive(DriveKind::Removable, Some("file:///run/media/u/Backup"))));
        assert!(!cleanup_offered(&drive(DriveKind::Fixed, None)), "a volume not mounted has nothing to clean");
        assert!(!cleanup_offered(&drive(DriveKind::Network, Some("smb://nas/share"))), "OpenStorageSenseAction");
    }

    #[test]
    fn the_letter_comes_off_either_end_of_a_drives_name() {
        assert_eq!(without_token("Local Disk (C:)", "(C:)"), "Local Disk");
        assert_eq!(without_token("(E:) USB DISK", "(E:)"), "USB DISK");
        assert_eq!(without_token("Backup", "(D:)"), "Backup");
    }
}
