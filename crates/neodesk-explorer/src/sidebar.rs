// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The sidebar (SB-01, SB-03, SB-04, SB-05, SB-07, SB-12, SB-13, SB-16, SB-17), after Files' `SidebarView` and
//! `SidebarViewModel`: Home, then the Pinned section (pinned folders, then the Recycle Bin, as Files pins it on
//! first run), Favorites (pinned files), and Drives with their letters. Section headers fold their section.
//!
//! Files pins the Recycle Bin into Quick access on first run; here it is shown at the end of Pinned without being
//! written into GTK's bookmarks, which other apps' dialogs share (a `trash:///` bookmark there would be a surprise).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;
use neodesk_explorer_core::address::{Place, TRASH_URI};
use neodesk_explorer_core::drop::{self, Decision, Effect};

use crate::icons;
use crate::services::{Palette, Services};
use crate::strings;

/// A sidebar item's icon (the look spec's `sidebar-item-icon-size`).
const ICON: i32 = 16;

/// What a sidebar item is.
#[derive(Debug, Clone, PartialEq, Eq)]

pub enum Entry {
    /// Home.
    Home,
    /// A pinned folder (its URI).
    Pinned(String),
    /// The Recycle Bin.
    RecycleBin,
    /// A Favorite (a pinned file's URI).
    Favorite(String),
    /// A drive: its root URI, or None for a volume not mounted yet (index into the drive list).
    Drive(usize),
    /// A section's header (its name): a click folds or opens it.
    Section(&'static str),
}

/// What the sidebar asks its window to do.
pub trait Host: 'static {
    /// Open `place` (in a new tab when asked: middle click, Ctrl+click).
    fn open(&self, place: Place, new_tab: bool);
    /// Open a Favorite (a file) with its app.
    fn open_file(&self, uri: &str);
    /// Mount the drive at `index` and open it (DRV-02).
    fn mount_drive(&self, index: usize, new_tab: bool);
    /// The menu of `entry` at a point of `widget`.
    fn entry_menu(&self, entry: &Entry, widget: &gtk::Widget, x: f64, y: f64);
    /// Open Settings (SB-15: the sidebar's footer).
    fn open_settings(&self);
    /// Home's own menu (`HomePageContextMenu`) at a point of `widget`.
    fn home_menu(&self, widget: &gtk::Widget, x: f64, y: f64);
    /// Items dropped on a folder, drive or the Recycle Bin of the sidebar (OPS-16).
    fn dropped(&self, files: Vec<String>, destination: String, effect: Effect);
}

/// Where on a sidebar item dragged items are (`SidebarItem.DetermineDropTargetPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zone {
    /// Above it (a pin goes before it).
    Above,
    /// Into it.
    Into,
    /// Below it (a pin goes after it).
    Below,
}

/// `SidebarItem.DROP_REPOSITION_THRESHOLD`: the top and bottom fifths of a pinned item are its edges.
const EDGE: f64 = 0.2;

/// The zone of `y`, `height` high, on an item: a pinned item has edges (only edges while a pin is moved).
fn zone(y: f64, height: f64, pinned: bool, moving_pin: bool) -> Zone {
    if !pinned {
        Zone::Into
    } else if moving_pin {
        if y < height / 2.0 { Zone::Above } else { Zone::Below }
    } else if y < height * EDGE {
        Zone::Above
    } else if y > height * (1.0 - EDGE) {
        Zone::Below
    } else {
        Zone::Into
    }
}

/// The classes of the item dragged items are over (`SidebarStyles.xaml`'s `DragOnTop` and `DragTargetIndicator`).
const DROP_CLASSES: [&str; 3] = ["explorer-drop-above", "explorer-drop-into", "explorer-drop-below"];

