// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Windows' Disk Cleanup for one drive (OPS-39, as PROP-04's "Cleanup your drive contents" opens it): "Disk Cleanup
//! for USB DISK (E:)", how much it can free there, the files to delete (the drive's Recycle Bin, thumbnails, week-old
//! temporary files, the cache), each ticked or not with its size, the total gained and the description of the one
//! chosen. OK asks first ("Delete Files"), then deletes on a worker and closes. Only the user's own files are touched
//! ([`neodesk_explorer_core::cleanup`]).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::SystemTime;

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::cleanup::{self, Kind, Place};
use neodesk_explorer_core::drives::DriveInfo;
use neodesk_explorer_core::size;

use crate::services::Services;
use crate::strings;

/// The list's height (Windows' list shows about five rows and scrolls).
const LIST_HEIGHT: i32 = 160;
/// The texts wrap at about the width of Windows' Disk Cleanup (characters), not at their own length.
const TEXT_CHARS: i32 = 60;

/// A kind's name, description and whether Windows ticks it at first (Thumbnails only).
fn about(kind: Kind) -> (&'static str, &'static str, bool) {
    match kind {
        Kind::RecycleBin => (strings::RECYCLE_BIN, strings::CLEANUP_RECYCLE_BIN, false),
        Kind::Thumbnails => (strings::CLEANUP_THUMBNAILS, strings::CLEANUP_THUMBNAILS_ABOUT, true),
        Kind::TemporaryFiles => (strings::CLEANUP_TEMPORARY, strings::CLEANUP_TEMPORARY_ABOUT, false),
        Kind::Cache => (strings::CLEANUP_CACHE, strings::CLEANUP_CACHE_ABOUT, false),
    }
}

fn size_text(bytes: u64) -> String {
    size::size_string(i64::try_from(bytes).unwrap_or(i64::MAX), crate::display::size_unit())
}

/// One row: the place, its check box and its size once counted.
struct Row {
    place: Place,
    check: gtk::CheckButton,
    size: gtk::Label,
    bytes: std::cell::Cell<Option<u64>>,
}

/// The dialog's state.
struct Cleanup {
    rows: Vec<Row>,
    intro: gtk::Label,
    total: gtk::Label,
    drive_name: String,
}

impl Cleanup {
    /// The intro (all that can be freed) and the total (what is ticked), once every size is counted.
    fn show_totals(&self) {
        let sizes: Option<Vec<u64>> = self.rows.iter().map(|row| row.bytes.get()).collect();
        let Some(sizes) = sizes else { return };
        let all: u64 = sizes.iter().sum();
        let ticked: u64 = self.rows.iter().zip(&sizes).filter(|(row, _)| row.check.is_active()).map(|(_, s)| s).sum();
        self.intro.set_text(&strings::with_texts(strings::CLEANUP_INTRO, &[&size_text(all), &self.drive_name]));
        self.total.set_text(&size_text(ticked));
    }
}

/// The list of what can be cleaned up: each place's check box (ticked as Windows ticks it) and its size.
fn list_of(places: Vec<Place>) -> (gtk::ListBox, Vec<Row>) {
    let list = gtk::ListBox::new();
    list.add_css_class("explorer-cleanup-list");
    list.update_property(&[gtk::accessible::Property::Label(strings::CLEANUP_FILES)]);
    let mut rows = Vec::new();
    for place in places {
        let (name, _, ticked) = about(place.kind);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.add_css_class("explorer-cleanup-row");
        let check = gtk::CheckButton::with_label(name);
        check.set_active(ticked);
        check.set_hexpand(true);
        let size = gtk::Label::new(Some(strings::CLEANUP_CALCULATING));
        size.set_xalign(1.0);
        line.append(&check);
        line.append(&size);
        list.append(&line);
        rows.push(Row { place, check, size, bytes: std::cell::Cell::new(None) });
    }
    (list, rows)
}

