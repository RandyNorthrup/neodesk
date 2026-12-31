// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Network neighborhood page (`H87`) and "Map Network Drive…" Fluent dialog (`H88`).
//!
//! - Discovers LAN Windows PCs (WS-Discovery + `NetBIOS`), Macs/NAS servers (Avahi `_smb._tcp`), and saved hosts
//!   asynchronously without ever blocking the GTK main thread.
//! - Browses SMB shares on any host, authenticates securely via `libsecret` (NEVER writing plaintext passwords),
//!   and mounts via GVFS so shares open identically to local folders.
//! - Maps persistent Windows-style network drive letters (`M:`–`Z:`) in `~/.config/neodesk/network-drives.toml`,
//!   auto-reconnected on login by `neodesk-shell` and displayed with capacity bars under **Drives**.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::drives::{
    MappedNetworkDrive, load_network_drives, next_network_drive_letter, normalize_smb_uri, parse_smb_target,
    remove_network_drive, upsert_network_drive,
};
use neodesk_explorer_core::address::Place;
use neodesk_services::network_shares::{
    self, HostKind, MountError, NetworkHost, NetworkShare, ShareListError, SmbCredentials,
};

use crate::dialogs;
use crate::services::{Change, Services};

const CARD_ICON: i32 = 32;
const HOST_CARD: (i32, i32) = (284, 72);
const CARD_SPACING: u32 = 8;

/// Callbacks from [`NetworkPage`] into its owning [`crate::window::Window`].
pub trait NetworkHostUi: 'static {
    /// Navigate the active tab (or open a new tab) to `place`.
    fn open_place(&self, place: Place, new_tab: bool);
    /// Return the owning `gtk::Window` for modal dialogs.
    fn parent_window(&self) -> gtk::Window;
}

#[allow(clippy::cast_possible_truncation)]
fn px(v: f64) -> i32 {
    v.round() as i32
}

fn themed_icon(names: &[&str]) -> gtk::Image {
    let icon: gio::Icon = gio::ThemedIcon::from_names(names).upcast();
    let img = gtk::Image::from_gicon(&crate::icons::largest(&icon));
    img.set_pixel_size(CARD_ICON);
    img
}

fn make_card(icons: &[&str], title: &str, subtitle: &str, tooltip: &str) -> gtk::Button {
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.add_css_class("explorer-drive-card");
    body.append(&themed_icon(icons));
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 2);
    lines.set_hexpand(true);
    lines.set_valign(gtk::Align::Center);
    let name = gtk::Label::new(Some(title));
    name.add_css_class("explorer-drive-name");
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    lines.append(&name);
    let sub = gtk::Label::new(Some(subtitle));
    sub.add_css_class("explorer-drive-space");
    sub.set_xalign(0.0);
    sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
    lines.append(&sub);
    body.append(&lines);

    let btn = gtk::Button::builder().child(&body).build();
    btn.add_css_class("explorer-card-button");
    btn.set_size_request(HOST_CARD.0, HOST_CARD.1);
    btn.set_vexpand(false);
    btn.set_hexpand(false);
    btn.set_tooltip_text(Some(tooltip));
    btn.update_property(&[gtk::accessible::Property::Label(title)]);
    btn
}

fn card_flow() -> gtk::FlowBox {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_max_children_per_line(64);
    flow.set_homogeneous(true);
    flow.set_column_spacing(CARD_SPACING);
    flow.set_row_spacing(CARD_SPACING);
    flow.set_halign(gtk::Align::Start);
    flow
}

fn append_card(flow: &gtk::FlowBox, card: &gtk::Button) {
    let cell = gtk::FlowBoxChild::builder().child(card).focusable(false).build();
    flow.append(&cell);
}

fn section_heading(title: &str) -> gtk::Label {
    let lbl = gtk::Label::new(Some(title));
    lbl.add_css_class("explorer-home-header");
    lbl.set_xalign(0.0);
    lbl.set_margin_top(12);
    lbl.set_margin_bottom(6);
    lbl
}

fn clear_box(bx: &gtk::Box) {
    while let Some(child) = bx.first_child() {
        bx.remove(&child);
    }
}

/// Native **Network** page embedded inside a [`crate::tab::Tab`].
pub struct NetworkPage {
    /// Root scrollable widget added to `Tab`'s stack.
    pub widget: gtk::ScrolledWindow,
    content: gtk::Box,
    services: Rc<Services>,
    host_ui: RefCell<Option<Rc<dyn NetworkHostUi>>>,
    current_host: RefCell<Option<String>>,
    generation: std::cell::Cell<u64>,
}