thread_local! {
    /// The pin being dragged from the sidebar, while it is (only pins are reordered).
    static MOVING_PIN: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The sidebar.
pub struct Sidebar {
    /// The scrolled list and the footer below it.
    pub widget: gtk::Box,
    list: gtk::ListBox,
    entries: RefCell<Vec<Option<Entry>>>,
    services: RefCell<Option<Rc<Services>>>,
    place: RefCell<Option<Place>>,
    /// What shows when every section is hidden (`MainPage.xaml`'s `SidebarContent`), its picture, and the room it has:
    /// the sidebar's width and whether the window is tall enough for the picture.
    empty: gtk::Box,
    empty_picture: gtk::Image,
    room: Cell<(i32, bool)>,
    /// Dragged items held over an item open it after a while (`HoverToOpenTimespan`).
    hover: crate::dnd::Hover,
}

/// `MainPage.xaml.cs`' `SidebarWidthStates`: the empty sidebar's picture is 200 high above 360 wide, 100 above 280, else
/// 48 (`EmptySidebar.200`, `.100`, `.48`) …
const EMPTY_PICTURES: [(i32, i32); 2] = [(360, 200), (280, 100)];
const EMPTY_PICTURE_SMALL: i32 = 48;
/// … and shown in a window at least this high (`SmallHeightAdaptiveTrigger`).
pub const EMPTY_PICTURE_FROM_HEIGHT: i32 = 440;
/// `SidebarContent`: Padding 16,0, Spacing 16; the message at most 240 wide.
const EMPTY_SPACING: i32 = 16;
const EMPTY_MESSAGE_CHARS: i32 = 40;

/// Files has no Favorites section: Fluent's star.
const FAVORITES_ICON: &str = "explorer-section-favorites";

/// The class of the item that is where the window is.
const CURRENT: &str = "explorer-current";

/// A pointer position as a widget coordinate.
#[allow(clippy::cast_possible_truncation)] // widget coordinates are far inside i32
fn px(value: f64) -> i32 {
    value.round() as i32
}

/// `SidebarStyles.xaml`'s columns before the icon: the depth's indent (`NestingLevel` * 16) and the chevron's 16, kept
/// empty on an item without children so that every icon lines up.
const INDENT: i32 = 16;
const CHEVRON_COLUMN: i32 = 16;

/// The columns before an item's icon at `depth`.
fn lead(content: &gtk::Box, depth: i32) {
    let space = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    space.set_size_request(INDENT * depth + CHEVRON_COLUMN, -1);
    space.set_can_target(false);
    content.append(&space);
}

/// An item at `depth` (0: Home; 1: in a section).
fn row(icon: &gio::Icon, name: &str, tooltip: Option<&str>, depth: i32) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.add_css_class("explorer-sidebar-item");
    lead(&content, depth);
    let image = gtk::Image::from_gicon(icon);
    image.set_pixel_size(ICON);
    let label = gtk::Label::new(Some(name));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    content.append(&image);
    content.append(&label);
    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.set_tooltip_text(Some(tooltip.unwrap_or(name)));
    row.update_property(&[gtk::accessible::Property::Label(name)]);
    row
}

fn themed(names: &[&str]) -> gio::Icon {
    gio::ThemedIcon::from_names(names).upcast()
}

/// The footer (`MainPage.xaml`'s `SidebarView.Footer`): a line, then Settings.
fn footer<H: Host>(host: &Rc<H>) -> gtk::Box {
    let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    footer.add_css_class("explorer-sidebar-footer");
    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    line.add_css_class("explorer-sidebar-footer-line");
    footer.append(&line);
    let list = gtk::ListBox::new();
    list.add_css_class("explorer-sidebar");
    list.set_selection_mode(gtk::SelectionMode::None);
    let icon = gio::ThemedIcon::new(&icons::name("Settings")).upcast();
    list.append(&row(&icon, strings::SETTINGS, None, 0));
    let weak = Rc::downgrade(host);
    list.connect_row_activated(move |_, _| {
        if let Some(host) = weak.upgrade() {
            host.open_settings();
        }
    });
    footer.append(&list);
    footer
}

