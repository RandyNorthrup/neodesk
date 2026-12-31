// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Intuitive frosted-glass "Transfer Your Data" step for `neodesk-setup`.
//!
//! Guides users through selecting an attached Windows drive, macOS drive, Time Machine backup,
//! Linux drive, or custom backup folder; unlocking `BitLocker` / `FileVault` / LUKS drives inline;
//! choosing which users to restore into their account or create as new NeoDesk accounts; and
//! picking which data categories to transfer.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib, pango};
use neodesk_core::paths;

use crate::migrate::{
    self, DiscoveredUser, EncryptionKind, InspectedSource, MigrationPlan, MigrationSource, TransferCategories,
    UserDestination, UserTransferPlan,
};

const POLL_INTERVAL: Duration = Duration::from_millis(80);

struct UserRowWidgets {
    source: DiscoveredUser,
    include: gtk::CheckButton,
    mode: gtk::DropDown,
    username_entry: gtk::Entry,
    password_entry: gtk::PasswordEntry,
    admin_check: gtk::CheckButton,
}

/// Interactive controller for the Transfer & Restore step inside [`crate::window::SetupWindow`].
pub struct RestoreStepController {
    sources: RefCell<Vec<MigrationSource>>,
    selected_source: RefCell<Option<MigrationSource>>,
    inspected: RefCell<Option<InspectedSource>>,
    user_rows: RefCell<Vec<UserRowWidgets>>,
    current_user: String,
    current_home: PathBuf,
    skip_btn: gtk::Button,
    sources_box: gtk::Box,
    status_lbl: gtk::Label,
    unlock_box: gtk::Box,
    unlock_hint_lbl: gtk::Label,
    unlock_entry: gtk::PasswordEntry,
    unlock_btn: gtk::Button,
    details_box: gtk::Box,
    summary_lbl: gtk::Label,
    users_box: gtk::Box,
    apps_lbl: gtk::Label,
    cb_user_data: gtk::CheckButton,
    cb_browsers: gtk::CheckButton,
    cb_app_settings: gtk::CheckButton,
    cb_apps: gtk::CheckButton,
}

impl RestoreStepController {
    /// Build the Transfer Your Data page widget and return `(page_widget, controller)`.
    #[must_use]
    pub fn build(window: &gtk::ApplicationWindow) -> (gtk::Box, Rc<Self>) {
        let current_user = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());
        let current_home = paths::resolve().map_or_else(|_| PathBuf::from("/"), |d| d.home);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
        page.append(&header_box(
            "Transfer Your Data",
            "Bring files, browsers, app settings, and apps from a Windows PC, Mac, Time Machine backup, or external drive — or start fresh.",
        ));

        // Top action row: Start Fresh / Scan Drives / Choose Backup Folder.
        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .column_spacing(8)
            .row_spacing(8)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .build();
        let skip_btn = gtk::Button::builder()
            .label("Start Fresh (Skip)")
            .halign(gtk::Align::Start)
            .css_classes(["setup-theme-btn", "selected"])
            .build();
        let scan_btn = gtk::Button::builder()
            .label("Scan Drives")
            .halign(gtk::Align::Start)
            .css_classes(["setup-nav-btn"])
            .build();
        let folder_btn = gtk::Button::builder()
            .label("Choose Backup Folder…")
            .halign(gtk::Align::Start)
            .css_classes(["setup-nav-btn"])
            .build();
        actions.insert(&skip_btn, -1);
        actions.insert(&scan_btn, -1);
        actions.insert(&folder_btn, -1);
        page.append(&actions);