impl NetworkPage {
    /// Construct a new empty Network page.
    #[must_use]
    pub fn new(services: &Rc<Services>) -> Rc<Self> {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.add_css_class("explorer-home");
        let widget = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&content).build();
        widget.update_property(&[gtk::accessible::Property::Label("Network")]);
        Rc::new(Self {
            widget,
            content,
            services: Rc::clone(services),
            host_ui: RefCell::new(None),
            current_host: RefCell::new(None),
            generation: std::cell::Cell::new(0),
        })
    }

    /// Attach the owning window callback interface.
    pub fn set_host(&self, host_ui: Rc<dyn NetworkHostUi>) {
        self.host_ui.replace(Some(host_ui));
    }

    /// Display either the root LAN Network neighborhood (`host == None`) or the SMB shares of `host`.
    pub fn show(self: &Rc<Self>, host: Option<&str>) {
        let target = host.map(str::to_owned);
        self.current_host.replace(target.clone());
        let epoch = self.generation.get().wrapping_add(1);
        self.generation.set(epoch);

        match target {
            None => self.load_lan_hosts(epoch),
            Some(h) => self.load_host_shares(&h, None, epoch),
        }
    }

    fn build_header(self: &Rc<Self>, title: &str, subtitle: &str, current_host: Option<String>) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("explorer-net-header");
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
        titles.set_hexpand(true);
        let h = gtk::Label::new(Some(title));
        h.add_css_class("explorer-home-header");
        h.set_xalign(0.0);
        let s = gtk::Label::new(Some(subtitle));
        s.add_css_class("explorer-drive-space");
        s.set_xalign(0.0);
        titles.append(&h);
        titles.append(&s);
        row.append(&titles);

        let refresh_btn = gtk::Button::with_label("Refresh");
        refresh_btn.add_css_class("explorer-net-btn");
        refresh_btn.set_valign(gtk::Align::Center);
        let page_ref = Rc::clone(self);
        let host_ref = current_host.clone();
        refresh_btn.connect_clicked(move |_| {
            page_ref.show(host_ref.as_deref());
        });
        row.append(&refresh_btn);

        let connect_btn = gtk::Button::with_label("Connect to Server…");
        connect_btn.add_css_class("explorer-net-btn");
        connect_btn.set_valign(gtk::Align::Center);
        let page_conn = Rc::clone(self);
        connect_btn.connect_clicked(move |_| {
            page_conn.open_connect_dialog();
        });
        row.append(&connect_btn);

        let map_btn = gtk::Button::with_label("Map Network Drive…");
        map_btn.add_css_class("explorer-net-primary");
        map_btn.set_valign(gtk::Align::Center);
        let page_map = Rc::clone(self);
        let initial = current_host.map(|h| format!("\\\\{h}\\"));
        map_btn.connect_clicked(move |_| {
            page_map.open_map_dialog(initial.as_deref());
        });
        row.append(&map_btn);
        row
    }

    fn open_connect_dialog(self: &Rc<Self>) {
        let Some(ui) = self.host_ui.borrow().clone() else { return };
        let parent = ui.parent_window();
        let services = Rc::clone(&self.services);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let hint = gtk::Label::new(Some(
            "Enter a computer name, IP address, or shared folder (e.g. \\\\server\\shared or smb://192.168.1.50/shared):",
        ));
        hint.set_xalign(0.0);
        hint.set_wrap(true);
        let entry = gtk::Entry::builder().placeholder_text("\\\\server\\share").hexpand(true).build();
        let err_lbl = gtk::Label::new(None);
        err_lbl.set_xalign(0.0);
        err_lbl.set_wrap(true);
        err_lbl.set_visible(false);
        body.append(&hint);
        body.append(&entry);
        body.append(&err_lbl);

        let ui_clone = Rc::clone(&ui);
        let entry_ref = entry.clone();
        let err_ref = err_lbl.clone();
        let parent_for_mount = parent.clone();
        dialogs::staying(
            &parent,
            "Connect to Server",
            body.upcast_ref(),
            &[("Connect", true), ("Cancel", false)],
            move |ans| {
                if ans != Some(0) {
                    return true;
                }
                let text = entry_ref.text().to_string();
                let Some((host, share_opt)) = parse_smb_target(&text) else {
                    err_ref.set_label("Enter a valid server name or share path (for example \\\\server\\shared).");
                    err_ref.set_visible(true);
                    return false;
                };
                match share_opt {
                    None => {
                        ui_clone.open_place(Place::Network(Some(host)), false);
                        true
                    }
                    Some(share) => {
                        let ui_open = Rc::clone(&ui_clone);
                        connect_smb_and_open(&parent_for_mount, &services, &host, &share, move |uri| {
                            ui_open.open_place(Place::Folder(uri), false);
                        });
                        true
                    }
                }
            },
        );
    }

    fn open_map_dialog(self: &Rc<Self>, initial_target: Option<&str>) {
        let Some(ui) = self.host_ui.borrow().clone() else { return };
        let parent = ui.parent_window();
        let services = Rc::clone(&self.services);
        let page = Rc::clone(self);
        let ui_open = Rc::clone(&ui);
        show_map_network_drive_dialog(&parent, &services, initial_target, move |uri| {
            page.show(None);
            ui_open.open_place(Place::Folder(uri), false);
        });
    }

    fn load_lan_hosts(self: &Rc<Self>, epoch: u64) {
        clear_box(&self.content);
        self.content.append(&self.build_header(
            "Network",
            "Discovering computers and network shares on your local network…",
            None,
        ));

        let status = gtk::Label::new(Some("Scanning LAN (Windows WS-Discovery, NetBIOS & mDNS)…"));
        status.add_css_class("explorer-drive-space");
        status.set_xalign(0.0);
        status.set_margin_top(6);
        self.content.append(&status);

        // Immediately render any already-mapped network drives while LAN discovery runs in parallel.
        self.append_mapped_drives_section();

        let dirs = self.services.dirs.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<NetworkHost>>();
        std::thread::spawn(move || {
            let hosts = network_shares::discover_lan_hosts(&dirs, 950);
            let _ = tx.send(hosts);
        });

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(60), move || {
            let Some(page) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if page.generation.get() != epoch {
                return glib::ControlFlow::Break;
            }
            match rx.try_recv() {
                Ok(hosts) => {
                    page.render_lan_hosts(&hosts);
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            }
        });
    }

    fn render_lan_hosts(self: &Rc<Self>, hosts: &[NetworkHost]) {
        clear_box(&self.content);
        let subtitle = if hosts.is_empty() {
            "No LAN computers advertised right now — click Connect to Server… or Map Network Drive…".to_owned()
        } else if hosts.len() == 1 {
            "1 computer discovered on your local network".to_owned()
        } else {
            format!("{} computers discovered on your local network", hosts.len())
        };
        self.content.append(&self.build_header("Network", &subtitle, None));

        self.content.append(&section_heading("Computers & Network Devices"));
        if hosts.is_empty() {
            let empty = gtk::Label::new(Some(
                "No devices responded to WS-Discovery or mDNS. Make sure network sharing is enabled on your other devices, or connect directly by IP.",
            ));
            empty.add_css_class("explorer-drive-space");
            empty.set_xalign(0.0);
            empty.set_wrap(true);
            self.content.append(&empty);
        } else {
            let flow = card_flow();
            for host in hosts {
                let icons: &[&str] = match host.kind {
                    HostKind::WindowsPc => &["computer", "network-server"],
                    HostKind::MacOrNas | HostKind::SavedHost => &["network-server", "computer"],
                };
                let sub = match &host.workgroup {
                    Some(wg) if !wg.is_empty() => format!("{} · {} · {wg}", host.kind.label(), host.address),
                    _ => format!("{} · {}", host.kind.label(), host.address),
                };
                let tip = format!("Open shared folders on {} ({})", host.name, host.address);
                let btn = make_card(icons, &host.name, &sub, &tip);
                let ui_ref = self.host_ui.borrow().clone();
                let addr = host.address.clone();
                btn.connect_clicked(move |_| {
                    if let Some(ref ui) = ui_ref {
                        ui.open_place(Place::Network(Some(addr.clone())), false);
                    }
                });

                // Right-click menu on LAN host card
                let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
                let page_rc = Rc::clone(self);
                let addr_menu = host.address.clone();
                let btn_weak = btn.downgrade();
                secondary.connect_pressed(move |gesture, _, x, y| {
                    let Some(target) = btn_weak.upgrade() else { return };
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    page_rc.show_host_context_menu(&addr_menu, target.upcast_ref(), x, y);
                });
                btn.add_controller(secondary);

                append_card(&flow, &btn);
            }
            self.content.append(&flow);
        }

        self.append_mapped_drives_section();
    }

    fn append_mapped_drives_section(self: &Rc<Self>) {
        let mapped = load_network_drives(&self.services.dirs);
        if mapped.is_empty() {
            return;
        }
        self.content.append(&section_heading("Mapped Network Drives"));
        let flow = card_flow();
        for drive in mapped {
            let mounted = gio::File::for_uri(&drive.uri).find_enclosing_mount(gio::Cancellable::NONE).is_ok();
            let title = format!("{} ({}:)", drive.label, drive.letter);
            let sub = if mounted {
                format!("\\\\{}\\{} · Connected", drive.host, drive.share)
            } else {
                format!("\\\\{}\\{} · Click to connect", drive.host, drive.share)
            };
            let btn = make_card(&["folder-remote", "network-server"], &title, &sub, &drive.uri);

            let page_click = Rc::clone(self);
            let d_click = drive.clone();
            btn.connect_clicked(move |_| {
                let Some(ui) = page_click.host_ui.borrow().clone() else { return };
                let parent = ui.parent_window();
                let ui_open = Rc::clone(&ui);
                connect_smb_and_open(&parent, &page_click.services, &d_click.host, &d_click.share, move |uri| {
                    ui_open.open_place(Place::Folder(uri), false);
                });
            });

            let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
            let page_menu = Rc::clone(self);
            let d_menu = drive.clone();
            let btn_weak = btn.downgrade();
            secondary.connect_pressed(move |gesture, _, x, y| {
                let Some(target) = btn_weak.upgrade() else { return };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                page_menu.show_mapped_drive_menu(&d_menu, target.upcast_ref(), x, y);
            });
            btn.add_controller(secondary);

            append_card(&flow, &btn);
        }
        self.content.append(&flow);
    }

    fn load_host_shares(self: &Rc<Self>, host: &str, creds: Option<SmbCredentials>, epoch: u64) {
        clear_box(&self.content);
        let host_owned = host.to_owned();
        self.content.append(&self.build_header(
            &format!("\\\\{host_owned}"),
            "Listing shared folders…",
            Some(host_owned.clone()),
        ));

        let status = gtk::Label::new(Some(&format!("Connecting to {host_owned}…")));
        status.add_css_class("explorer-drive-space");
        status.set_xalign(0.0);
        self.content.append(&status);

        let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<NetworkShare>, ShareListError>>();
        let host_bg = host_owned.clone();
        std::thread::spawn(move || {
            let res = network_shares::list_host_shares(&host_bg, creds.as_ref());
            let _ = tx.send(res);
        });

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
            let Some(page) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if page.generation.get() != epoch {
                return glib::ControlFlow::Break;
            }
            match rx.try_recv() {
                Ok(result) => {
                    page.render_host_shares(&host_owned, result);
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn render_host_shares(self: &Rc<Self>, host: &str, result: Result<Vec<NetworkShare>, ShareListError>) {
        clear_box(&self.content);
        let host_owned = host.to_owned();
        match result {
            Ok(shares) => {
                let sub = if shares.is_empty() {
                    "Connected — no public shared folders were advertised on this computer.".to_owned()
                } else if shares.len() == 1 {
                    "1 shared folder available — click to open or right-click to map as a drive letter".to_owned()
                } else {
                    format!(
                        "{} shared folders available — click to open or right-click to map as a drive letter",
                        shares.len()
                    )
                };
                self.content.append(&self.build_header(&format!("\\\\{host_owned}"), &sub, Some(host_owned.clone())));
                self.content.append(&section_heading("Shared Folders"));
                if shares.is_empty() {
                    let note = gtk::Label::new(Some(
                        "No shared folders listed. You can still sign in with different credentials or map a known share path directly.",
                    ));
                    note.add_css_class("explorer-drive-space");
                    note.set_xalign(0.0);
                    note.set_wrap(true);
                    self.content.append(&note);
                } else {
                    let flow = card_flow();
                    for share in shares {
                        let sub_line = if share.comment.is_empty() {
                            format!("\\\\{}\\{}", host_owned, share.name)
                        } else {
                            format!("\\\\{}\\{} · {}", host_owned, share.name, share.comment)
                        };
                        let btn = make_card(&["folder-remote", "folder"], &share.name, &sub_line, &share.uri);

                        let page_open = Rc::clone(self);
                        let h_open = host_owned.clone();
                        let s_open = share.name.clone();
                        btn.connect_clicked(move |_| {
                            let Some(ui) = page_open.host_ui.borrow().clone() else { return };
                            let parent = ui.parent_window();
                            let ui_nav = Rc::clone(&ui);
                            connect_smb_and_open(&parent, &page_open.services, &h_open, &s_open, move |uri| {
                                ui_nav.open_place(Place::Folder(uri), false);
                            });
                        });

                        let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
                        let page_menu = Rc::clone(self);
                        let h_menu = host_owned.clone();
                        let s_menu = share.clone();
                        let btn_weak = btn.downgrade();
                        secondary.connect_pressed(move |gesture, _, x, y| {
                            let Some(target) = btn_weak.upgrade() else { return };
                            gesture.set_state(gtk::EventSequenceState::Claimed);
                            page_menu.show_share_context_menu(&h_menu, &s_menu, target.upcast_ref(), x, y);
                        });
                        btn.add_controller(secondary);

                        append_card(&flow, &btn);
                    }
                    self.content.append(&flow);
                }
            }
            Err(ShareListError::AuthRequired) => {
                self.content.append(&self.build_header(
                    &format!("\\\\{host_owned}"),
                    "Sign in to browse shared folders on this computer.",
                    Some(host_owned.clone()),
                ));
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                row.set_margin_top(12);
                let sign_in = gtk::Button::with_label(&format!("Sign in to {host_owned}…"));
                sign_in.add_css_class("suggested-action");
                let page_auth = Rc::clone(self);
                let h_auth = host_owned.clone();
                sign_in.connect_clicked(move |_| {
                    page_auth.prompt_host_auth(&h_auth);
                });
                row.append(&sign_in);
                self.content.append(&row);
                self.prompt_host_auth(&host_owned);
            }
            Err(ShareListError::Failed(msg)) => {
                self.content.append(&self.build_header(
                    &format!("\\\\{host_owned}"),
                    "Could not list shared folders.",
                    Some(host_owned.clone()),
                ));
                let err = gtk::Label::new(Some(&msg));
                err.add_css_class("explorer-drive-space");
                err.set_xalign(0.0);
                err.set_wrap(true);
                err.set_margin_top(8);
                self.content.append(&err);

                let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                actions.set_margin_top(10);
                let sign_in = gtk::Button::with_label("Sign in with Credentials…");
                let page_auth = Rc::clone(self);
                let h_auth = host_owned;
                sign_in.connect_clicked(move |_| {
                    page_auth.prompt_host_auth(&h_auth);
                });
                actions.append(&sign_in);
                self.content.append(&actions);
            }
        }
    }

    fn prompt_host_auth(self: &Rc<Self>, host: &str) {
        let Some(ui) = self.host_ui.borrow().clone() else { return };
        let parent = ui.parent_window();
        let saved = network_shares::lookup_smb_credentials(host, None);
        let page = Rc::clone(self);
        let host_owned = host.to_owned();
        show_credentials_dialog(
            &parent,
            &format!("Connect to {host}"),
            host,
            None,
            saved.as_ref().map(|c| c.username.as_str()),
            saved.as_ref().map(|c| c.domain.as_str()),
            move |creds, remember| {
                if remember {
                    let _ = network_shares::store_smb_credentials(&host_owned, None, &creds);
                }
                let epoch = page.generation.get().wrapping_add(1);
                page.generation.set(epoch);
                page.load_host_shares(&host_owned, Some(creds), epoch);
            },
        );
    }

    fn show_host_context_menu(self: &Rc<Self>, host: &str, widget: &gtk::Widget, x: f64, y: f64) {
        let pop = gtk::Popover::new();
        pop.set_parent(widget);
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(px(x), px(y), 1, 1)));
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 2);
        bx.add_css_class("explorer-menu");

        let open_btn = menu_action_button("Open");
        let ui_open = self.host_ui.borrow().clone();
        let h_open = host.to_owned();
        let pop_w = pop.downgrade();
        open_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            if let Some(ref ui) = ui_open {
                ui.open_place(Place::Network(Some(h_open.clone())), false);
            }
        });
        bx.append(&open_btn);

        let tab_btn = menu_action_button("Open in New Tab");
        let ui_tab = self.host_ui.borrow().clone();
        let h_tab = host.to_owned();
        let pop_w = pop.downgrade();
        tab_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            if let Some(ref ui) = ui_tab {
                ui.open_place(Place::Network(Some(h_tab.clone())), true);
            }
        });
        bx.append(&tab_btn);

        let auth_btn = menu_action_button("Connect with Credentials…");
        let page_auth = Rc::clone(self);
        let h_auth = host.to_owned();
        let pop_w = pop.downgrade();
        auth_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            page_auth.prompt_host_auth(&h_auth);
        });
        bx.append(&auth_btn);

        let map_btn = menu_action_button("Map Network Drive…");
        let page_map = Rc::clone(self);
        let target = format!("\\\\{host}\\");
        let pop_w = pop.downgrade();
        map_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            page_map.open_map_dialog(Some(&target));
        });
        bx.append(&map_btn);

        pop.set_child(Some(&bx));
        pop.connect_closed(WidgetExt::unparent);
        pop.popup();
    }

    fn show_share_context_menu(
        self: &Rc<Self>,
        host: &str,
        share: &NetworkShare,
        widget: &gtk::Widget,
        x: f64,
        y: f64,
    ) {
        let pop = gtk::Popover::new();
        pop.set_parent(widget);
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(px(x), px(y), 1, 1)));
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 2);
        bx.add_css_class("explorer-menu");

        let open_btn = menu_action_button("Open");
        let page_open = Rc::clone(self);
        let h_open = host.to_owned();
        let s_open = share.name.clone();
        let pop_w = pop.downgrade();
        open_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            let Some(ui) = page_open.host_ui.borrow().clone() else { return };
            let parent = ui.parent_window();
            let ui_nav = Rc::clone(&ui);
            connect_smb_and_open(&parent, &page_open.services, &h_open, &s_open, move |uri| {
                ui_nav.open_place(Place::Folder(uri), false);
            });
        });
        bx.append(&open_btn);

        let tab_btn = menu_action_button("Open in New Tab");
        let page_tab = Rc::clone(self);
        let h_tab = host.to_owned();
        let s_tab = share.name.clone();
        let pop_w = pop.downgrade();
        tab_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            let Some(ui) = page_tab.host_ui.borrow().clone() else { return };
            let parent = ui.parent_window();
            let ui_nav = Rc::clone(&ui);
            connect_smb_and_open(&parent, &page_tab.services, &h_tab, &s_tab, move |uri| {
                ui_nav.open_place(Place::Folder(uri), true);
            });
        });
        bx.append(&tab_btn);

        let map_btn = menu_action_button("Map Network Drive…");
        let page_map = Rc::clone(self);
        let unc = format!("\\\\{host}\\{}", share.name);
        let pop_w = pop.downgrade();
        map_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            page_map.open_map_dialog(Some(&unc));
        });
        bx.append(&map_btn);

        pop.set_child(Some(&bx));
        pop.connect_closed(WidgetExt::unparent);
        pop.popup();
    }

    fn show_mapped_drive_menu(self: &Rc<Self>, drive: &MappedNetworkDrive, widget: &gtk::Widget, x: f64, y: f64) {
        let pop = gtk::Popover::new();
        pop.set_parent(widget);
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(px(x), px(y), 1, 1)));
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 2);
        bx.add_css_class("explorer-menu");

        let open_btn = menu_action_button("Open");
        let page_open = Rc::clone(self);
        let d_open = drive.clone();
        let pop_w = pop.downgrade();
        open_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            let Some(ui) = page_open.host_ui.borrow().clone() else { return };
            let parent = ui.parent_window();
            let ui_nav = Rc::clone(&ui);
            connect_smb_and_open(&parent, &page_open.services, &d_open.host, &d_open.share, move |uri| {
                ui_nav.open_place(Place::Folder(uri), false);
            });
        });
        bx.append(&open_btn);

        let disc_btn = menu_action_button(&format!("Disconnect Network Drive ({}:)", drive.letter));
        let page_disc = Rc::clone(self);
        let letter = drive.letter;
        let uri = drive.uri.clone();
        let pop_w = pop.downgrade();
        disc_btn.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            let p_refresh = Rc::clone(&page_disc);
            disconnect_network_drive(&page_disc.services, Some(letter), Some(&uri), move || {
                p_refresh.show(None);
            });
        });
        bx.append(&disc_btn);

        pop.set_child(Some(&bx));
        pop.connect_closed(WidgetExt::unparent);
        pop.popup();
    }
}

