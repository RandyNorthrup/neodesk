// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Additional Properties pages for File Explorer:
//! - **Permissions / Security (PROP-11)**: POSIX owner, group, octal/symbolic mode, and interactive Read/Write/Execute
//!   toggles applied on Save.
//! - **Hashes (PROP-14)**: background streaming SHA-256, SHA-1, MD5, and SHA-512 digests with one-click copy and
//!   expected-checksum verification.

use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::general_page::Page;
use crate::strings;

/// Streaming buffer size for background digest calculation (64 KiB).
const HASH_CHUNK_BYTES: usize = 64 * 1024;

/// Computed cryptographic digests for a single local file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHashes {
    /// Hex-encoded SHA-256 digest (lowercase).
    pub sha256: String,
    /// Hex-encoded SHA-1 digest (lowercase).
    pub sha1: String,
    /// Hex-encoded MD5 digest (lowercase).
    pub md5: String,
    /// Hex-encoded SHA-512 digest (lowercase).
    pub sha512: String,
}

impl FileHashes {
    /// Return the algorithm name whose digest matches `candidate` (case-insensitive, ignoring surrounding spaces).
    #[must_use]
    pub fn matching_algorithm(&self, candidate: &str) -> Option<&'static str> {
        let needle = candidate.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        if needle == self.sha256 {
            Some("SHA-256")
        } else if needle == self.sha1 {
            Some("SHA-1")
        } else if needle == self.md5 {
            Some("MD5")
        } else if needle == self.sha512 {
            Some("SHA-512")
        } else {
            None
        }
    }
}

/// Stream `path` once and compute SHA-256, SHA-1, MD5, and SHA-512 digests simultaneously.
///
/// # Errors
/// Returns a readable error message if `path` cannot be opened or read.
pub fn compute_hashes(path: &Path) -> Result<FileHashes, String> {
    let mut file = File::open(path).map_err(|err| format!("Could not open file: {err}"))?;
    let mut sha256 =
        glib::Checksum::new(glib::ChecksumType::Sha256).ok_or_else(|| "SHA-256 checksum unavailable".to_owned())?;
    let mut sha1 =
        glib::Checksum::new(glib::ChecksumType::Sha1).ok_or_else(|| "SHA-1 checksum unavailable".to_owned())?;
    let mut md5 = glib::Checksum::new(glib::ChecksumType::Md5).ok_or_else(|| "MD5 checksum unavailable".to_owned())?;
    let mut sha512 =
        glib::Checksum::new(glib::ChecksumType::Sha512).ok_or_else(|| "SHA-512 checksum unavailable".to_owned())?;

    let mut buf = vec![0_u8; HASH_CHUNK_BYTES];
    loop {
        let read = file.read(&mut buf).map_err(|err| format!("Could not read file: {err}"))?;
        if read == 0 {
            break;
        }
        let slice = &buf[..read];
        sha256.update(slice);
        sha1.update(slice);
        md5.update(slice);
        sha512.update(slice);
    }

    Ok(FileHashes {
        sha256: sha256.string().unwrap_or_default(),
        sha1: sha1.string().unwrap_or_default(),
        md5: md5.string().unwrap_or_default(),
        sha512: sha512.string().unwrap_or_default(),
    })
}

/// Format a POSIX permission mode as `0755 (-rwxr-xr-x)` (or `drwxr-xr-x` for directories).
#[must_use]
pub fn format_posix_mode(mode: u32, is_dir: bool) -> String {
    let bits = mode & 0o777;
    let mut sym = String::with_capacity(10);
    sym.push(if is_dir { 'd' } else { '-' });
    for shift in [6_u32, 3, 0] {
        let triad = (bits >> shift) & 0o7;
        sym.push(if triad & 0o4 != 0 { 'r' } else { '-' });
        sym.push(if triad & 0o2 != 0 { 'w' } else { '-' });
        sym.push(if triad & 0o1 != 0 { 'x' } else { '-' });
    }
    format!("{bits:04o} ({sym})")
}