/// Clean up `drive` over `parent` (the Properties window).
pub fn show(parent: &gtk::Window, services: &Rc<Services>, drive: &DriveInfo) {
    let drive_name = drive.display_name();
    let places = drive.mount_point.as_deref().map_or_else(Vec::new, |point| {
        let owner = cleanup::user();
        owner
            .and_then(|owner| {
                cleanup::places(point, &services.dirs, &cleanup::temporary_folders(), owner, SystemTime::now())
            })
            .unwrap_or_default()
    });
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-cleanup");
    let intro = gtk::Label::new(Some(strings::CLEANUP_CALCULATING));
    intro.set_xalign(0.0);
    crate::views::wraps(&intro);
    intro.set_max_width_chars(TEXT_CHARS);
    body.append(&intro);
    let files = gtk::Label::new(Some(strings::CLEANUP_FILES));
    files.set_xalign(0.0);
    body.append(&files);
    let (list, rows) = list_of(places);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(LIST_HEIGHT)
        .child(&list)
        .build();
    body.append(&scroller);
    let total_line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    total_line.add_css_class("explorer-cleanup-total");
    let total_name = gtk::Label::new(Some(strings::CLEANUP_TOTAL));
    total_name.set_xalign(0.0);
    total_name.set_hexpand(true);
    let total = gtk::Label::new(None);
    total_line.append(&total_name);
    total_line.append(&total);
    body.append(&total_line);
    let heading = gtk::Label::new(Some(strings::CLEANUP_DESCRIPTION));
    heading.set_xalign(0.0);
    heading.add_css_class("explorer-format-field");
    body.append(&heading);
    let description = gtk::Label::new(rows.first().map(|row| about(row.place.kind).1));
    description.set_xalign(0.0);
    crate::views::wraps(&description);
    description.set_max_width_chars(TEXT_CHARS);
    body.append(&description);
    let state = Rc::new(Cleanup { rows, intro, total, drive_name: drive_name.clone() });
    for row in &state.rows {
        let weak = Rc::downgrade(&state);
        row.check.connect_toggled(move |_| {
            if let Some(state) = weak.upgrade() {
                state.show_totals();
            }
        });
    }
    let weak = Rc::downgrade(&state);
    let told = description.downgrade();
    list.connect_row_selected(move |_, row| {
        // Description: what the row chosen is
        let (Some(state), Some(row), Some(description)) = (weak.upgrade(), row, told.upgrade()) else { return };
        let chosen = usize::try_from(row.index()).ok().and_then(|at| state.rows.get(at));
        if let Some(chosen) = chosen {
            description.set_text(about(chosen.place.kind).1);
        }
    });
    if let Some(first) = list.row_at_index(0) {
        list.select_row(Some(&first));
    }
    state.show_totals(); // a drive with nothing to clean up says so at once
    count(&state);
    let title = strings::with_texts(strings::CLEANUP_TITLE, &[&drive_name]);
    let dialog: Rc<RefCell<Option<gtk::Window>>> = Rc::default();
    let asking = Rc::clone(&dialog);
    let window = crate::dialogs::staying(
        parent,
        &title,
        body.upcast_ref(),
        &[(strings::OK, true), (strings::CANCEL, false)],
        move |pressed| {
            if pressed != Some(0) {
                return true;
            }
            if let Some(over) = asking.borrow().clone() {
                ask_and_delete(&over, &state);
            }
            false // it stays while it asks, and closes once the files are deleted
        },
    );
    dialog.replace(Some(window));
}

/// Count each place's size on a worker, shown as each is counted.
fn count(state: &Rc<Cleanup>) {
    let places: Vec<Place> = state.rows.iter().map(|row| row.place.clone()).collect();
    let (sender, mut receiver) = futures_channel::mpsc::unbounded::<(usize, u64)>();
    let cancel = gio::Cancellable::new();
    let stop = cancel.clone();
    std::thread::spawn(move || {
        for (at, place) in places.iter().enumerate() {
            let bytes = place.size(&|| stop.is_cancelled());
            if sender.unbounded_send((at, bytes)).is_err() {
                return; // the dialog was closed
            }
        }
    });
    let weak = Rc::downgrade(state);
    glib::spawn_future_local(async move {
        while let Some((at, bytes)) = receiver.next().await {
            let Some(state) = weak.upgrade() else {
                cancel.cancel();
                return;
            };
            if let Some(row) = state.rows.get(at) {
                row.bytes.set(Some(bytes));
                row.size.set_text(&size_text(bytes));
            }
            state.show_totals();
        }
    });
}

/// "Are you sure you want to permanently delete these files?": on Delete Files, the ticked places are deleted on a
/// worker and the dialog closes; what could not be deleted is told.
fn ask_and_delete(over: &gtk::Window, state: &Rc<Cleanup>) {
    let ticked: Vec<Place> =
        state.rows.iter().filter(|row| row.check.is_active()).map(|row| row.place.clone()).collect();
    if ticked.is_empty() {
        over.close();
        return;
    }
    let over_weak = over.downgrade();
    crate::dialogs::confirm(
        over,
        strings::CLEANUP_NAME,
        strings::CLEANUP_CONFIRM,
        strings::CLEANUP_DELETE,
        move |yes| {
            let Some(over) = over_weak.upgrade().filter(|_| yes) else { return };
            over.set_sensitive(false);
            let places = ticked.clone();
            let (sender, receiver) = futures_channel::oneshot::channel::<Vec<String>>();
            std::thread::spawn(move || {
                let failed: Vec<String> = places
                    .iter()
                    .flat_map(|place| place.delete(&|| false))
                    .map(|(path, err)| format!("{}: {err}", path.display()))
                    .collect();
                let _ = sender.send(failed); // the window is gone: nothing to tell
            });
            let over_weak = over.downgrade();
            glib::spawn_future_local(async move {
                let failed = receiver.await.unwrap_or_default();
                let Some(over) = over_weak.upgrade() else { return };
                let parent = over.transient_for();
                over.close();
                if let (false, Some(parent)) = (failed.is_empty(), parent) {
                    crate::dialogs::tell(&parent, strings::CLEANUP_NAME, &failed.join("\n"));
                }
            });
        },
    );
}