        let status_lbl = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["setup-sub"])
            .build();
        page.append(&status_lbl);

        let sources_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        page.append(&sources_box);

        let (unlock_box, unlock_hint_lbl, unlock_entry, unlock_btn) = build_unlock_card();
        page.append(&unlock_box);

        let (details_box, summary_lbl, users_box, apps_lbl, cb_user_data, cb_browsers, cb_app_settings, cb_apps) =
            build_details_card();
        page.append(&details_box);

        let ctrl = Rc::new(Self {
            sources: RefCell::new(Vec::new()),
            selected_source: RefCell::new(None),
            inspected: RefCell::new(None),
            user_rows: RefCell::new(Vec::new()),
            current_user,
            current_home,
            skip_btn: skip_btn.clone(),
            sources_box,
            status_lbl,
            unlock_box,
            unlock_hint_lbl,
            unlock_entry: unlock_entry.clone(),
            unlock_btn: unlock_btn.clone(),
            details_box,
            summary_lbl,
            users_box,
            apps_lbl,
            cb_user_data,
            cb_browsers,
            cb_app_settings,
            cb_apps,
        });

        wire_restore_signals(&ctrl, window, &skip_btn, &scan_btn, &folder_btn, &unlock_btn, &unlock_entry);
        ctrl.scan_drives();
        (page, ctrl)
    }

    /// Cleanly unmount any helper-mounted source drive when the wizard exits without transferring.
    pub fn cleanup_untransferred(&self) {
        if let Some(ref src) = *self.selected_source.borrow() {
            migrate::cleanup_helper_mount(src);
        }
    }

    /// Human-readable one-line summary for Step 7 (Finalize & Launch).
    #[must_use]
    pub fn summary_line(&self) -> String {
        let Some(plan) = self.build_plan() else {
            return "Start fresh (no data transfer)".to_owned();
        };
        let active: Vec<&UserTransferPlan> =
            plan.users.iter().filter(|u| !matches!(u.destination, UserDestination::Skip)).collect();
        let new_count =
            active.iter().filter(|u| matches!(u.destination, UserDestination::CreateNewUser { .. })).count();
        if new_count > 0 {
            format!("{} ({} user(s), creating {new_count} new account(s))", plan.source.title, active.len())
        } else {
            format!("{} ({} user(s) -> {})", plan.source.title, active.len(), self.current_user)
        }
    }

    /// Build a validated [`MigrationPlan`] if the user chose a source and at least one profile.
    #[must_use]
    pub fn build_plan(&self) -> Option<MigrationPlan> {
        let source = self.selected_source.borrow().clone()?;
        let inspected = self.inspected.borrow().clone()?;
        let mut users = Vec::new();
        for row in self.user_rows.borrow().iter() {
            if !row.include.is_active() {
                users.push(UserTransferPlan { source: row.source.clone(), destination: UserDestination::Skip });
                continue;
            }
            let destination = if row.mode.selected() == 1 {
                let raw_name = row.username_entry.text().to_string();
                let clean = raw_name.trim().to_ascii_lowercase();
                let username = if clean.is_empty() { row.source.suggested_username.clone() } else { clean };
                UserDestination::CreateNewUser {
                    username,
                    full_name: row.source.source_name.clone(),
                    is_admin: row.admin_check.is_active(),
                    password: row.password_entry.text().to_string(),
                }
            } else {
                UserDestination::CurrentUser { username: self.current_user.clone(), home: self.current_home.clone() }
            };
            users.push(UserTransferPlan { source: row.source.clone(), destination });
        }
        if users.iter().all(|u| matches!(u.destination, UserDestination::Skip)) {
            return None;
        }
        let categories = TransferCategories {
            user_data: self.cb_user_data.is_active(),
            browser_data: self.cb_browsers.is_active(),
            app_settings: self.cb_app_settings.is_active(),
            install_native_apps: self.cb_apps.is_active(),
        };
        Some(MigrationPlan { source, inspected, users, categories })
    }

    fn clear_selection(&self) {
        self.cleanup_untransferred();
        *self.selected_source.borrow_mut() = None;
        *self.inspected.borrow_mut() = None;
        self.user_rows.borrow_mut().clear();
        clear_box(&self.users_box);
        self.unlock_box.set_visible(false);
        self.details_box.set_visible(false);
        self.skip_btn.add_css_class("selected");
        self.status_lbl.set_label("Starting fresh — you can also transfer data later in Settings → Users & accounts.");
    }

    fn scan_drives(self: &Rc<Self>) {
        let found = migrate::discover_attached_sources();
        (*self.sources.borrow_mut()).clone_from(&found);
        clear_box(&self.sources_box);
        if found.is_empty() {
            self.status_lbl.set_label(
                "No other OS or backup drives detected right now. Plug in a drive and click Scan Drives, or click Choose Backup Folder…",
            );
            return;
        }
        self.status_lbl.set_label(&format!(
            "Found {} drive(s). Select one to preview its users and files, or keep Start Fresh:",
            found.len()
        ));
        for src in found {
            let row_btn = gtk::Button::builder().css_classes(["setup-theme-btn"]).build();
            let inner = gtk::Box::new(gtk::Orientation::Vertical, 2);
            inner.append(
                &gtk::Label::builder()
                    .label(&src.title)
                    .halign(gtk::Align::Start)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(pango::WrapMode::WordChar)
                    .build(),
            );
            inner.append(
                &gtk::Label::builder()
                    .label(&src.subtitle)
                    .halign(gtk::Align::Start)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(pango::WrapMode::WordChar)
                    .css_classes(["setup-sub"])
                    .build(),
            );
            row_btn.set_child(Some(&inner));
            let c = Rc::clone(self);
            row_btn.connect_clicked(move |_| c.select_source(src.clone()));
            self.sources_box.append(&row_btn);
        }
    }

    fn select_source(self: &Rc<Self>, source: MigrationSource) {
        self.cleanup_untransferred();
        self.skip_btn.remove_css_class("selected");
        *self.inspected.borrow_mut() = None;
        self.details_box.set_visible(false);
        self.unlock_entry.set_text("");

        let needs_unlock = source.mount_point.is_none() && source.encryption != EncryptionKind::None;
        if needs_unlock {
            self.unlock_hint_lbl.set_label(source.encryption.prompt_hint());
            self.unlock_box.set_visible(true);
            self.unlock_btn.set_sensitive(true);
            self.status_lbl.set_label(&format!("Selected {} — unlock it read-only to preview users.", source.title));
            *self.selected_source.borrow_mut() = Some(source);
            self.unlock_entry.grab_focus();
            return;
        }

        self.unlock_box.set_visible(false);
        *self.selected_source.borrow_mut() = Some(source.clone());
        self.mount_and_inspect(source, None);
    }

    fn unlock_selected(self: &Rc<Self>) {
        let Some(src) = self.selected_source.borrow().clone() else {
            return;
        };
        let key = self.unlock_entry.text().to_string();
        if key.trim().is_empty() {
            self.status_lbl.set_label("Enter your recovery key or password first.");
            return;
        }
        self.unlock_btn.set_sensitive(false);
        self.mount_and_inspect(src, Some(key));
    }

    fn mount_and_inspect(self: &Rc<Self>, mut src: MigrationSource, unlock_key: Option<String>) {
        self.status_lbl.set_label(&format!("Inspecting {} (strictly read-only)…", src.title));
        let (tx, rx) = mpsc::channel::<Result<(MigrationSource, InspectedSource), String>>();
        std::thread::spawn(move || {
            let mount_res = if let Some(key) = unlock_key {
                migrate::unlock_source_readonly(&mut src, &key)
            } else {
                migrate::mount_source_readonly(&mut src)
            };
            let outcome = mount_res.map(|mp| {
                let inspected = migrate::inspect_mounted_root(&mp);
                (src, inspected)
            });
            let _ = tx.send(outcome);
        });

        let c = Rc::clone(self);
        glib::timeout_add_local(POLL_INTERVAL, move || match rx.try_recv() {
            Ok(Ok((updated_src, inspected))) => {
                c.unlock_box.set_visible(false);
                c.unlock_entry.set_text("");
                *c.selected_source.borrow_mut() = Some(updated_src);
                c.populate_inspected(inspected);
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                c.unlock_btn.set_sensitive(true);
                c.status_lbl.set_label(&format!("Could not open drive: {err}"));
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                c.unlock_btn.set_sensitive(true);
                glib::ControlFlow::Break
            }
        });
    }

    fn populate_inspected(&self, inspected: InspectedSource) {
        self.summary_lbl.set_label(&inspected.summary);
        clear_box(&self.users_box);
        self.user_rows.borrow_mut().clear();

        if inspected.users.is_empty() {
            self.users_box.append(
                &gtk::Label::builder()
                    .label("No user profiles found on this volume — choose another drive or backup folder.")
                    .halign(gtk::Align::Start)
                    .wrap(true)
                    .css_classes(["setup-sub"])
                    .build(),
            );
        } else {
            let current_opt = format!("Restore into my account ({})", self.current_user);
            for (idx, user) in inspected.users.iter().enumerate() {
                let (row, widgets) = build_user_row(idx, user, &current_opt);
                self.users_box.append(&row);
                self.user_rows.borrow_mut().push(widgets);
            }
        }

        let native_count = inspected.apps.iter().filter(|a| a.native_package.is_some()).count();
        let extra_count = inspected.apps.len().saturating_sub(native_count);
        if inspected.apps.is_empty() {
            self.apps_lbl
                .set_label("No installed apps detected on this source (your files & settings will still restore).");
        } else {
            self.apps_lbl.set_label(&format!(
                "Detected {native_count} matched native app(s) for automatic install and {extra_count} additional Windows/Mac app(s) noted in your transfer summary."
            ));
        }

        self.status_lbl.set_label("Ready — select the users and categories you want to restore, then click Next.");
        self.details_box.set_visible(true);
        *self.inspected.borrow_mut() = Some(inspected);
    }
}