fn menu_action_button(label: &str) -> gtk::Button {
    let lbl = gtk::Label::new(Some(label));
    lbl.set_xalign(0.0);
    let btn = gtk::Button::builder().child(&lbl).build();
    btn.add_css_class("explorer-menu-item");
    btn
}

/// Modal Fluent dialog asking for SMB credentials (saved strictly in `libsecret`, NEVER plaintext).
pub fn show_credentials_dialog<F>(
    parent: &gtk::Window,
    title: &str,
    host: &str,
    share: Option<&str>,
    default_user: Option<&str>,
    default_domain: Option<&str>,
    on_submit: F,
) where
    F: FnOnce(SmbCredentials, bool) + 'static,
{
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let target = match share {
        Some(s) if !s.is_empty() => format!("\\\\{host}\\{s}"),
        _ => format!("\\\\{host}"),
    };
    let desc = gtk::Label::new(Some(&format!("Enter your network credentials for {target}:")));
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    body.append(&desc);

    let user_entry = gtk::Entry::builder().placeholder_text("Username").hexpand(true).build();
    if let Some(u) = default_user {
        user_entry.set_text(u);
    }
    let pass_entry =
        gtk::PasswordEntry::builder().placeholder_text("Password").show_peek_icon(true).hexpand(true).build();
    let domain_entry = gtk::Entry::builder().placeholder_text("Domain / Workgroup (optional)").hexpand(true).build();
    if let Some(d) = default_domain {
        domain_entry.set_text(d);
    }
    let remember_cb = gtk::CheckButton::with_label("Remember credentials securely in login keyring");
    remember_cb.set_active(true);

    let err_lbl = gtk::Label::new(None);
    err_lbl.set_xalign(0.0);
    err_lbl.set_visible(false);

    body.append(&user_entry);
    body.append(&pass_entry);
    body.append(&domain_entry);
    body.append(&remember_cb);
    body.append(&err_lbl);

    let cb = RefCell::new(Some(on_submit));
    dialogs::staying(parent, title, body.upcast_ref(), &[("Connect", true), ("Cancel", false)], move |ans| {
        if ans != Some(0) {
            return true;
        }
        let username = user_entry.text().trim().to_owned();
        if username.is_empty() {
            err_lbl.set_label("Username is required.");
            err_lbl.set_visible(true);
            return false;
        }
        let creds = SmbCredentials {
            username,
            domain: domain_entry.text().trim().to_owned(),
            password: pass_entry.text().to_string(),
        };
        let remember = remember_cb.is_active();
        if let Some(f) = cb.borrow_mut().take() {
            f(creds, remember);
        }
        true
    });
}

