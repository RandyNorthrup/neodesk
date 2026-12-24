// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Home page (HOME-01, HOME-02, HOME-03, HOME-07, HOME-08), after Files' `HomePage.xaml` and its widgets: Quick
//! access (pinned folders as cards), Drives (each with its capacity bar, red above 90 %), and Favorites (pinned
//! files, as Windows 11's Home shows them). Each widget folds under its header.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::config;
use neodesk_explorer_core::address::Place;
use neodesk_explorer_core::drives;
use neodesk_explorer_core::size;

use crate::services::Services;
use crate::sidebar::{Entry, Host};
use crate::strings;

const CARD_ICON: i32 = 32;
/// Files' widgets lay their cards out in a uniform grid (`MinItemWidth`, `MinItemHeight`, `MinColumnSpacing` of
/// `DrivesWidget.xaml` and `QuickAccessWidget.xaml`).
const DRIVE_CARD: (i32, i32) = (240, 72);
const QUICK_CARD: (i32, i32) = (100, 72);
const CARD_SPACING: u32 = 8;
const FAVORITE_ICON: i32 = 24;
/// Quick access cards per row (fits all 7 standard folders cleanly on one line).
const QUICK_PER_LINE: u32 = 7;
/// `DrivesWidget.xaml`: `ItemsStretch="None"`, as many in a line as fit (the layout's own maximum is unbounded).
const DRIVES_PER_LINE: u32 = 64;

/// The page's cards and what each is, for their menus.
type Cards = RefCell<Vec<(glib::WeakRef<gtk::Button>, Entry)>>;

/// Live handles to a rendered drive card's storage meter so capacity updates in place without rebuilding Home.
struct DriveMeter {
    root: Option<String>,
    mount_point: Option<PathBuf>,
    button: gtk::Button,
    bar: Option<gtk::LevelBar>,
    detail: Option<gtk::Label>,
    last: Option<(u64, u64)>,
}

/// Formatted ratio `(0.0..=1.0)`, `"X free of Y"` text, and `nearly_full` flag for a drive's [`drives::Usage`].
#[must_use]
pub fn usage_metrics(usage: drives::Usage) -> (f64, String, bool) {
    let text = |b: u64| size::size_string(i64::try_from(b).unwrap_or(i64::MAX), crate::display::size_unit());
    let label = strings::with_texts(strings::FREE_OF, &[&text(usage.free), &text(usage.total)]);
    #[allow(clippy::cast_precision_loss)] // a ratio in 0..=1
    let share = if usage.total == 0 {
        0.0
    } else {
        (usage.total.saturating_sub(usage.free) as f64 / usage.total as f64).clamp(0.0, 1.0)
    };
    (share, label, usage.nearly_full)
}

fn apply_usage_update(
    meters: &RefCell<Vec<DriveMeter>>,
    cache: &RefCell<HashMap<String, drives::Usage>>,
    root: &str,
    usage: drives::Usage,
) {
    cache.borrow_mut().insert(root.to_owned(), usage);
    let mut meters = meters.borrow_mut();
    for meter in meters.iter_mut() {
        if meter.root.as_deref() != Some(root) {
            continue;
        }
        let key = (usage.free, usage.total);
        if meter.last == Some(key) {
            continue;
        }
        meter.last = Some(key);
        let (share, label, nearly_full) = usage_metrics(usage);
        if let Some(ref bar) = meter.bar {
            bar.set_value(share);
            if nearly_full {
                bar.remove_css_class("explorer-drive-bar");
                bar.add_css_class("explorer-drive-full");
            } else {
                bar.remove_css_class("explorer-drive-full");
                bar.add_css_class("explorer-drive-bar");
            }
            bar.update_property(&[gtk::accessible::Property::Label(&label)]);
        }
        if let Some(ref detail) = meter.detail {
            detail.set_label(&label);
        }
        meter.button.set_tooltip_text(Some(&label));
    }
}