fn build_user_row(idx: usize, user: &DiscoveredUser, current_opt: &str) -> (gtk::Box, UserRowWidgets) {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
    row.add_css_class("setup-row");

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let include = gtk::CheckButton::builder().active(idx == 0).valign(gtk::Align::Start).build();
    let info = gtk::Box::new(gtk::Orientation::Vertical, 2);
    info.set_hexpand(true);
    info.append(
        &gtk::Label::builder()
            .label(&user.source_name)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .build(),
    );
    info.append(
        &gtk::Label::builder()
            .label(describe_user_contents(user))
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["setup-sub"])
            .build(),
    );
    top.append(&include);
    top.append(&info);
    row.append(&top);

    let mode = gtk::DropDown::new(
        Some(gtk::StringList::new(&[current_opt, "Create new NeoDesk user"])),
        gtk::Expression::NONE,
    );
    mode.set_hexpand(true);
    neodesk_core::a11y::label_dropdown(&mode, "Restore destination", None);
    // First user defaults to current account; additional users default to creating their own account.
    if idx > 0 {
        mode.set_selected(1);
    }
    row.append(&mode);

    // Inline new-user details (only visible when "Create new NeoDesk user" is selected).
    let new_user_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    new_user_box.set_visible(idx > 0);
    let username_entry = gtk::Entry::builder()
        .text(&user.suggested_username)
        .placeholder_text("New username")
        .width_chars(8)
        .hexpand(true)
        .build();
    let password_entry = gtk::PasswordEntry::builder()
        .placeholder_text("Initial password (optional)")
        .show_peek_icon(true)
        .hexpand(true)
        .build();
    let admin_check = wrapping_check("Admin", false);
    new_user_box.append(&username_entry);
    new_user_box.append(&password_entry);
    new_user_box.append(&admin_check);
    row.append(&new_user_box);

    let box_ref = new_user_box.clone();
    mode.connect_selected_notify(move |dd| box_ref.set_visible(dd.selected() == 1));

    let widgets = UserRowWidgets { source: user.clone(), include, mode, username_entry, password_entry, admin_check };
    (row, widgets)
}