/// Resolve a numeric UID or GID against `/etc/passwd` or `/etc/group` text.
#[must_use]
pub fn resolve_name_by_id(contents: &str, id: u32) -> Option<String> {
    let target = id.to_string();
    for line in contents.lines() {
        let mut fields = line.split(':');
        let Some(name) = fields.next().filter(|s| !s.is_empty() && !s.starts_with('#')) else { continue };
        let _passwd = fields.next();
        let Some(num) = fields.next() else { continue };
        if num == target {
            return Some(name.to_owned());
        }
    }
    None
}

fn format_identity(etc_file: &str, id: u32) -> String {
    fs::read_to_string(etc_file)
        .ok()
        .and_then(|text| resolve_name_by_id(&text, id))
        .map_or_else(|| format!("{id}"), |name| format!("{name} ({id})"))
}

fn property_card(page: &gtk::Box, child: &impl IsA<gtk::Widget>) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("explorer-properties-card");
    card.append(child);
    page.append(&card);
}

fn name_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("explorer-property-name");
    label
}

fn value_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_selectable(true);
    crate::views::wraps(&label);
    label.set_hexpand(true);
    label.add_css_class("explorer-property-value");
    label
}

fn scrolled_page(content: &gtk::Box) -> gtk::Widget {
    content.add_css_class("explorer-properties-page");
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .hexpand(true)
        .child(content)
        .build();
    scrolled.upcast()
}

fn build_exec_toggle(
    original_mode: u32,
    mode_state: &Rc<Cell<u32>>,
    dirty: &Rc<Cell<bool>>,
    syncing: &Rc<Cell<bool>>,
    mode_label: &gtk::Label,
    owner_exec_box: &Rc<RefCell<Option<gtk::CheckButton>>>,
    quick_exec_box: &Rc<RefCell<Option<gtk::CheckButton>>>,
) -> gtk::CheckButton {
    let exec_toggle = gtk::CheckButton::with_label("Allow executing file as program");
    exec_toggle.set_active(original_mode & 0o100 != 0);
    quick_exec_box.replace(Some(exec_toggle.clone()));
    let state = Rc::clone(mode_state);
    let dirty_flag = Rc::clone(dirty);
    let sync_flag = Rc::clone(syncing);
    let mode_lbl = mode_label.clone();
    let owner_exec = Rc::clone(owner_exec_box);
    exec_toggle.connect_toggled(move |btn| {
        if sync_flag.get() {
            return;
        }
        let next = if btn.is_active() { state.get() | 0o100 } else { state.get() & !0o100 };
        state.set(next);
        dirty_flag.set(true);
        mode_lbl.set_text(&format_posix_mode(next, false));
        if let Some(cb) = owner_exec.borrow().as_ref() {
            sync_flag.set(true);
            cb.set_active(btn.is_active());
            sync_flag.set(false);
        }
    });
    exec_toggle
}