/// 1-click SMB mount helper: tries existing GVFS mount or `libsecret` credentials first, prompting cleanly only if
/// the server requires authentication, then refreshes Drives across File Explorer and invokes `on_mounted(uri)`.
pub fn connect_smb_and_open<F>(parent: &gtk::Window, services: &Rc<Services>, host: &str, share: &str, on_mounted: F)
where
    F: FnOnce(String) + 'static,
{
    let host_owned = host.to_owned();
    let share_owned = share.to_owned();
    let services_rc = Rc::clone(services);
    let parent_weak = parent.downgrade();
    let cb = Rc::new(RefCell::new(Some(on_mounted)));

    let cb_first = Rc::clone(&cb);
    let h1 = host_owned.clone();
    let s1 = share_owned.clone();
    let srv1 = Rc::clone(&services_rc);
    network_shares::mount_smb_async(&host_owned, &share_owned, None, true, move |res| match res {
        Ok(mounted) => {
            srv1.refresh_drives();
            srv1.notify(Change::Drives);
            if let Some(f) = cb_first.borrow_mut().take() {
                f(mounted.uri);
            }
        }
        Err(MountError::AuthRequired(_)) => {
            let Some(win) = parent_weak.upgrade() else { return };
            let saved = network_shares::lookup_smb_credentials(&h1, Some(&s1));
            let h2 = h1.clone();
            let s2 = s1.clone();
            let srv2 = Rc::clone(&srv1);
            let win_err = win.downgrade();
            show_credentials_dialog(
                &win,
                &format!("Connect to \\\\{h1}\\{s1}"),
                &h1,
                Some(&s1),
                saved.as_ref().map(|c| c.username.as_str()),
                saved.as_ref().map(|c| c.domain.as_str()),
                move |creds, remember| {
                    let srv3 = Rc::clone(&srv2);
                    let h3 = h2.clone();
                    let s3 = s2.clone();
                    network_shares::mount_smb_async(&h2, &s2, Some(creds), remember, move |res2| match res2 {
                        Ok(mounted) => {
                            srv3.refresh_drives();
                            srv3.notify(Change::Drives);
                            if let Some(f) = cb_first.borrow_mut().take() {
                                f(mounted.uri);
                            }
                        }
                        Err(err) => {
                            if let Some(w) = win_err.upgrade() {
                                dialogs::tell(&w, &format!("Connect to \\\\{h3}\\{s3}"), &err.to_string());
                            }
                        }
                    });
                },
            );
        }
        Err(MountError::Failed(msg)) => {
            if let Some(win) = parent_weak.upgrade() {
                dialogs::tell(&win, &format!("Connect to \\\\{h1}\\{s1}"), &msg);
            }
        }
    });
}

