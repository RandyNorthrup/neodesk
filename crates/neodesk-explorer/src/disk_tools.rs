// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! 1-click disk imaging and cloning dialogs for File Explorer (`H81`):
//! - **Write / Clone Image to Disk…** (`neodesk-helper image-write <image> <target_dev>`)
//! - **Create Drive Image…** (`neodesk-helper image-create <source_dev> <output_file>`)
//! - **Clone Drive to Another Disk…** (`neodesk-helper disk-clone <source_dev> <target_dev>`)
//!
//! All privileged block I/O runs through `pkexec /usr/lib/neodesk/neodesk-helper` with live JSON progress streaming;
//! the running OS system disk is excluded from target selection AND strictly refused inside `neodesk-helper`.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;

use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::drives::{self, DriveInfo, TargetDisk};
use neodesk_explorer_core::size;

use crate::services::{Change, Services};
use crate::strings;

const HELPER_PATH: &str = "/usr/lib/neodesk/neodesk-helper";

#[derive(Debug, Clone)]
enum StreamEvent {
    Progress { percent: f64, done_bytes: u64, total_bytes: u64, mb_per_sec: f64 },
    Finished(Result<(), String>),
}

struct HelperJob {
    title: String,
    subcommand: &'static str,
    arg1: PathBuf,
    arg2: PathBuf,
    progress: gtk::ProgressBar,
    status: gtk::Label,
    busy: Rc<Cell<bool>>,
    controls: Vec<gtk::Widget>,
    services: std::rc::Weak<Services>,
    success_message: String,
}

fn format_bytes(bytes: u64) -> String {
    size::size_string(i64::try_from(bytes).unwrap_or(i64::MAX), crate::display::size_unit())
}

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

fn info_row(body: &gtk::Box, name: &str, value: &str) {
    let text = gtk::Label::builder()
        .label(value)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .selectable(true)
        .build();
    field(body, name, &text);
}

fn build_progress_widgets(body: &gtk::Box, initial_status: &str) -> (gtk::ProgressBar, gtk::Label) {
    let progress = gtk::ProgressBar::new();
    progress.add_css_class("explorer-format-progress");
    body.append(&progress);

    let status = gtk::Label::builder().label(initial_status).xalign(0.0).build();
    status.add_css_class("explorer-format-field");
    body.append(&status);
    (progress, status)
}

fn build_target_dropdown(body: &gtk::Box, label: &str, targets: &[TargetDisk], empty_msg: &str) -> gtk::DropDown {
    let labels: Vec<String> =
        if targets.is_empty() { vec![empty_msg.to_owned()] } else { targets.iter().map(format_target_disk).collect() };
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let dropdown = gtk::DropDown::from_strings(&refs);
    dropdown.set_sensitive(!targets.is_empty());
    field(body, label, &dropdown);
    dropdown
}

fn sanitize_filename(label: &str) -> String {
    let cleaned: String = label
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() { "Drive_Backup".to_owned() } else { trimmed.to_owned() }
}

fn default_image_destination(services: &Services, drive: &DriveInfo) -> PathBuf {
    let desktop = services.dirs.home.join("Desktop");
    let downloads = services.dirs.home.join("Downloads");
    let folder = if desktop.is_dir() {
        desktop
    } else if downloads.is_dir() {
        downloads
    } else {
        services.dirs.home.clone()
    };
    folder.join(format!("{}.img", sanitize_filename(&drive.label)))
}

fn format_target_disk(disk: &TargetDisk) -> String {
    let kind = if disk.removable { "Removable" } else { "Disk" };
    format!("{} · {} ({kind} · {})", disk.model, format_bytes(disk.size_bytes), disk.device.display())
}