/// Permissions / Security page (PROP-11) for one local file or directory.
#[must_use]
pub fn security_page(path: PathBuf, is_dir: bool) -> Page {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let Ok(meta) = fs::metadata(&path) else {
        let msg = value_label("Unable to read file permissions.");
        property_card(&page, &msg);
        return Page { widget: scrolled_page(&page), save: Box::new(|| {}) };
    };

    let original_mode = meta.mode();
    let mode_state = Rc::new(Cell::new(original_mode));
    let dirty = Rc::new(Cell::new(false));
    let syncing = Rc::new(Cell::new(false));

    let info_grid = gtk::Grid::new();
    info_grid.add_css_class("explorer-properties");
    info_grid.attach(&name_label("Owner:"), 0, 0, 1, 1);
    info_grid.attach(&value_label(&format_identity("/etc/passwd", meta.uid())), 1, 0, 1, 1);
    info_grid.attach(&name_label("Group:"), 0, 1, 1, 1);
    info_grid.attach(&value_label(&format_identity("/etc/group", meta.gid())), 1, 1, 1, 1);
    info_grid.attach(&name_label("Mode:"), 0, 2, 1, 1);
    let mode_label = value_label(&format_posix_mode(original_mode, is_dir));
    info_grid.attach(&mode_label, 1, 2, 1, 1);
    property_card(&page, &info_grid);

    let matrix = gtk::Grid::new();
    matrix.add_css_class("explorer-properties");
    matrix.set_column_spacing(16);
    matrix.set_row_spacing(8);
    for (col, heading) in [(1, "Read"), (2, "Write"), (3, "Execute")] {
        let lbl = name_label(heading);
        lbl.set_halign(gtk::Align::Center);
        matrix.attach(&lbl, col, 0, 1, 1);
    }

    let owner_exec_box: Rc<RefCell<Option<gtk::CheckButton>>> = Rc::new(RefCell::new(None));
    let quick_exec_box: Rc<RefCell<Option<gtk::CheckButton>>> = Rc::new(RefCell::new(None));

    let roles = [("Owner", 6_u32, 1_i32), ("Group", 3_u32, 2_i32), ("Others", 0_u32, 3_i32)];
    for (role_name, shift, row) in roles {
        matrix.attach(&name_label(role_name), 0, row, 1, 1);
        for (col, bit_mask, perm_name) in [(1, 0o4_u32, "Read"), (2, 0o2_u32, "Write"), (3, 0o1_u32, "Execute")] {
            let bit = bit_mask << shift;
            let check = gtk::CheckButton::new();
            check.set_halign(gtk::Align::Center);
            check.set_active(original_mode & bit != 0);
            check.update_property(&[gtk::accessible::Property::Label(&format!("{role_name} {perm_name}"))]);
            if shift == 6 && bit_mask == 0o1 {
                owner_exec_box.replace(Some(check.clone()));
            }
            let state = Rc::clone(&mode_state);
            let dirty_flag = Rc::clone(&dirty);
            let sync_flag = Rc::clone(&syncing);
            let mode_lbl = mode_label.clone();
            let quick_ref = Rc::clone(&quick_exec_box);
            check.connect_toggled(move |btn| {
                if sync_flag.get() {
                    return;
                }
                let next = if btn.is_active() { state.get() | bit } else { state.get() & !bit };
                state.set(next);
                dirty_flag.set(true);
                mode_lbl.set_text(&format_posix_mode(next, is_dir));
                if bit == 0o100
                    && let Some(quick) = quick_ref.borrow().as_ref()
                {
                    sync_flag.set(true);
                    quick.set_active(btn.is_active());
                    sync_flag.set(false);
                }
            });
            matrix.attach(&check, col, row, 1, 1);
        }
    }
    property_card(&page, &matrix);

    if !is_dir {
        let exec_toggle = build_exec_toggle(
            original_mode,
            &mode_state,
            &dirty,
            &syncing,
            &mode_label,
            &owner_exec_box,
            &quick_exec_box,
        );
        property_card(&page, &exec_toggle);
    }

    let save_path = path;
    let save_state = Rc::clone(&mode_state);
    let save_dirty = Rc::clone(&dirty);
    let save = Box::new(move || {
        if !save_dirty.get() {
            return;
        }
        let target_mode = save_state.get();
        if let Err(err) = fs::set_permissions(&save_path, fs::Permissions::from_mode(target_mode)) {
            glib::g_warning!("neodesk-explorer", "could not update permissions for {}: {err}", save_path.display());
        }
    });

    Page { widget: scrolled_page(&page), save }
}