/// Native Windows 11-style **"Map Network Drive…"** Fluent modal dialog (`H88`).
#[allow(clippy::too_many_lines)]
pub fn show_map_network_drive_dialog<F>(
    parent: &gtk::Window,
    services: &Rc<Services>,
    initial_target: Option<&str>,
    on_mapped: F,
) where
    F: FnOnce(String) + 'static,
{
    // Compute available drive letters (preferring Z: down to M:, then L: down to D:, never C:).
    let mut used: BTreeSet<char> = BTreeSet::from(['C']);
    for d in services.drives.borrow().iter() {
        if let Some(l) = d.letter {
            used.insert(l.to_ascii_uppercase());
        }
    }
    for m in load_network_drives(&services.dirs) {
        used.insert(m.letter.to_ascii_uppercase());
    }
    let free_letters: Vec<char> = ('M'..='Z').rev().chain(('D'..='L').rev()).filter(|l| !used.contains(l)).collect();
    let default_letter = next_network_drive_letter(&used).unwrap_or('Z');
    let choices: Vec<String> = if free_letters.is_empty() {
        vec![format!("{default_letter}:")]
    } else {
        free_letters.iter().map(|l| format!("{l}:")).collect()
    };
    let str_refs: Vec<&str> = choices.iter().map(String::as_str).collect();

    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let intro = gtk::Label::new(Some(
        "Assign a persistent drive letter to a network folder so it appears under Drives, Terminal, and all apps.",
    ));
    intro.set_xalign(0.0);
    intro.set_wrap(true);
    body.append(&intro);

    let row_letter = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let lbl_letter = gtk::Label::new(Some("Drive:"));
    lbl_letter.set_xalign(0.0);
    lbl_letter.set_size_request(76, -1);
    let dropdown = gtk::DropDown::from_strings(&str_refs);
    dropdown.set_selected(0);
    neodesk_core::a11y::label_dropdown_with(&dropdown, &lbl_letter, None);
    row_letter.append(&lbl_letter);
    row_letter.append(&dropdown);
    body.append(&row_letter);

    let row_folder = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let lbl_folder = gtk::Label::new(Some("Folder:"));
    lbl_folder.set_xalign(0.0);
    lbl_folder.set_size_request(76, -1);
    let folder_entry = gtk::Entry::builder().placeholder_text("\\\\server\\shared").hexpand(true).build();
    if let Some(init) = initial_target {
        folder_entry.set_text(init);
    }
    row_folder.append(&lbl_folder);
    row_folder.append(&folder_entry);
    body.append(&row_folder);

    let row_label = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let lbl_name = gtk::Label::new(Some("Name:"));
    lbl_name.set_xalign(0.0);
    lbl_name.set_size_request(76, -1);
    let label_entry = gtk::Entry::builder().placeholder_text("Optional display name").hexpand(true).build();
    row_label.append(&lbl_name);
    row_label.append(&label_entry);
    body.append(&row_label);

    let creds_hdr = gtk::Label::new(Some("Credentials (stored securely in login keyring):"));
    creds_hdr.set_xalign(0.0);
    creds_hdr.set_margin_top(4);
    body.append(&creds_hdr);

    let user_entry = gtk::Entry::builder()
        .placeholder_text("Username (leave blank for guest or saved keyring)")
        .hexpand(true)
        .build();
    let pass_entry =
        gtk::PasswordEntry::builder().placeholder_text("Password").show_peek_icon(true).hexpand(true).build();
    let domain_entry = gtk::Entry::builder().placeholder_text("Domain / Workgroup (optional)").hexpand(true).build();

    if let Some(init) = initial_target
        && let Some((h, s)) = parse_smb_target(init)
        && let Some(saved) = network_shares::lookup_smb_credentials(&h, s.as_deref())
    {
        user_entry.set_text(&saved.username);
        domain_entry.set_text(&saved.domain);
    }

    body.append(&user_entry);
    body.append(&pass_entry);
    body.append(&domain_entry);

    let reconnect_cb = gtk::CheckButton::with_label("Reconnect at sign-in");
    reconnect_cb.set_active(true);
    let remember_cb = gtk::CheckButton::with_label("Remember credentials in login keyring");
    remember_cb.set_active(true);
    body.append(&reconnect_cb);
    body.append(&remember_cb);

    let status_lbl = gtk::Label::new(None);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    status_lbl.set_visible(false);
    body.append(&status_lbl);

    let services_rc = Rc::clone(services);
    let parent_weak = parent.downgrade();
    let cb = Rc::new(RefCell::new(Some(on_mapped)));
    let letters_rc = Rc::new(choices);

    dialogs::staying(
        parent,
        "Map Network Drive",
        body.upcast_ref(),
        &[("Finish", true), ("Cancel", false)],
        move |ans| {
            if ans != Some(0) {
                return true;
            }
            let target_raw = folder_entry.text().to_string();
            let Some((host, Some(share))) = parse_smb_target(&target_raw) else {
                status_lbl.set_label("Enter both server and share name (for example \\\\server\\shared).");
                status_lbl.set_visible(true);
                return false;
            };
            let selected_idx = usize::try_from(dropdown.selected()).unwrap_or(0);
            let letter = letters_rc
                .get(selected_idx)
                .and_then(|s| s.chars().next())
                .unwrap_or(default_letter)
                .to_ascii_uppercase();
            let custom_label = label_entry.text().trim().to_owned();
            let label = if custom_label.is_empty() { format!("{share} on {host}") } else { custom_label };
            let username = user_entry.text().trim().to_owned();
            let password = pass_entry.text().to_string();
            let domain = domain_entry.text().trim().to_owned();
            let auto_mount = reconnect_cb.is_active();
            let remember = remember_cb.is_active();

            let creds = if username.is_empty() {
                network_shares::lookup_smb_credentials(&host, Some(&share))
            } else {
                let c = SmbCredentials { username: username.clone(), domain: domain.clone(), password };
                if remember {
                    let _ = network_shares::store_smb_credentials(&host, Some(&share), &c);
                }
                Some(c)
            };

            let uri = normalize_smb_uri(&host, &share);
            let mapped = MappedNetworkDrive {
                letter,
                uri: uri.clone(),
                host: host.clone(),
                share: share.clone(),
                label,
                username: (!username.is_empty()).then_some(username),
                domain: (!domain.is_empty()).then_some(domain),
                auto_mount,
            };
            if let Err(err) = upsert_network_drive(&services_rc.dirs, mapped) {
                status_lbl.set_label(&format!("Could not save drive mapping: {err}"));
                status_lbl.set_visible(true);
                return false;
            }

            let srv = Rc::clone(&services_rc);
            let cb_done = Rc::clone(&cb);
            let p_err = parent_weak.clone();
            network_shares::mount_smb_async(&host, &share, creds, remember, move |res| {
                srv.refresh_drives();
                srv.notify(Change::Drives);
                match res {
                    Ok(mounted) => {
                        if let Some(f) = cb_done.borrow_mut().take() {
                            f(mounted.uri);
                        }
                    }
                    Err(err) => {
                        if let Some(w) = p_err.upgrade() {
                            dialogs::tell(&w, &format!("Map Network Drive ({letter}:)"), &err.to_string());
                        }
                    }
                }
            });
            true
        },
    );
}

/// Disconnect a mapped network drive: removes it from `network-drives.toml`, unmounts GVFS, refreshes drives &
/// runtime drive-letter symlinks (`$XDG_RUNTIME_DIR/neodesk/drives/`).
pub fn disconnect_network_drive<F>(services: &Rc<Services>, letter: Option<char>, uri: Option<&str>, on_done: F)
where
    F: FnOnce() + 'static,
{
    let _ = remove_network_drive(&services.dirs, letter, uri);
    let srv = Rc::clone(services);
    if let Some(u) = uri {
        network_shares::unmount_smb_async(u, move |_| {
            srv.refresh_drives();
            srv.notify(Change::Drives);
            on_done();
        });
    } else {
        srv.refresh_drives();
        srv.notify(Change::Drives);
        on_done();
    }
}