fn spawn_helper_worker(
    subcommand: &'static str,
    arg1: PathBuf,
    arg2: PathBuf,
    tx: futures_channel::mpsc::UnboundedSender<StreamEvent>,
) {
    std::thread::spawn(move || {
        let mut child = match Command::new("/usr/bin/pkexec")
            .arg(HELPER_PATH)
            .arg(subcommand)
            .arg(&arg1)
            .arg(&arg2)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(err) => {
                let _ = tx.unbounded_send(StreamEvent::Finished(Err(format!("Could not launch helper: {err}"))));
                return;
            }
        };

        let stderr_handle = child.stderr.take().map(|err_pipe| {
            std::thread::spawn(move || {
                let mut text = String::new();
                let mut reader = BufReader::new(err_pipe);
                let _ = std::io::Read::read_to_string(&mut reader, &mut text);
                text
            })
        });

        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                    let percent = val.get("percent").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
                    let done_bytes = val.get("bytes_done").and_then(serde_json::Value::as_u64).unwrap_or(0);
                    let total_bytes = val.get("bytes_total").and_then(serde_json::Value::as_u64).unwrap_or(0);
                    let mb_per_sec = val.get("mb_per_sec").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
                    let _ = tx.unbounded_send(StreamEvent::Progress { percent, done_bytes, total_bytes, mb_per_sec });
                }
            }
        }

        let status = child.wait();
        let stderr_text = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();
        let result = match status {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => {
                let msg = stderr_text.trim();
                if msg.is_empty() {
                    Err(format!("Operation canceled or failed (exit {}).", s.code().unwrap_or(1)))
                } else {
                    Err(msg.strip_prefix("neodesk-helper: ").unwrap_or(msg).to_owned())
                }
            }
            Err(err) => Err(err.to_string()),
        };
        let _ = tx.unbounded_send(StreamEvent::Finished(result));
    });
}

fn run_helper_streaming(over: &gtk::Window, job: HelperJob) {
    job.busy.set(true);
    for w in &job.controls {
        w.set_sensitive(false);
    }
    job.progress.set_fraction(0.0);
    job.status.set_label("Waiting for authorization…");

    let (tx, mut rx) = futures_channel::mpsc::unbounded::<StreamEvent>();
    spawn_helper_worker(job.subcommand, job.arg1, job.arg2, tx);

    let over_weak = over.downgrade();
    glib::spawn_future_local(async move {
        while let Some(ev) = rx.next().await {
            match ev {
                StreamEvent::Progress { percent, done_bytes, total_bytes, mb_per_sec } => {
                    job.progress.set_fraction((percent / 100.0).clamp(0.0, 1.0));
                    job.status.set_label(&format!(
                        "{percent:.1}% · {} / {} · {mb_per_sec:.1} MB/s",
                        format_bytes(done_bytes),
                        format_bytes(total_bytes)
                    ));
                }
                StreamEvent::Finished(res) => {
                    job.busy.set(false);
                    for w in &job.controls {
                        w.set_sensitive(true);
                    }
                    if let Some(services) = job.services.upgrade() {
                        services.refresh_drives();
                        services.notify(Change::Drives);
                    }
                    match res {
                        Ok(()) => {
                            job.progress.set_fraction(1.0);
                            job.status.set_label("Completed cleanly.");
                            if let Some(over) = over_weak.upgrade() {
                                crate::dialogs::tell(&over, &job.title, &job.success_message);
                            }
                        }
                        Err(why) => {
                            job.progress.set_fraction(0.0);
                            job.status.set_label("Operation stopped.");
                            if let Some(over) = over_weak.upgrade() {
                                crate::dialogs::tell(&over, &job.title, &why);
                            }
                        }
                    }
                }
            }
        }
    });
}

