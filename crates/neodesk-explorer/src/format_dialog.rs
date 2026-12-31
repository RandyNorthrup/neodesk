// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Windows' Format dialog (OPS-38, as PROP-04's "Format drive" opens it): "Format USB DISK (E:)", its capacity, file
//! system (exFAT, FAT32, NTFS, ext4), allocation unit size, volume label and Quick Format, with Start and Close.
//!
//! Start asks first, naming the drive ("WARNING: Formatting will erase ALL data on this disk…"), and formats only on
//! OK. The system drive and a drive holding the running system are refused before anything is asked; a drive that is
//! no block device (a share, a phone) cannot be formatted, which Windows says once it has tried. The format itself is
//! udisks2's, polkit asking for the password ([`crate::udisks`]).

use std::rc::Rc;

use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::drives::{self, DriveInfo};
use neodesk_explorer_core::format::{self, Choices, FileSystem, Refusal};
use neodesk_explorer_core::size;

use crate::services::{Change, Services};
use crate::strings;
use crate::udisks::{self, Formatted};

/// Windows writes allocation sizes from 16 KB up in kilobytes.
const KILOBYTE: u32 = 1024;
const KILOBYTES_FROM: u32 = 16 * KILOBYTE;
/// The progress bar moves this often while the format runs (udisks2 tells no progress).
const PULSE: std::time::Duration = std::time::Duration::from_millis(100);

/// "4096 bytes", "16 kilobytes".
fn unit_name(unit: u32) -> String {
    if unit >= KILOBYTES_FROM {
        strings::with_texts(strings::FORMAT_UNIT_KILOBYTES, &[&(unit / KILOBYTE).to_string()])
    } else {
        strings::with_texts(strings::FORMAT_UNIT_BYTES, &[&unit.to_string()])
    }
}

/// A field: its name above its control.
fn field(body: &gtk::Box, name: &str, control: &(impl IsA<gtk::Widget> + IsA<gtk::Accessible>)) {
    let label = gtk::Label::new(Some(name));
    label.set_xalign(0.0);
    label.add_css_class("explorer-format-field");
    body.append(&label);
    if let Some(dropdown) = control.upcast_ref::<gtk::Widget>().dynamic_cast_ref::<gtk::DropDown>() {
        neodesk_core::a11y::label_dropdown_with(dropdown, &label, None);
    } else {
        control.update_property(&[gtk::accessible::Property::Label(name)]);
    }
    body.append(control);
}

/// The dialog's controls.
struct Form {
    file_system: gtk::DropDown,
    systems: Vec<FileSystem>,
    unit: gtk::DropDown,
    units: Rc<std::cell::RefCell<Vec<u32>>>,
    label: gtk::Entry,
    quick: gtk::CheckButton,
    progress: gtk::ProgressBar,
}

impl Form {
    fn choices(&self) -> Choices {
        let file_system = self.systems.get(self.file_system.selected() as usize).copied().unwrap_or(FileSystem::ExFat);
        // the first choice is "Default allocation size"
        let unit = (self.unit.selected() as usize).checked_sub(1).and_then(|at| self.units.borrow().get(at).copied());
        Choices { file_system, unit, label: self.label.text().to_string(), quick: self.quick.is_active() }
    }

    fn set_busy(&self, busy: bool) {
        for widget in [self.file_system.upcast_ref::<gtk::Widget>(), self.unit.upcast_ref(), self.label.upcast_ref()] {
            widget.set_sensitive(!busy);
        }
        self.quick.set_sensitive(!busy);
    }
}

/// The units of `file_system` in `unit` (Default first), and the label's longest length.
fn offer_units(
    form_unit: &gtk::DropDown,
    units: &Rc<std::cell::RefCell<Vec<u32>>>,
    file_system: FileSystem,
    sector: u32,
) {
    let offered = file_system.allocation_units(sector);
    let names: Vec<String> =
        std::iter::once(strings::FORMAT_DEFAULT_UNIT.to_owned()).chain(offered.iter().map(|u| unit_name(*u))).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    form_unit.set_model(Some(&gtk::StringList::new(&names)));
    form_unit.set_selected(0);
    units.replace(offered);
}