fn drive_fallback_metrics(drive: &drives::DriveInfo) -> Option<(f64, String, bool)> {
    drive
        .block_size_bytes
        .filter(|&b| b > 0)
        .map(|bytes| {
            let cap = size::size_string(i64::try_from(bytes).unwrap_or(i64::MAX), crate::display::size_unit());
            (0.0_f64, cap, false)
        })
        .or_else(|| {
            if drive.root.is_some() {
                Some((0.0_f64, "Checking space…".to_owned(), false))
            } else if drive.kind == drives::DriveKind::Network {
                Some((0.0_f64, "Network drive · Offline".to_owned(), false))
            } else {
                None
            }
        })
}

/// The Home page.
pub struct HomePage {
    /// The scrolled page.
    pub widget: gtk::ScrolledWindow,
    content: gtk::Box,
    cards: Cards,
    drive_meters: Rc<RefCell<Vec<DriveMeter>>>,
    usage_cache: Rc<RefCell<HashMap<String, drives::Usage>>>,
    usage_in_flight: Arc<Mutex<HashSet<String>>>,
    /// Its menu (`HomePageContextMenu`) is wired.
    menu: Cell<bool>,
}

/// A widget of Home, open or folded as `key` of `[explorer]` says, which a fold keeps (`FoldersWidgetExpanded`,
/// `DrivesWidgetExpanded`, HOME-01).
fn section(
    title: &str,
    body: &impl IsA<gtk::Widget>,
    services: &Rc<Services>,
    (key, open): (&'static str, bool),
) -> gtk::Expander {
    let label = gtk::Label::new(Some(title));
    label.add_css_class("explorer-home-header");
    let expander = gtk::Expander::builder().label_widget(&label).expanded(open).child(body).build();
    expander.add_css_class("explorer-home-widget");
    let services = Rc::downgrade(services);
    expander.connect_expanded_notify(move |expander| {
        let (services, open) = (services.clone(), expander.is_expanded());
        // after the click: keeping it tells every window, whose Home is not made again for it
        glib::idle_add_local_once(move || {
            if let Some(services) = services.upgrade() {
                services.set_option(key, &config::Value::Bool(open));
            }
        });
    });
    expander
}

/// A card's button around `body`, named `title` (and `detail` in its tooltip).
fn card(body: &gtk::Box, title: &str, detail: Option<&str>, size: (i32, i32)) -> gtk::Button {
    let button = gtk::Button::builder().child(body).build();
    button.add_css_class("explorer-card-button");
    button.set_size_request(size.0, size.1);
    // what is in a card grows in it (Files' "*" row), and not the card: GTK would give it the page's spare height
    button.set_vexpand(false);
    button.set_hexpand(false);
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    button.set_tooltip_text(Some(detail.unwrap_or(title)));
    button
}

fn card_icon(icon: &gio::Icon) -> gtk::Image {
    let image = gtk::Image::from_gicon(&crate::icons::largest(icon));
    image.set_pixel_size(CARD_ICON);
    image
}

/// A pinned folder's card (`QuickAccessWidget.xaml`): the icon over the name.
fn quick_card(icon: &gio::Icon, title: &str, path: &str) -> gtk::Button {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-quick-card");
    let image = card_icon(icon);
    image.set_vexpand(true);
    let name = gtk::Label::new(Some(title));
    name.add_css_class("explorer-quick-name");
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    body.append(&image);
    body.append(&name);
    card(&body, title, Some(path), QUICK_CARD)
}

/// A drive's card (`DrivesWidget.xaml`): the icon beside its name, how full it is and its space; `bar` is a share.
fn drive_card(
    icon: &gio::Icon,
    title: &str,
    space: Option<&str>,
    bar: Option<(f64, bool)>,
) -> (gtk::Button, Option<gtk::LevelBar>, Option<gtk::Label>) {
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.add_css_class("explorer-drive-card");
    body.append(&card_icon(icon));
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 0);
    lines.set_hexpand(true);
    lines.set_homogeneous(true);
    let name = gtk::Label::new(Some(title));
    name.add_css_class("explorer-drive-name");
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_max_width_chars(1);
    lines.append(&name);
    let level_bar = bar.map(|(share, nearly_full)| {
        let bar = gtk::LevelBar::for_interval(0.0, 1.0);
        bar.set_value(share);
        bar.set_valign(gtk::Align::Center);
        bar.add_css_class(if nearly_full { "explorer-drive-full" } else { "explorer-drive-bar" });
        bar.update_property(&[gtk::accessible::Property::Label(space.unwrap_or_default())]);
        lines.append(&bar);
        bar
    });
    let detail_lbl = space.map(|space| {
        let detail = gtk::Label::new(Some(space));
        detail.add_css_class("explorer-drive-space");
        detail.set_xalign(0.0);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        detail.set_max_width_chars(1);
        lines.append(&detail);
        detail
    });
    body.append(&lines);
    (card(&body, title, space, DRIVE_CARD), level_bar, detail_lbl)
}