fn describe_user_contents(u: &DiscoveredUser) -> String {
    let mut parts = Vec::new();
    if !u.folders.is_empty() {
        parts.push(u.folders.join(", "));
    }
    if !u.browsers.is_empty() {
        parts.push(format!("Browsers: {}", u.browsers.join(", ")));
    }
    if !u.app_configs.is_empty() {
        parts.push(format!("Settings: {}", u.app_configs.len()));
    }
    if u.estimated_bytes > 0 {
        parts.push(format!("~{}", migrate::format_bytes(u.estimated_bytes)));
    }
    if parts.is_empty() { "User profile folder".to_owned() } else { parts.join(" · ") }
}

fn wrapping_check(text: &str, active: bool) -> gtk::CheckButton {
    let lbl = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .xalign(0.0)
        .hexpand(true)
        .build();
    let cb = gtk::CheckButton::builder().active(active).child(&lbl).build();
    cb.update_property(&[gtk::accessible::Property::Label(text)]);
    cb
}

fn header_box(title: &str, subtitle: &str) -> gtk::Box {
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 4);
    bx.append(
        &gtk::Label::builder()
            .label(title)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["setup-heading"])
            .build(),
    );
    bx.append(
        &gtk::Label::builder()
            .label(subtitle)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["setup-sub"])
            .build(),
    );
    bx
}