/// Format `drive` over `parent` (the Properties window).
pub fn show(parent: &gtk::Window, services: &Rc<Services>, drive: &DriveInfo) {
    let title = strings::with_texts(strings::FORMAT_TITLE, &[&drive.display_name()]);
    let root = drive.root.as_ref().map(|r| gio::File::for_uri(r));
    let capacity = root.as_ref().and_then(drives::usage).map_or(0, |usage| usage.total);
    let sector = drive.device.as_deref().map_or(format::SECTOR, format::sector_size);
    let (systems, default) = FileSystem::offered(drive.kind, capacity);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-format");
    let capacity_name = size::size_string(i64::try_from(capacity).unwrap_or(i64::MAX), crate::display::size_unit());
    let capacity_choice = gtk::DropDown::from_strings(&[capacity_name.as_str()]);
    field(&body, strings::FORMAT_CAPACITY, &capacity_choice);
    let names: Vec<String> = systems
        .iter()
        .map(|fs| {
            if *fs == default {
                strings::with_texts(strings::FORMAT_DEFAULT, &[fs.name()])
            } else {
                fs.name().to_owned()
            }
        })
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let file_system = gtk::DropDown::from_strings(&names);
    let at_default = systems.iter().position(|fs| *fs == default).unwrap_or(0);
    file_system.set_selected(u32::try_from(at_default).unwrap_or(0));
    field(&body, strings::FORMAT_FILE_SYSTEM, &file_system);
    let unit = gtk::DropDown::from_strings(&[]);
    let units = Rc::new(std::cell::RefCell::new(Vec::new()));
    offer_units(&unit, &units, default, sector);
    field(&body, strings::FORMAT_UNIT, &unit);
    let label = gtk::Entry::new();
    label.add_css_class("explorer-dialog-text");
    label.set_text(&drive.label);
    label.set_max_length(i32::try_from(default.label_limit()).unwrap_or(0));
    field(&body, strings::FORMAT_LABEL, &label);
    let options = gtk::Label::new(Some(strings::FORMAT_OPTIONS));
    options.set_xalign(0.0);
    options.add_css_class("explorer-format-field");
    body.append(&options);
    let quick = gtk::CheckButton::with_label(strings::FORMAT_QUICK);
    quick.set_active(true);
    body.append(&quick);
    let progress = gtk::ProgressBar::new();
    progress.add_css_class("explorer-format-progress");
    body.append(&progress);
    let form = Rc::new(Form { file_system, systems, unit, units, label, quick, progress });
    form.file_system.connect_selected_notify(clone!(
        #[weak]
        form,
        move |choice| {
            let Some(chosen) = form.systems.get(choice.selected() as usize).copied() else { return };
            offer_units(&form.unit, &form.units, chosen, sector);
            form.label.set_max_length(i32::try_from(chosen.label_limit()).unwrap_or(0));
        }
    ));
    let system = drive.mount_point.as_deref() == Some(std::path::Path::new("/"));
    let holds = drive.mount_point.as_deref().is_some_and(|point| drives::holds_system(point, &services.dirs.home));
    let disk = drive.device.as_deref().map(|device| drives::on_system_disk(device, &services.dirs.home));
    // a device that cannot be read is nothing to format
    let refusal = format::refusal(drive, system, holds, matches!(disk, Some(Ok(true))))
        .or_else(|| matches!(disk, Some(Err(_))).then_some(Refusal::NotABlockDevice));
    let (drive, shared, title_shown) = (drive.clone(), Rc::downgrade(services), title.clone());
    let dialog = Rc::new(std::cell::RefCell::new(None::<gtk::Window>));
    let asking = Rc::clone(&dialog);
    let window = crate::dialogs::staying(
        parent,
        &title,
        body.upcast_ref(),
        &[(strings::FORMAT_START, true), (strings::CLOSE_WINDOW, false)],
        move |pressed| {
            if pressed != Some(0) {
                return true; // Close, or the window closed
            }
            let Some(over) = asking.borrow().clone() else { return false };
            start(&over, &form, &drive, refusal, &title_shown, shared.clone());
            false // the dialog stays while Start is asked about and the format runs
        },
    );
    dialog.replace(Some(window));
}

/// Start: refuse the system, ask, then format.
fn start(
    over: &gtk::Window,
    form: &Rc<Form>,
    drive: &DriveInfo,
    refusal: Option<Refusal>,
    title: &str,
    services: std::rc::Weak<Services>,
) {
    if matches!(refusal, Some(Refusal::SystemDrive | Refusal::HoldsSystem)) {
        crate::dialogs::tell(over, title, strings::FORMAT_SYSTEM);
        return;
    }
    if refusal == Some(Refusal::SystemDisk) {
        crate::dialogs::tell(over, title, strings::FORMAT_SYSTEM_DISK);
        return;
    }
    let (over_weak, form, device, title_shown) =
        (over.downgrade(), Rc::clone(form), drive.device.clone(), title.to_owned());
    crate::dialogs::confirm(over, title, strings::FORMAT_WARNING, strings::OK, move |ok| {
        let Some(over) = over_weak.upgrade().filter(|_| ok) else { return }; // Cancel: nothing is done
        let Some(device) = device.clone().filter(|_| refusal.is_none()) else {
            crate::dialogs::tell(&over, &title_shown, strings::FORMAT_FAILED);
            return;
        };
        run(&over, &form, device, &title_shown, services.clone());
    });
}

/// Format `device` as the form says, the form held still and the bar moving until udisks2 answers.
fn run(
    over: &gtk::Window,
    form: &Rc<Form>,
    device: std::path::PathBuf,
    title: &str,
    services: std::rc::Weak<Services>,
) {
    form.set_busy(true);
    let pulsing = glib::timeout_add_local(
        PULSE,
        clone!(
            #[weak]
            form,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                form.progress.pulse();
                glib::ControlFlow::Continue
            }
        ),
    );
    let (over_weak, form, title, choices) = (over.downgrade(), Rc::clone(form), title.to_owned(), form.choices());
    glib::spawn_future_local(async move {
        let home = services.upgrade().map_or_default(|services| services.dirs.home.clone());
        let outcome = udisks::format(device, choices, home).await;
        pulsing.remove();
        form.set_busy(false);
        form.progress.set_fraction(if outcome == Formatted::Done { 1.0 } else { 0.0 });
        if let Some(services) = services.upgrade() {
            services.refresh_drives();
            services.notify(Change::Drives);
        }
        let Some(over) = over_weak.upgrade() else { return };
        match outcome {
            Formatted::Done => crate::dialogs::tell(&over, &title, strings::FORMAT_COMPLETE),
            Formatted::Needs(program) => {
                crate::dialogs::tell(&over, &title, &strings::with_texts(strings::FORMAT_NEEDS, &[&program]));
            }
            Formatted::Failed(why) => {
                crate::dialogs::tell(&over, &title, &format!("{}\n{why}", strings::FORMAT_FAILED));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::unit_name;

    #[test]
    fn sizes_are_named_as_windows_names_them() {
        assert_eq!(unit_name(512), "512 bytes");
        assert_eq!(unit_name(8192), "8192 bytes");
        assert_eq!(unit_name(16 * 1024), "16 kilobytes");
        assert_eq!(unit_name(32 * 1024 * 1024), "32768 kilobytes");
    }
}