/// Hashes page (PROP-14) for one local regular file: streams SHA-256, SHA-1, MD5, and SHA-512 on a worker thread
/// with 1-click Copy buttons and an interactive expected-hash verifier.
#[must_use]
pub fn hashes_page(path: PathBuf) -> Page {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let computed: Rc<RefCell<Option<FileHashes>>> = Rc::new(RefCell::new(None));

    // Verify / compare box at top so users can paste any expected checksum immediately.
    let verify_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    verify_box.append(&name_label("Compare checksum"));
    let verify_entry = gtk::Entry::builder()
        .placeholder_text("Paste expected SHA-256, SHA-1, MD5, or SHA-512 hash…")
        .hexpand(true)
        .build();
    verify_entry.update_property(&[gtk::accessible::Property::Label("Compare checksum")]);
    let verify_status = gtk::Label::new(Some("Calculating cryptographic hashes…"));
    verify_status.set_xalign(0.0);
    verify_status.add_css_class("explorer-property-name");
    verify_box.append(&verify_entry);
    verify_box.append(&verify_status);
    property_card(&page, &verify_box);

    let update_verify_status = {
        let computed_ref = Rc::clone(&computed);
        let status_lbl = verify_status.clone();
        let entry_ref = verify_entry.clone();
        Rc::new(move || {
            let guard = computed_ref.borrow();
            let Some(hashes) = guard.as_ref() else {
                return;
            };
            let text = entry_ref.text();
            if text.trim().is_empty() {
                status_lbl.set_text("All hashes computed.");
            } else if let Some(algo) = hashes.matching_algorithm(&text) {
                status_lbl.set_text(&format!("Matches {algo}"));
            } else {
                status_lbl.set_text("Does not match any hash");
            }
        })
    };
    {
        let updater = Rc::clone(&update_verify_status);
        verify_entry.connect_changed(move |_| updater());
    }

    let mut rows: Vec<(&'static str, gtk::Label, gtk::Button)> = Vec::with_capacity(4);
    for algo in ["SHA-256", "SHA-1", "MD5", "SHA-512"] {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = name_label(algo);
        title.set_hexpand(true);
        let copy_btn = gtk::Button::with_label(strings::COPY);
        copy_btn.set_sensitive(false);
        copy_btn.update_property(&[gtk::accessible::Property::Label(&format!("Copy {algo}"))]);
        header.append(&title);
        header.append(&copy_btn);
        let digest = value_label("Calculating…");
        row.append(&header);
        row.append(&digest);
        property_card(&page, &row);
        rows.push((algo, digest, copy_btn));
    }

    let (tx, rx) = futures_channel::oneshot::channel::<Result<FileHashes, String>>();
    std::thread::spawn(move || {
        let _ = tx.send(compute_hashes(&path));
    });

    let computed_fill = Rc::clone(&computed);
    let status_fill = verify_status.clone();
    let updater_fill = Rc::clone(&update_verify_status);
    glib::MainContext::default().spawn_local(async move {
        let Ok(result) = rx.await else { return };
        match result {
            Ok(hashes) => {
                let values = [hashes.sha256.clone(), hashes.sha1.clone(), hashes.md5.clone(), hashes.sha512.clone()];
                for ((_, label, copy_btn), value) in rows.into_iter().zip(values) {
                    label.set_text(&value);
                    copy_btn.set_sensitive(true);
                    copy_btn.connect_clicked(move |btn| {
                        btn.clipboard().set_text(&value);
                        btn.set_label("Copied");
                    });
                }
                computed_fill.replace(Some(hashes));
                updater_fill();
            }
            Err(err) => {
                status_fill.set_text(&err);
                for (_, label, _) in rows {
                    label.set_text("Unavailable");
                }
            }
        }
    });

    Page { widget: scrolled_page(&page), save: Box::new(|| {}) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_posix_mode_renders_file_and_dir_bits() {
        assert_eq!(format_posix_mode(0o100_644, false), "0644 (-rw-r--r--)");
        assert_eq!(format_posix_mode(0o100_755, false), "0755 (-rwxr-xr-x)");
        assert_eq!(format_posix_mode(0o040_700, true), "0700 (drwx------)");
    }

    #[test]
    fn resolve_name_by_id_parses_passwd_and_group_lines() {
        let passwd = "# comment\nroot:x:0:0:root:/root:/bin/bash\nalice:x:1000:1000:Alice:/home/alice:/bin/bash\n";
        assert_eq!(resolve_name_by_id(passwd, 0).as_deref(), Some("root"));
        assert_eq!(resolve_name_by_id(passwd, 1000).as_deref(), Some("alice"));
        assert_eq!(resolve_name_by_id(passwd, 9999), None);
    }

    #[test]
    fn compute_hashes_matches_standard_rfc_vectors_and_verifies_case_insensitively() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("abc.txt");
        fs::write(&file, b"abc").expect("write");
        let hashes = compute_hashes(&file).expect("compute hashes");
        assert_eq!(hashes.md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hashes.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hashes.sha256, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hashes.sha512,
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        assert_eq!(
            hashes.matching_algorithm("  BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD \n"),
            Some("SHA-256")
        );
        assert_eq!(hashes.matching_algorithm("900150983cd24fb0d6963f7d28e17f72"), Some("MD5"));
        assert_eq!(hashes.matching_algorithm("0000"), None);
    }
}