fn build_unlock_card() -> (gtk::Box, gtk::Label, gtk::PasswordEntry, gtk::Button) {
    let unlock_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    unlock_box.add_css_class("setup-row");
    unlock_box.set_visible(false);
    let unlock_title = gtk::Label::builder()
        .label("Encrypted Drive — Enter Key to Unlock")
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["setup-step-tag"])
        .build();
    let unlock_hint_lbl = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(["setup-sub"])
        .build();
    let unlock_entry = gtk::PasswordEntry::builder().hexpand(true).show_peek_icon(true).build();
    unlock_entry.set_placeholder_text(Some("Recovery key or password"));
    let unlock_btn = gtk::Button::builder()
        .label("Unlock Drive")
        .halign(gtk::Align::Start)
        .css_classes(["setup-primary-btn"])
        .build();
    unlock_box.append(&unlock_title);
    unlock_box.append(&unlock_hint_lbl);
    unlock_box.append(&unlock_entry);
    unlock_box.append(&unlock_btn);
    (unlock_box, unlock_hint_lbl, unlock_entry, unlock_btn)
}

#[allow(clippy::type_complexity)]
fn build_details_card()
-> (gtk::Box, gtk::Label, gtk::Box, gtk::Label, gtk::CheckButton, gtk::CheckButton, gtk::CheckButton, gtk::CheckButton)
{
    let details_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    details_box.set_visible(false);
    let summary_lbl = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .build();
    let summary_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    summary_card.add_css_class("setup-row");
    summary_card.append(&summary_lbl);
    details_box.append(&summary_card);

    let users_heading = gtk::Label::builder()
        .label("USERS FOUND IN BACKUP")
        .halign(gtk::Align::Start)
        .css_classes(["setup-step-tag"])
        .build();
    let users_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    details_box.append(&users_heading);
    details_box.append(&users_box);

    let cats_heading = gtk::Label::builder()
        .label("WHAT TO TRANSFER")
        .halign(gtk::Align::Start)
        .css_classes(["setup-step-tag"])
        .build();
    let cats_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    cats_card.add_css_class("setup-row");
    let cb_user_data =
        wrapping_check("Personal Files & Media (Desktop, Documents, Downloads, Pictures, Music, Videos, Fonts)", true);
    let cb_browsers = wrapping_check("Browsers & Bookmarks (Chrome, Brave, Edge, Firefox, Safari bookmarks)", true);
    let cb_app_settings = wrapping_check(
        "App Settings & Developer Config (VS Code, Cursor, SSH keys, Git, OBS, Blender, Game Saves)",
        true,
    );
    let cb_apps = wrapping_check("Install Matched Native Apps & Save Transfer Summary", true);
    let apps_lbl = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(["setup-sub"])
        .build();
    cats_card.append(&cb_user_data);
    cats_card.append(&cb_browsers);
    cats_card.append(&cb_app_settings);
    cats_card.append(&cb_apps);
    cats_card.append(&apps_lbl);
    details_box.append(&cats_heading);
    details_box.append(&cats_card);
    (details_box, summary_lbl, users_box, apps_lbl, cb_user_data, cb_browsers, cb_app_settings, cb_apps)
}

fn wire_restore_signals(
    ctrl: &Rc<RestoreStepController>,
    window: &gtk::ApplicationWindow,
    skip_btn: &gtk::Button,
    scan_btn: &gtk::Button,
    folder_btn: &gtk::Button,
    unlock_btn: &gtk::Button,
    unlock_entry: &gtk::PasswordEntry,
) {
    let c_skip = Rc::clone(ctrl);
    skip_btn.connect_clicked(move |_| c_skip.clear_selection());

    let c_scan = Rc::clone(ctrl);
    scan_btn.connect_clicked(move |_| c_scan.scan_drives());

    let c_folder = Rc::clone(ctrl);
    let win_ref = window.clone();
    folder_btn.connect_clicked(move |_| {
        let dialog =
            gtk::FileDialog::builder().title("Select Windows, Mac, Time Machine, or Backup Folder").modal(true).build();
        let c_done = Rc::clone(&c_folder);
        dialog.select_folder(Some(&win_ref), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                c_done.select_source(migrate::source_from_folder(path));
            }
        });
    });

    let c_unlock = Rc::clone(ctrl);
    unlock_btn.connect_clicked(move |_| c_unlock.unlock_selected());
    let c_unlock_enter = Rc::clone(ctrl);
    unlock_entry.connect_activate(move |_| c_unlock_enter.unlock_selected());
}

fn clear_box(bx: &gtk::Box) {
    while let Some(child) = bx.first_child() {
        bx.remove(&child);
    }
}