/// A section's header: its chevron (right, down when open: `ExpandCollapseChevron`), picture (Files'
/// `SidebarSectionIcons`) and name; `gap` when a section open above it ends (`FlatSidebarItem.SectionGapMargin`).
fn header(icon: &str, name: &'static str, folded: bool, gap: bool) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.add_css_class("explorer-sidebar-header");
    let chevron = gtk::Image::from_icon_name(&icons::name(if folded { "glyph.chevron" } else { "glyph.chevrondown" }));
    chevron.add_css_class("explorer-sidebar-chevron");
    chevron.set_size_request(CHEVRON_COLUMN, -1);
    content.append(&chevron);
    let picture = gtk::Image::from_icon_name(icon);
    picture.set_pixel_size(ICON);
    picture.add_css_class("explorer-sidebar-section-icon");
    content.append(&picture);
    let label = gtk::Label::new(Some(name));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    content.append(&label);
    let row = gtk::ListBoxRow::builder().child(&content).selectable(false).build();
    if gap {
        row.add_css_class("explorer-sidebar-gap");
    }
    row.update_property(&[gtk::accessible::Property::Label(name)]);
    row.update_state(&[gtk::accessible::State::Expanded(Some(!folded))]);
    row
}

impl Sidebar {
    /// The sidebar for `host`, following `services`' pins and drives.
    pub fn new<H: Host>(services: &Rc<Services>, host: &Rc<H>) -> Rc<Self> {
        let list = gtk::ListBox::new();
        list.add_css_class("explorer-sidebar");
        list.update_property(&[gtk::accessible::Property::Label("Sidebar")]);
        list.set_selection_mode(gtk::SelectionMode::None); // moving the keyboard goes nowhere; Enter and a click do
        let empty = gtk::Box::new(gtk::Orientation::Vertical, EMPTY_SPACING);
        empty.add_css_class("explorer-sidebar-empty");
        empty.set_vexpand(true);
        empty.set_valign(gtk::Align::Center);
        let empty_picture = gtk::Image::new();
        empty_picture.set_accessible_role(gtk::AccessibleRole::Presentation);
        let message = gtk::Label::new(Some(strings::SECTIONS_HIDDEN_MESSAGE));
        crate::views::wraps(&message);
        message.set_justify(gtk::Justification::Center);
        message.set_max_width_chars(EMPTY_MESSAGE_CHARS);
        message.add_css_class("explorer-sidebar-empty-message");
        empty.append(&empty_picture);
        empty.append(&message);
        empty.set_visible(false);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&list);
        content.append(&empty);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&content)
            .build();
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.add_css_class("explorer-sidebar-pane");
        widget.append(&scroller);
        widget.append(&footer(host));
        let sidebar = Rc::new(Self {
            widget,
            list,
            entries: RefCell::default(),
            services: RefCell::default(),
            place: RefCell::default(),
            empty,
            empty_picture,
            room: Cell::new((0, true)),
            hover: crate::dnd::Hover::default(),
        });
        let (weak, host_weak) = (Rc::downgrade(&sidebar), Rc::downgrade(host));
        sidebar.list.connect_row_activated(move |_, row| {
            if let (Some(sidebar), Some(host)) = (weak.upgrade(), host_weak.upgrade()) {
                sidebar.activated(row, &*host, false);
            }
        });
        let middle = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_MIDDLE).build();
        let (weak, host_weak) = (Rc::downgrade(&sidebar), Rc::downgrade(host));
        middle.connect_pressed(move |gesture, _, _, y| {
            if let (Some(sidebar), Some(host)) = (weak.upgrade(), host_weak.upgrade())
                && let Some(row) = sidebar.list.row_at_y(px(y))
            {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                sidebar.activated(&row, &*host, true);
            }
        });
        sidebar.list.add_controller(middle);
        let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
        let (weak, host_weak) = (Rc::downgrade(&sidebar), Rc::downgrade(host));
        secondary.connect_pressed(move |gesture, _, x, y| {
            let (Some(sidebar), Some(host)) = (weak.upgrade(), host_weak.upgrade()) else { return };
            let Some(row) = sidebar.list.row_at_y(px(y)) else { return };
            let entry = sidebar.entry_at(&row);
            if let Some(entry) = entry {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                host.entry_menu(&entry, sidebar.list.upcast_ref(), x, y);
            }
        });
        sidebar.list.add_controller(secondary);
        sidebar.drags(host);
        sidebar.rebuild(services);
        sidebar
    }

    /// Its items are dragged (`SidebarItem.StartDrag`: folders, drives and files with a path), and take dropped items
    /// (`SidebarViewModel.HandleItemDragOverAsync`, `HandleItemDroppedAsync`).
    fn drags<H: Host>(self: &Rc<Self>, host: &Rc<H>) {
        let weak = Rc::downgrade(self);
        let files = move |_: f64, y: f64| {
            let sidebar = weak.upgrade()?;
            let row = sidebar.list.row_at_y(px(y))?;
            let uri = match sidebar.entry_at(&row)? {
                Entry::Pinned(uri) => {
                    MOVING_PIN.with(|moving| moving.replace(Some(uri.clone())));
                    uri
                }
                Entry::Favorite(uri) => uri,
                Entry::Drive(index) => sidebar.services.borrow().as_ref()?.drives.borrow().get(index)?.root.clone()?,
                Entry::Home | Entry::RecycleBin | Entry::Section(_) => return None,
            };
            Some((vec![gio::File::for_uri(&uri)], row.upcast()))
        };
        crate::dnd::drag_source(self.list.upcast_ref(), files, || {
            MOVING_PIN.with(|moving| moving.replace(None));
        });
        let target = crate::dnd::file_target();
        let (weak, host_weak) = (Rc::downgrade(self), Rc::downgrade(host));
        target.connect_motion(move |target, _, y| {
            let Some(sidebar) = weak.upgrade() else { return gtk::gdk::DragAction::empty() };
            let found = sidebar.decision(target, y);
            sidebar.mark_drop(found.as_ref().map(|(row, zone, _)| (row, *zone)));
            // held over an item (not between pins) for a while: it opens
            let opening = found.as_ref().filter(|(_, zone, _)| *zone == Zone::Into).map(|(row, _, _)| row.clone());
            let (key, weak_sidebar, weak_host) =
                (opening.as_ref().map(|r| r.index().to_string()), weak.clone(), host_weak.clone());
            sidebar.hover.over(key, move || {
                if let (Some(sidebar), Some(host), Some(row)) = (weak_sidebar.upgrade(), weak_host.upgrade(), opening) {
                    sidebar.activated(&row, &*host, false);
                }
            });
            crate::dnd::answer(target, found.as_ref().map(|(_, _, decision)| decision))
        });
        let weak = Rc::downgrade(self);
        target.connect_leave(move |target| {
            if let Some(sidebar) = weak.upgrade() {
                sidebar.mark_drop(None);
                sidebar.hover.stop();
            }
            crate::dnd::left(target);
        });
        let (weak, host_weak) = (Rc::downgrade(self), Rc::downgrade(host));
        target.connect_drop(move |target, value, _, y| {
            let (Some(sidebar), Some(host)) = (weak.upgrade(), host_weak.upgrade()) else { return false };
            sidebar.mark_drop(None);
            sidebar.hover.stop();
            let Some((row, zone, decision)) = sidebar.decision(target, y) else { return false };
            let files = crate::dnd::files_of(value);
            if decision.effect == Effect::Pin {
                sidebar.pin_at(&files, &row, zone);
            } else if let Some(destination) = sidebar.destination(&row) {
                host.dropped(files, destination, decision.effect);
            }
            true
        });
        self.list.add_controller(target);
    }

    /// The folder, drive root or Recycle Bin at `row`.
    fn destination(&self, row: &gtk::ListBoxRow) -> Option<String> {
        match self.entry_at(row)? {
            Entry::Pinned(uri) => Some(uri),
            Entry::RecycleBin => Some(TRASH_URI.to_owned()),
            Entry::Drive(index) => self.services.borrow().as_ref()?.drives.borrow().get(index)?.root.clone(),
            Entry::Home | Entry::Favorite(_) | Entry::Section(_) => None,
        }
    }

    /// The item dragged items are over at `y`, where on it, and what a drop there does.
    fn decision(&self, target: &gtk::DropTarget, y: f64) -> Option<(gtk::ListBoxRow, Zone, Decision)> {
        let row = self.list.row_at_y(px(y))?;
        let entry = self.entry_at(&row)?;
        let bounds = row.compute_bounds(&self.list)?;
        let (dragged, inside) = crate::dnd::offered(target)?;
        let services = self.services.borrow().clone()?;
        let moving = MOVING_PIN.with(|moving| moving.borrow().clone());
        let pinned = matches!(entry, Entry::Pinned(_));
        let zone = zone(y - f64::from(bounds.y()), f64::from(bounds.height()), pinned, moving.is_some());
        let drop_now = target.current_drop();
        let decision = match (&entry, zone) {
            (Entry::Pinned(_), Zone::Above | Zone::Below) | (Entry::Section(strings::PINNED), _) => {
                let is_pin = |uri: &str| services.pins.is_pinned(uri).unwrap_or(false);
                let dragged_pin = matches!(dragged.as_slice(), [one] if is_pin(&one.uri));
                let folders = dragged.iter().any(|item| {
                    !is_pin(&item.uri)
                        && gio::File::for_uri(&item.uri)
                            .query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                            == gio::FileType::Directory
                });
                let decision = drop::on_pins(dragged_pin, folders)?;
                // a pin is not moved onto its own place
                let own = |r: &gtk::ListBoxRow| matches!(self.entry_at(r), Some(Entry::Pinned(u)) if moving.as_deref() == Some(u.as_str()));
                if own(&row) {
                    return None;
                }
                Some(decision)
            }
            (Entry::Pinned(_) | Entry::RecycleBin | Entry::Drive(_), _) => {
                let destination = self.destination(&row)?;
                let file = gio::File::for_uri(&destination);
                let name = row
                    .child()
                    .and_then(|c| c.last_child())
                    .and_downcast::<gtk::Label>()
                    .map(|l| l.text().to_string())
                    .unwrap_or_default();
                let kind = if entry == Entry::RecycleBin { drop::Kind::RecycleBin } else { drop::Kind::Folder };
                let place = drop::Target { uri: &destination, name: &name, device: crate::dnd::device_of(&file), kind };
                let keys = crate::dnd::modifiers(&self.list);
                crate::dnd::allowed(drop_now.as_ref(), drop::on_item(&dragged, &place, keys, inside))
            }
            _ => None,
        }?;
        let zone = if matches!(entry, Entry::Section(_)) { Zone::Below } else { zone };
        Some((row, zone, decision))
    }

    /// Show where dragged items are: into an item, or between pins (none: nowhere).
    fn mark_drop(&self, at: Option<(&gtk::ListBoxRow, Zone)>) {
        let mut child = self.list.first_child();
        while let Some(row) = child {
            for class in DROP_CLASSES {
                row.remove_css_class(class);
            }
            child = row.next_sibling();
        }
        if let Some((row, zone)) = at {
            row.add_css_class(match zone {
                Zone::Above => DROP_CLASSES[0],
                Zone::Into => DROP_CLASSES[1],
                Zone::Below => DROP_CLASSES[2],
            });
        }
    }

    /// Pin `files` (folders), or move the pin dragged, above or below the item at `row` (`MovePinnedItemAsync`,
    /// `PinFoldersAtPositionAsync`); on Pinned's header, at the end.
    fn pin_at(&self, files: &[String], row: &gtk::ListBoxRow, zone: Zone) {
        let Some(services) = self.services.borrow().clone() else { return };
        let pins: Vec<String> = services.pins.folders().unwrap_or_default().into_iter().map(|p| p.uri).collect();
        let at = match self.entry_at(row) {
            Some(Entry::Pinned(uri)) => pins.iter().position(|p| *p == uri),
            _ => None,
        };
        // the pin that ends up after them (none: they are last)
        let before = at.and_then(|at| {
            let after = if zone == Zone::Below { at + 1 } else { at };
            pins[after..].iter().find(|p| !files.contains(p)).cloned()
        });
        for uri in files {
            let kind = gio::File::for_uri(uri).query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE);
            let pinned = pins.contains(uri);
            if !pinned && kind != gio::FileType::Directory {
                continue; // only folders are pinned
            }
            let done = if pinned { Ok(()) } else { services.pins.pin(uri) }
                .and_then(|()| services.pins.move_pin(uri, before.as_deref()));
            if let Err(err) = done {
                gtk::glib::g_warning!("neodesk-explorer", "{uri}: not pinned there: {err}");
            }
        }
    }

    /// What the sidebar's row that is `widget` is, if one is.
    #[must_use]
    pub fn entry_of(&self, widget: &gtk::Widget) -> Option<Entry> {
        let row = widget.downcast_ref::<gtk::ListBoxRow>().filter(|row| row.is_ancestor(&self.list))?;
        self.entry_at(row)
    }

    fn entry_at(&self, row: &gtk::ListBoxRow) -> Option<Entry> {
        let index = usize::try_from(row.index()).ok()?;
        self.entries.borrow().get(index).cloned().flatten()
    }

    fn activated(&self, row: &gtk::ListBoxRow, host: &dyn Host, new_tab: bool) {
        let index = usize::try_from(row.index()).unwrap_or(usize::MAX);
        let Some(Some(entry)) = self.entries.borrow().get(index).cloned() else { return };
        if let Entry::Section(name) = entry {
            // fold or open it, in every window and for the next start (`Is*SectionExpanded`)
            let services = self.services.borrow().clone(); // not borrowed while every sidebar is made again
            if let Some(services) = services {
                let folded = services.sections.borrow().0.contains(&name);
                services.set_folded(name, !folded);
            }
            return;
        }
        let new_tab = new_tab || self.ctrl_held();
        match entry {
            Entry::Home => host.open(Place::Home, new_tab),
            Entry::Pinned(uri) => host.open(Place::Folder(uri), new_tab),
            Entry::RecycleBin => host.open(Place::Folder(TRASH_URI.to_owned()), new_tab),
            Entry::Favorite(uri) => host.open_file(&uri),
            Entry::Drive(index) => host.mount_drive(index, new_tab),
            Entry::Section(_) => {}
        }
    }

    fn ctrl_held(&self) -> bool {
        self.list
            .display()
            .default_seat()
            .and_then(|seat| seat.keyboard())
            .is_some_and(|keyboard| keyboard.modifier_state().contains(gtk::gdk::ModifierType::CONTROL_MASK))
    }

    /// Fill it again from the pins, Favorites and drives.
    pub fn rebuild(&self, services: &Rc<Services>) {
        self.services.replace(Some(Rc::clone(services)));
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let mut entries: Vec<Option<Entry>> = Vec::new();
        let mut add = |row: gtk::ListBoxRow, entry: Option<Entry>| {
            self.list.append(&row);
            entries.push(entry);
        };
        add(row(&themed(&[icons::HOME]), strings::HOME, None, 0), Some(Entry::Home));
        let (folded, hidden) = services.sections.borrow().clone();
        let folded: HashSet<&str> = folded.into_iter().chain(hidden.iter().copied()).collect();
        let shown = |name: &str| !hidden.contains(&name);
        // a section follows an open one when the section above it is shown and open
        let mut above_open = false;
        if shown(strings::PINNED) {
            add(
                header(icons::PINNED, strings::PINNED, folded.contains(strings::PINNED), false),
                Some(Entry::Section(strings::PINNED)),
            );
            above_open = !folded.contains(strings::PINNED);
        }
        if !folded.contains(strings::PINNED) {
            for pin in services.pins.folders().unwrap_or_default() {
                let file = gio::File::for_uri(&pin.uri);
                let name = pin.label.clone().unwrap_or_else(|| {
                    file.basename().map_or_else(|| pin.uri.clone(), |b| b.to_string_lossy().into_owned())
                });
                let icon = icons::of_folder(&pin.uri);
                add(row(&icon, &name, Some(&file.parse_name()), 1), Some(Entry::Pinned(pin.uri)));
            }
            if services.pins.recycle_bin_pinned() {
                let bin = row(&themed(&["user-trash", "user-trash-full"]), strings::RECYCLE_BIN, None, 1);
                add(bin, Some(Entry::RecycleBin));
            }
        }
        let favorites = services.pins.favorites().unwrap_or_default();
        if !favorites.is_empty() && shown(strings::FAVORITES) {
            add(
                header(FAVORITES_ICON, strings::FAVORITES, folded.contains(strings::FAVORITES), above_open),
                Some(Entry::Section(strings::FAVORITES)),
            );
            above_open = !folded.contains(strings::FAVORITES);
            if !folded.contains(strings::FAVORITES) {
                for uri in favorites.clone() {
                    let file = gio::File::for_uri(&uri);
                    let name = file.basename().map_or_else(|| uri.clone(), |b| b.to_string_lossy().into_owned());
                    let icon = file
                        .query_info("standard::icon", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                        .ok()
                        .and_then(|i| i.icon())
                        .unwrap_or_else(|| themed(&["text-x-generic"]));
                    add(row(&icon, &name, Some(&file.parse_name()), 1), Some(Entry::Favorite(uri)));
                }
            }
        }
        if shown(strings::DRIVES) {
            add(
                header(icons::DRIVES, strings::DRIVES, folded.contains(strings::DRIVES), above_open),
                Some(Entry::Section(strings::DRIVES)),
            );
        }
        if !folded.contains(strings::DRIVES) {
            for (index, drive) in services.drives.borrow().iter().enumerate() {
                let mut names: Vec<&str> = drive.icon_names.iter().map(String::as_str).collect();
                names.push("drive-harddisk");
                add(row(&themed(&names), &drive.display_name(), None, 1), Some(Entry::Drive(index)));
            }
        }
        self.entries.replace(entries);
        self.mark();
        // SidebarViewModel.AreSectionsHidden: every section hidden
        self.empty.set_visible([strings::PINNED, strings::FAVORITES, strings::DRIVES].iter().all(|s| !shown(s)));
        self.show_empty_picture();
    }

    /// The sidebar is `width` wide in a window `height` high: the empty sidebar's picture follows.
    pub fn set_room(&self, width: i32, height: i32) {
        let room = (width, height >= EMPTY_PICTURE_FROM_HEIGHT);
        if self.room.replace(room) != room {
            self.show_empty_picture();
        }
    }

    /// The empty sidebar's picture for the room it has and the palette (`EmptySidebar.*` of the light or dark theme).
    pub fn show_empty_picture(&self) {
        let (width, tall) = self.room.get();
        let size = EMPTY_PICTURES.iter().find(|(above, _)| width > *above).map_or(EMPTY_PICTURE_SMALL, |(_, s)| *s);
        let light = self.services.borrow().as_ref().is_some_and(|s| s.palette.get() == Palette::Light);
        let theme = if light { "light" } else { "dark" };
        self.empty_picture.set_icon_name(Some(&format!("explorer-emptysidebar-{size}-{theme}")));
        self.empty_picture.set_pixel_size(size);
        self.empty_picture.set_visible(tall);
    }

    /// Show `place` as the current item.
    pub fn select(&self, place: &Place) {
        self.place.replace(Some(place.clone()));
        self.mark();
    }

    /// Mark the item that is the shown place, and only that.
    fn mark(&self) {
        let wanted = match self.place.borrow().as_ref() {
            Some(Place::Home) => Some(Entry::Home),
            Some(p) if p.is_trash() => Some(Entry::RecycleBin),
            Some(Place::Folder(uri)) => Some(Entry::Pinned(uri.clone())),
            Some(Place::Search { .. } | Place::Settings) | None => None,
        };
        let entries = self.entries.borrow();
        let current = wanted.and_then(|w| entries.iter().position(|e| e.as_ref() == Some(&w)));
        for index in 0..entries.len() {
            let Some(row) = i32::try_from(index).ok().and_then(|i| self.list.row_at_index(i)) else { continue };
            let is_current = current == Some(index);
            if is_current {
                row.add_css_class(CURRENT);
            } else {
                row.remove_css_class(CURRENT);
            }
            row.update_state(&[gtk::accessible::State::Selected(Some(is_current))]);
        }
    }

    /// Give the keyboard to the current item (or the first).
    pub fn take_keyboard(&self) {
        let rows = std::iter::successors(self.list.first_child(), gtk::Widget::next_sibling);
        let mut rows: Vec<gtk::Widget> = rows.collect();
        let at = rows.iter().position(|row| row.has_css_class(CURRENT)).unwrap_or(0);
        if at < rows.len() {
            rows.swap_remove(at).grab_focus();
        }
    }
}