fn themed(names: &[&str]) -> gio::Icon {
    gio::ThemedIcon::from_names(names).upcast()
}

fn with_menu<H: Host>(cards: &Cards, button: &gtk::Button, entry: Entry, host: &Rc<H>) {
    cards.borrow_mut().push((button.downgrade(), entry.clone()));
    let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
    let weak = Rc::downgrade(host);
    let target = button.downgrade();
    secondary.connect_pressed(move |gesture, _, x, y| {
        if let (Some(host), Some(target)) = (weak.upgrade(), target.upgrade()) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            host.card_menu(&entry, target.upcast_ref(), x, y);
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
        Self {
            widget,
            content,
            cards: RefCell::default(),
            drive_meters: Rc::new(RefCell::new(Vec::new())),
            usage_cache: Rc::new(RefCell::new(HashMap::new())),
            usage_in_flight: Arc::new(Mutex::new(HashSet::new())),
            menu: Cell::new(false),
        }
    }

    /// Re-query live filesystem capacity for each rendered drive card and update bars/labels in place:
    /// - The root filesystem `/` is queried inline via `statvfs(2)` (`< 5 µs`, in-memory VFS) so Local Disk (`C:`)
    ///   updates immediately after deleting files, emptying the Recycle Bin, or pressing Refresh (`H239`).
    /// - All other mounted drives (external USB enclosures, network mounts) are probed off the GTK main thread so
    ///   slow or unreachable mounts never freeze File Explorer (`H209`).
    pub fn refresh_drive_usage(&self) {
        let mut root_targets: Vec<String> = Vec::new();
        let mut async_targets: Vec<(String, Option<PathBuf>)> = Vec::new();
        for meter in self.drive_meters.borrow().iter() {
            let Some(root) = meter.root.clone() else { continue };
            if meter.mount_point.as_deref() == Some(Path::new("/")) {
                if !root_targets.contains(&root) {
                    root_targets.push(root);
                }
            } else {
                async_targets.push((root, meter.mount_point.clone()));
            }
        }
        if !root_targets.is_empty()
            && let Some(usage) = drives::statvfs_usage(Path::new("/"))
        {
            for root in root_targets {
                apply_usage_update(&self.drive_meters, &self.usage_cache, &root, usage);
            }
        }
        if async_targets.is_empty() {
            return;
        }

        let (tx, rx) = std::sync::mpsc::channel::<(String, drives::Usage)>();
        let mut spawned = false;
        for (root, mount_point) in async_targets {
            let Ok(mut busy) = self.usage_in_flight.lock() else { continue };
            if !busy.insert(root.clone()) {
                continue;
            }
            drop(busy);
            spawned = true;
            let tx = tx.clone();
            let in_flight = Arc::clone(&self.usage_in_flight);
            let _ = std::thread::Builder::new().name("explorer-drive-usage".to_owned()).spawn(move || {
                let usage = drives::usage(&gio::File::for_uri(&root))
                    .or_else(|| mount_point.as_deref().and_then(drives::statvfs_usage));
                if let Ok(mut busy) = in_flight.lock() {
                    busy.remove(&root);
                }
                if let Some(usage) = usage {
                    let _ = tx.send((root, usage));
                }
            });
        }
        drop(tx);
        if !spawned {
            return;
        }

        let meters_ref = Rc::downgrade(&self.drive_meters);
        let cache_ref = Rc::downgrade(&self.usage_cache);

        glib::timeout_add_local(std::time::Duration::from_millis(30), move || {
            let (Some(meters), Some(cache)) = (meters_ref.upgrade(), cache_ref.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            loop {
                match rx.try_recv() {
                    Ok((root, usage)) => apply_usage_update(&meters, &cache, &root, usage),
                    Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
                }
            }
        });
    }

    /// What the card that is `widget` is, if one is.
    #[must_use]
    pub fn entry_of(&self, widget: &gtk::Widget) -> Option<Entry> {
        let cards = self.cards.borrow();
        let mut found = cards.iter().filter(|(card, _)| card.upgrade().is_some_and(|c| c == *widget));
        found.next().map(|(_, entry)| entry.clone())
    }

    /// Give the keyboard to the first card.
    pub fn take_keys(&self) {
        let first = self.cards.borrow().first().and_then(|(card, _)| card.upgrade());
        if let Some(first) = first {
            first.grab_focus();
        }
    }

    /// Fill it from the pins, drives and Favorites; the card with the keyboard keeps it.
    pub fn rebuild<H: Host>(&self, services: &Rc<Services>, host: &Rc<H>) {
        if !self.menu.replace(true) {
            // HomePage.xaml's HomePageContextMenu, on the page (a card has its own)
            let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
            let (weak, page) = (Rc::downgrade(host), self.widget.downgrade());
            secondary.connect_pressed(move |gesture, _, x, y| {
                if let (Some(host), Some(page)) = (weak.upgrade(), page.upgrade()) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    host.home_menu(page.upcast_ref(), x, y);
                }
            });
            self.widget.add_controller(secondary);
        }
        let focused = self.widget.root().and_then(|root| root.focus()).and_then(|focus| self.entry_of(&focus));
        self.fill(services, host);
        if let Some(entry) = focused {
            let kept = self.cards.borrow().iter().find(|(_, e)| *e == entry).and_then(|(card, _)| card.upgrade());
            kept.map_or_else(|| self.take_keys(), |card| _ = card.grab_focus()); // or it is gone: the first
        }
    }

    fn add_widget(
        &self,
        title: &str,
        body: &impl IsA<gtk::Widget>,
        services: &Rc<Services>,
        fold: (&'static str, bool),
    ) {
        self.content.append(&section(title, body, services, fold));
    }

    fn fill<H: Host>(&self, services: &Rc<Services>, host: &Rc<H>) {
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        self.cards.borrow_mut().clear();
        self.drive_meters.borrow_mut().clear();
        let quick = build_quick_access_cards(&self.cards, services, host);
        let options = services.options().clone();
        if options.show_quick_access_widget {
            self.add_widget(
                strings::QUICK_ACCESS,
                &quick,
                services,
                ("quick_access_widget_expanded", options.quick_access_widget_expanded),
            );
        }
        let (drive_cards, needs_async_usage) = self.build_drive_cards(services, host);
        if options.show_drives_widget {
            append_onedrive_card(&self.cards, &drive_cards, services, host);
            self.add_widget(
                strings::DRIVES,
                &drive_cards,
                services,
                ("drives_widget_expanded", options.drives_widget_expanded),
            );
        }
        if needs_async_usage {
            self.refresh_drive_usage();
        }
        let favorites = gtk::Box::new(gtk::Orientation::Vertical, 0);
        favorites.add_css_class("explorer-favorites");
        for uri in services.pins.favorites().unwrap_or_default() {
            let button = favorite_line(&uri, host);
            with_menu(&self.cards, &button, Entry::Favorite(uri.clone()), host);
            favorites.append(&button);
        }
        if options.show_favorites_widget && favorites.first_child().is_some() {
            self.add_widget(
                strings::FAVORITES,
                &favorites,
                services,
                ("favorites_widget_expanded", options.favorites_widget_expanded),
            );
        }
    }

    fn build_drive_cards<H: Host>(&self, services: &Rc<Services>, host: &Rc<H>) -> (gtk::FlowBox, bool) {
        let drive_cards = flow(DRIVES_PER_LINE, false);
        let mut needs_async_usage = false;
        for (index, drive) in services.drives.borrow().iter().enumerate() {
            let mut names: Vec<&str> = drive.icon_names.iter().map(String::as_str).collect();
            names.push("drive-harddisk");
            // Never block the GTK main thread on external USB or network mounts (`H209`): query `/` inline
            // (in-memory VFS, <5 us) and probe all other mounted drives asynchronously via `refresh_drive_usage`.
            let usage = if drive.mount_point.as_deref() == Some(Path::new("/")) {
                let u = drives::statvfs_usage(Path::new("/"));
                if let (Some(uri), Some(val)) = (drive.root.as_ref(), u) {
                    self.usage_cache.borrow_mut().insert(uri.clone(), val);
                }
                u
            } else if let Some(uri) = drive.root.as_deref() {
                needs_async_usage = true;
                self.usage_cache.borrow().get(uri).copied()
            } else {
                None
            };
            let fallback = if usage.is_none() { drive_fallback_metrics(drive) } else { None };
            let metrics = usage.map(usage_metrics).or(fallback);
            let free = metrics.as_ref().map(|(_, label, _)| label.as_str());
            let bar = metrics.as_ref().map(|(share, _, nearly_full)| (*share, *nearly_full));
            let (button, level_bar, detail_lbl) = drive_card(&themed(&names), &drive.display_name(), free, bar);
            self.drive_meters.borrow_mut().push(DriveMeter {
                root: drive.root.clone(),
                mount_point: drive.mount_point.clone(),
                button: button.clone(),
                bar: level_bar,
                detail: detail_lbl,
                last: usage.map(|u| (u.free, u.total)),
            });
            let weak = Rc::downgrade(host);
            button.connect_clicked(move |_| {
                if let Some(host) = weak.upgrade() {
                    host.mount_drive(index, false);
                }
            });
            with_menu(&self.cards, &button, Entry::Drive(index), host);
            append(&drive_cards, &button);
        }
        (drive_cards, needs_async_usage)
    }
}

fn build_quick_access_cards<H: Host>(cards: &Cards, services: &Rc<Services>, host: &Rc<H>) -> gtk::FlowBox {
    let quick = flow(QUICK_PER_LINE, true);
    for pin in services.pins.folders().unwrap_or_default() {
        let file = gio::File::for_uri(&pin.uri);
        let name = pin
            .label
            .clone()
            .unwrap_or_else(|| file.basename().map_or_else(|| pin.uri.clone(), |b| b.to_string_lossy().into_owned()));
        let button = quick_card(&crate::icons::of_folder(&pin.uri), &name, &file.parse_name());
        let (weak, uri) = (Rc::downgrade(host), pin.uri.clone());
        button.connect_clicked(move |_| {
            if let Some(host) = weak.upgrade() {
                host.open(Place::Folder(uri.clone()), false);
            }
        });
        with_menu(cards, &button, Entry::Pinned(pin.uri.clone()), host);
        append(&quick, &button);
    }
    quick
}

/// Append the native Microsoft `OneDrive` cloud drive card alongside local & network drives (`H86`).
fn append_onedrive_card<H: Host>(cards: &Cards, drive_cards: &gtk::FlowBox, services: &Rc<Services>, host: &Rc<H>) {
    let od = services.onedrive_status();
    let od_icon = themed(&["neodesk-onedrive"]);
    let (od_space, od_bar) = match (od.free_bytes, od.total_bytes) {
        (Some(free), Some(total)) if od.connected && total > 0 => {
            let (share, label, nearly_full) = usage_metrics(drives::Usage {
                free,
                total,
                nearly_full: (total.saturating_sub(free) * 10) >= total * 9,
            });
            (format!("{} · {label}", od.message), Some((share, nearly_full)))
        }
        _ => (od.message.clone(), None),
    };
    let (od_button, _, _) = drive_card(&od_icon, &od.account_label, Some(&od_space), od_bar);
    let weak_od = Rc::downgrade(host);
    od_button.connect_clicked(move |_| {
        if let Some(host) = weak_od.upgrade() {
            host.open_onedrive(false);
        }
    });
    with_menu(cards, &od_button, Entry::OneDrive, host);
    append(drive_cards, &od_button);

    // Additional active cloud/backup roots (iCloud Drive, Dropbox, Google Drive, etc., H137).
    for root in services.extra_cloud_roots() {
        let uri = gio::File::for_path(&root.path).uri().to_string();
        let icon = themed(&[root.icon_name.as_str()]);
        let detail = if root.file_count == 1 {
            "Cloud Drive · 1 file".to_owned()
        } else {
            format!("Cloud Drive · {} files", root.file_count)
        };
        let (btn, _, _) = drive_card(&icon, &root.label, Some(&detail), None);
        let (weak, open_uri) = (Rc::downgrade(host), uri.clone());
        btn.connect_clicked(move |_| {
            if let Some(host) = weak.upgrade() {
                host.open(Place::Folder(open_uri.clone()), false);
            }
        });
        with_menu(cards, &btn, Entry::CloudRoot(uri), host);
        append(drive_cards, &btn);
    }
}

/// A Favorite's line on Home (the file at `uri`: its icon, name and folder), opening it with its app.
fn favorite_line<H: Host>(uri: &str, host: &Rc<H>) -> gtk::Button {
    let file = gio::File::for_uri(uri);
    let name = file.basename().map_or_else(|| uri.to_owned(), |b| b.to_string_lossy().into_owned());
    let info = file.query_info("standard::icon", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok();
    let icon = crate::icons::largest(&info.and_then(|i| i.icon()).unwrap_or_else(|| themed(&["text-x-generic"])));
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    line.add_css_class("explorer-favorite");
    let image = gtk::Image::from_gicon(&icon);
    image.set_pixel_size(FAVORITE_ICON);
    let label = gtk::Label::new(Some(&name));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let location = gtk::Label::new(file.parent().map(|p| p.parse_name().to_string()).as_deref());
    location.add_css_class("explorer-card-detail");
    location.set_hexpand(true);
    location.set_xalign(0.0);
    location.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    line.append(&image);
    line.append(&label);
    line.append(&location);
    let button = gtk::Button::builder().child(&line).build();
    button.add_css_class("explorer-favorite-button");
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    let (weak, target) = (Rc::downgrade(host), uri.to_owned());
    button.connect_clicked(move |_| {
        if let Some(host) = weak.upgrade() {
            host.open_file(&target);
        }
    });
    button
}

/// Add `card` to `flow`; the card takes the keyboard, not the cell it is in.
fn append(flow: &gtk::FlowBox, card: &gtk::Button) {
    let cell = gtk::FlowBoxChild::builder().child(card).focusable(false).build();
    flow.append(&cell);
}

/// A widget's cards: `stretch`ed to fill the width (Quick access) or each at its own size (Drives).
fn flow(per_line: u32, stretch: bool) -> gtk::FlowBox {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_max_children_per_line(per_line);
    flow.set_homogeneous(true);
    flow.set_halign(if stretch { gtk::Align::Fill } else { gtk::Align::Start });
    flow.set_hexpand(stretch);
    flow.set_column_spacing(CARD_SPACING);
    flow.set_row_spacing(CARD_SPACING);
    flow.add_css_class("explorer-cards");
    flow
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_metrics_computes_ratio_and_warning_state_accurately() {
        let low = drives::Usage { total: 200_000_000_000, free: 150_000_000_000, nearly_full: false };
        let (share_low, label_low, full_low) = usage_metrics(low);
        assert!((share_low - 0.25).abs() < 1e-6);
        assert!(!full_low);
        assert!(label_low.contains("free of"));

        let high = drives::Usage { total: 200_000_000_000, free: 10_000_000_000, nearly_full: true };
        let (share_high, _, full_high) = usage_metrics(high);
        assert!((share_high - 0.95).abs() < 1e-6);
        assert!(full_high);
    }
}