fn wire_save_picker(button: &gtk::Button, entry: &gtk::Entry, dialog: &Rc<RefCell<Option<gtk::Window>>>) {
    let entry_c = entry.clone();
    let dialog_c = Rc::clone(dialog);
    button.connect_clicked(move |_| {
        let current = PathBuf::from(entry_c.text().as_str());
        let chooser = gtk::FileDialog::builder().title("Save Drive Image As").build();
        if let Some(parent_dir) = current.parent().filter(|p| p.is_dir()) {
            chooser.set_initial_folder(Some(&gio::File::for_path(parent_dir)));
        }
        if let Some(name) = current.file_name().and_then(|n| n.to_str()) {
            chooser.set_initial_name(Some(name));
        }
        let parent_win = dialog_c.borrow().clone();
        let entry_weak = entry_c.downgrade();
        chooser.save(parent_win.as_ref(), gio::Cancellable::NONE, move |res| {
            if let (Ok(file), Some(entry)) = (res, entry_weak.upgrade())
                && let Some(path) = file.path()
            {
                entry.set_text(&path.to_string_lossy());
            }
        });
    });
}

/// 1-step dialog to write/flash a disk image (`.iso`, `.img`, `.raw`, `.udf`, `.dmg`) onto a non-system disk.
pub fn show_write_image(parent: &gtk::Window, services: &Rc<Services>, image_path: PathBuf) {
    let title = "Write Image to Disk";
    let image_size = std::fs::metadata(&image_path).map_or(0, |m| m.len());
    let file_name =
        image_path.file_name().map_or_else(|| image_path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let targets = drives::list_target_disks(&services.dirs.home);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
    body.add_css_class("explorer-format");
    info_row(&body, "Source image", &format!("{file_name} ({})", format_bytes(image_size)));
    let dropdown = build_target_dropdown(
        &body,
        "Target disk (system disk is protected)",
        &targets,
        "No removable or secondary disks connected",
    );
    let (progress, status) = build_progress_widgets(&body, "Select a target disk and click Write Image.");

    let busy = Rc::new(Cell::new(false));
    let dialog = Rc::new(RefCell::new(None::<gtk::Window>));
    let asking = Rc::clone(&dialog);
    let shared = Rc::downgrade(services);
    let window = crate::dialogs::staying(
        parent,
        title,
        body.upcast_ref(),
        &[("Write Image", true), (strings::CLOSE_WINDOW, false)],
        move |pressed| {
            if pressed != Some(0) {
                return !busy.get();
            }
            if busy.get() {
                return false;
            }
            let Some(over) = asking.borrow().clone() else { return false };
            let Some(target) = targets.get(dropdown.selected() as usize).cloned() else {
                crate::dialogs::tell(&over, title, "Connect a removable USB drive or secondary disk first.");
                return false;
            };
            if target.size_bytes < image_size {
                crate::dialogs::tell(
                    &over,
                    title,
                    &format!(
                        "{} ({}) is smaller than {} ({}). Choose a larger target disk.",
                        target.model,
                        format_bytes(target.size_bytes),
                        file_name,
                        format_bytes(image_size)
                    ),
                );
                return false;
            }
            let over_weak = over.downgrade();
            let image_clone = image_path.clone();
            let progress_c = progress.clone();
            let status_c = status.clone();
            let busy_c = Rc::clone(&busy);
            let dropdown_w = dropdown.clone().upcast::<gtk::Widget>();
            let shared_c = shared.clone();
            let target_desc = format_target_disk(&target);
            let confirm_msg = format!(
                "WARNING: Writing {file_name} will permanently erase ALL data and partitions on:\n\n{target_desc}\n\nContinue?"
            );
            let success_msg = format!("{file_name} was written and synced cleanly to {target_desc}.");
            crate::dialogs::confirm(&over, title, &confirm_msg, "Write Image", move |ok| {
                let Some(over) = over_weak.upgrade().filter(|_| ok) else { return };
                run_helper_streaming(
                    &over,
                    HelperJob {
                        title: title.to_owned(),
                        subcommand: "image-write",
                        arg1: image_clone.clone(),
                        arg2: target.device.clone(),
                        progress: progress_c.clone(),
                        status: status_c.clone(),
                        busy: Rc::clone(&busy_c),
                        controls: vec![dropdown_w.clone()],
                        services: shared_c.clone(),
                        success_message: success_msg.clone(),
                    },
                );
            });
            false
        },
    );
    dialog.replace(Some(window));
}

/// 1-step dialog to create a raw `.img` disk image from any block-backed drive or whole disk.
pub fn show_create_image(parent: &gtk::Window, services: &Rc<Services>, drive: &DriveInfo) {
    let title = format!("Create Image of {}", drive.display_name());
    let Some(part_dev) = drive.device.clone() else {
        crate::dialogs::tell(parent, &title, "This drive is not backed by a local block device.");
        return;
    };
    let whole_dev = drives::whole_disk_of(&part_dev).filter(|w| w != &part_dev);
    let part_size = drive.block_size_bytes.unwrap_or(0);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
    body.add_css_class("explorer-format");
    info_row(
        &body,
        "Source drive",
        &format!("{} · {} ({})", drive.display_name(), part_dev.display(), format_bytes(part_size)),
    );
    let whole_toggle = whole_dev.as_ref().map(|w| {
        let cb = gtk::CheckButton::with_label(&format!("Include full disk partition table ({})", w.display()));
        body.append(&cb);
        cb
    });

    let dest_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let dest_entry = gtk::Entry::new();
    dest_entry.set_hexpand(true);
    dest_entry.add_css_class("explorer-dialog-text");
    dest_entry.set_text(&default_image_destination(services, drive).to_string_lossy());
    let browse_btn = gtk::Button::with_label("Browse…");
    dest_row.append(&dest_entry);
    dest_row.append(&browse_btn);
    field(&body, "Save image as", &dest_row);

    let (progress, status) = build_progress_widgets(&body, "Ready to create raw .img backup.");
    let busy = Rc::new(Cell::new(false));
    let dialog = Rc::new(RefCell::new(None::<gtk::Window>));
    wire_save_picker(&browse_btn, &dest_entry, &dialog);

    let asking = Rc::clone(&dialog);
    let shared = Rc::downgrade(services);
    let title_owned = title.clone();
    let window = crate::dialogs::staying(
        parent,
        &title,
        body.upcast_ref(),
        &[("Create Image", true), (strings::CLOSE_WINDOW, false)],
        move |pressed| {
            if pressed != Some(0) {
                return !busy.get();
            }
            if busy.get() {
                return false;
            }
            let Some(over) = asking.borrow().clone() else { return false };
            let out_raw = dest_entry.text().trim().to_owned();
            if out_raw.is_empty() {
                crate::dialogs::tell(&over, &title_owned, "Choose a destination file name for the disk image.");
                return false;
            }
            let out_path = PathBuf::from(&out_raw);
            let src_dev = if whole_toggle.as_ref().is_some_and(gtk::CheckButton::is_active) {
                whole_dev.clone().unwrap_or_else(|| part_dev.clone())
            } else {
                part_dev.clone()
            };
            let mut controls: Vec<gtk::Widget> = vec![dest_entry.clone().upcast(), browse_btn.clone().upcast()];
            if let Some(ref cb) = whole_toggle {
                controls.push(cb.clone().upcast());
            }
            let success_message = format!("Drive image saved cleanly to {}.", out_path.display());
            run_helper_streaming(
                &over,
                HelperJob {
                    title: title_owned.clone(),
                    subcommand: "image-create",
                    arg1: src_dev,
                    arg2: out_path,
                    progress: progress.clone(),
                    status: status.clone(),
                    busy: Rc::clone(&busy),
                    controls,
                    services: shared.clone(),
                    success_message,
                },
            );
            false
        },
    );
    dialog.replace(Some(window));
}

/// 1-step dialog to clone a drive or entire disk directly onto another non-system disk.
pub fn show_clone_drive(parent: &gtk::Window, services: &Rc<Services>, drive: &DriveInfo) {
    let title = format!("Clone {}", drive.display_name());
    let Some(part_dev) = drive.device.clone() else {
        crate::dialogs::tell(parent, &title, "This drive is not backed by a local block device.");
        return;
    };
    let source_whole = drives::whole_disk_of(&part_dev);
    let whole_dev = source_whole.clone().filter(|w| w != &part_dev);
    let part_size = drive.block_size_bytes.unwrap_or(0);
    let targets: Vec<TargetDisk> = drives::list_target_disks(&services.dirs.home)
        .into_iter()
        .filter(|t| t.device != part_dev && source_whole.as_ref().is_none_or(|w| w != &t.device))
        .collect();

    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
    body.add_css_class("explorer-format");
    info_row(
        &body,
        "Source drive",
        &format!("{} · {} ({})", drive.display_name(), part_dev.display(), format_bytes(part_size)),
    );
    let whole_toggle = whole_dev.as_ref().map(|w| {
        let cb = gtk::CheckButton::with_label(&format!("Clone full disk including partition table ({})", w.display()));
        cb.set_active(true);
        body.append(&cb);
        cb
    });
    let dropdown = build_target_dropdown(
        &body,
        "Destination disk (system & source disks protected)",
        &targets,
        "No other non-system disks connected",
    );
    let (progress, status) = build_progress_widgets(&body, "Select a destination disk and click Clone Drive.");

    let busy = Rc::new(Cell::new(false));
    let dialog = Rc::new(RefCell::new(None::<gtk::Window>));
    let asking = Rc::clone(&dialog);
    let shared = Rc::downgrade(services);
    let title_owned = title.clone();
    let drive_name = drive.display_name();
    let window = crate::dialogs::staying(
        parent,
        &title,
        body.upcast_ref(),
        &[("Clone Drive", true), (strings::CLOSE_WINDOW, false)],
        move |pressed| {
            if pressed != Some(0) {
                return !busy.get();
            }
            if busy.get() {
                return false;
            }
            let Some(over) = asking.borrow().clone() else { return false };
            let Some(target) = targets.get(dropdown.selected() as usize).cloned() else {
                crate::dialogs::tell(&over, &title_owned, "Connect a second non-system disk to clone onto.");
                return false;
            };
            let src_dev = if whole_toggle.as_ref().is_some_and(gtk::CheckButton::is_active) {
                whole_dev.clone().unwrap_or_else(|| part_dev.clone())
            } else {
                part_dev.clone()
            };
            let over_weak = over.downgrade();
            let progress_c = progress.clone();
            let status_c = status.clone();
            let busy_c = Rc::clone(&busy);
            let mut controls: Vec<gtk::Widget> = vec![dropdown.clone().upcast()];
            if let Some(ref cb) = whole_toggle {
                controls.push(cb.clone().upcast());
            }
            let shared_c = shared.clone();
            let title_c = title_owned.clone();
            let target_desc = format_target_disk(&target);
            let confirm_msg = format!(
                "WARNING: Cloning {drive_name} ({}) will permanently erase ALL data on:\n\n{target_desc}\n\nContinue?",
                src_dev.display()
            );
            let success_msg = format!("{drive_name} was cloned and synced cleanly to {target_desc}.");
            crate::dialogs::confirm(&over, &title_owned, &confirm_msg, "Clone Drive", move |ok| {
                let Some(over) = over_weak.upgrade().filter(|_| ok) else { return };
                run_helper_streaming(
                    &over,
                    HelperJob {
                        title: title_c.clone(),
                        subcommand: "disk-clone",
                        arg1: src_dev.clone(),
                        arg2: target.device.clone(),
                        progress: progress_c.clone(),
                        status: status_c.clone(),
                        busy: Rc::clone(&busy_c),
                        controls: controls.clone(),
                        services: shared_c.clone(),
                        success_message: success_msg.clone(),
                    },
                );
            });
            false
        },
    );
    dialog.replace(Some(window));
}
