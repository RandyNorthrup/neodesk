// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass **Target Drive Share** surface (`neodesk drive-share`, `H178`).
//!
//! Exposes selected local drives and folders with full Read/Write access **strictly while enabled**
//! over Thunderbolt / USB-C (`thunderbolt_net`, optional hardware USB-C UDC Mass Storage, or local
//! network for iPhone/iPad/macOS/Windows reachability). Turning the master switch off or closing
//! the window immediately invokes `neodesk-helper drive-share-stop` so no drive is ever left shared.

use std::cell::{Cell, RefCell};
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use neodesk_core::drive_share::{
    self, DEFAULT_SMB_PORT, DriveShareRequest, DriveShareStatus, ShareSpec, ShareTransport, ShareableDrive,
    TransportCapabilities,
};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::render::neodesk_css::APP_CHROME_CLASS;
use neodesk_services::qr::{self, QrMatrix};

const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
const PKEXEC: &str = "/usr/bin/pkexec";
const WINDOW_WIDTH: i32 = 660;
const WINDOW_HEIGHT: i32 = 640;

const CSS: &str = "
window.neodesk-drive-share {
  background: linear-gradient(168deg, var(--neodesk-glass) 0%, var(--neodesk-deep) 52%, var(--neodesk-bg) 100%);
  color: var(--neodesk-light);
}
.ds-card {
  background: color-mix(in srgb, var(--neodesk-light) 5%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 22%, transparent);
  border-radius: 14px;
  padding: 12px 14px;
}
.ds-card-active {
  background: color-mix(in srgb, var(--nd-ok) 12%, transparent);
  border: 1px solid color-mix(in srgb, var(--nd-ok) 45%, transparent);
  border-radius: 14px;
  padding: 12px 14px;
}
window.neodesk-drive-share.ds-compact .ds-card,
window.neodesk-drive-share.ds-compact .ds-card-active {
  padding: 10px 12px;
}
.ds-title {
  font-size: 15px;
  font-weight: 700;
  color: var(--neodesk-hi);
}
.ds-subtitle {
  font-size: 12px;
  color: color-mix(in srgb, var(--neodesk-light) 78%, transparent);
}
.ds-section {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.6px;
  color: color-mix(in srgb, var(--neodesk-light) 68%, transparent);
}
.ds-pill-off {
  background: color-mix(in srgb, var(--neodesk-light) 8%, transparent);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 24%, transparent);
  border-radius: 999px;
  padding: 3px 10px;
  font-size: 11px;
  font-weight: 600;
  color: color-mix(in srgb, var(--neodesk-light) 88%, transparent);
}
.ds-pill-live {
  background: color-mix(in srgb, var(--nd-ok) 22%, transparent);
  border: 1px solid color-mix(in srgb, var(--nd-ok) 52%, transparent);
  border-radius: 999px;
  padding: 3px 10px;
  font-size: 11px;
  font-weight: 700;
  color: var(--nd-ok);
}
.ds-warn-badge {
  background: color-mix(in srgb, var(--nd-warn) 20%, transparent);
  border: 1px solid color-mix(in srgb, var(--nd-warn) 48%, transparent);
  border-radius: 999px;
  padding: 2px 8px;
  font-size: 10px;
  font-weight: 600;
  color: var(--nd-warn);
}
.ds-mono {
  font-family: monospace;
  font-size: 12.5px;
  font-weight: 700;
  color: var(--neodesk-hi);
}
.ds-qr-frame {
  background: #ffffff;
  border-radius: 12px;
  padding: 8px;
}
button.ds-btn {
  background: color-mix(in srgb, var(--neodesk-light) 8%, transparent);
  color: var(--neodesk-light);
  border: 1px solid color-mix(in srgb, var(--neodesk-light) 24%, transparent);
  border-radius: 9px;
  padding: 4px 10px;
  box-shadow: none;
}
button.ds-btn:hover {
  background: color-mix(in srgb, var(--neodesk-accent) 34%, transparent);
  border-color: var(--neodesk-accent);
  color: var(--neodesk-hi);
}
";

struct DriveRow {
    drive: ShareableDrive,
    check: gtk::CheckButton,
}

struct Inner {
    dirs: XdgDirs,
    window: gtk::Window,
    status_pill: gtk::Label,
    master_switch: gtk::Switch,
    transport_dropdown: gtk::DropDown,
    transport_hint: gtk::Label,
    drives_box: gtk::Box,
    drive_rows: RefCell<Vec<DriveRow>>,
    live_revealer: gtk::Revealer,
    uri_label: gtk::Label,
    unc_label: gtk::Label,
    cred_label: gtk::Label,
    qr_area: gtk::DrawingArea,
    qr_matrix: Rc<RefCell<Option<QrMatrix>>>,
    error_label: gtk::Label,
    active: Cell<bool>,
    busy: Cell<bool>,
    suppress_switch: Cell<bool>,
    current_pin: RefCell<String>,
    current_uri: RefCell<String>,
    current_unc: RefCell<String>,
}

/// Frosted-glass Thunderbolt / USB-C Target Drive Sharing window.
#[derive(Clone)]
pub struct DriveShareSurface(Rc<Inner>);

impl DriveShareSurface {
    /// Construct the hidden Target Drive Share window, styled in the active NeoDesk theme.
    #[must_use]
    #[allow(clippy::too_many_lines)] // builds the complete Target Drive Share panel and live connection card
    pub fn new(dirs: &XdgDirs, display: &gdk::Display) -> Self {
        neodesk_services::theming::install_app_chrome(display);
        neodesk_services::theming::install(
            display,
            "shell-drive-share",
            CSS,
            neodesk_services::theming::ABOVE_APPLICATION,
        );

        let window = gtk::Window::builder()
            .title("Target Drive Share")
            .default_width(WINDOW_WIDTH)
            .default_height(WINDOW_HEIGHT)
            .hide_on_close(true)
            .build();
        window.add_css_class(APP_CHROME_CLASS);
        window.add_css_class("neodesk-drive-share");

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(18)
            .margin_end(18)
            .build();

        // Master Toggle Header Card.
        let header_card =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).css_classes(["ds-card"]).build();
        let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
        let title_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let title = gtk::Label::builder()
            .label("Thunderbolt & USB-C Target Drive Mode")
            .css_classes(["ds-title"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .hexpand(true)
            .build();
        let status_pill = gtk::Label::builder()
            .label("OFF — Drives Private")
            .css_classes(["ds-pill-off"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title_row.append(&title);
        title_row.append(&status_pill);
        let status_detail = gtk::Label::builder()
            .label("Share selected drives with Read/Write access for Windows, macOS, iOS, iPadOS & Linux — only while enabled.")
            .css_classes(["ds-subtitle"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .build();
        title_col.append(&title_row);
        title_col.append(&status_detail);

        let master_switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        master_switch.update_property(&[gtk::accessible::Property::Label("Enable Target Drive Mode")]);
        header_card.append(&title_col);
        header_card.append(&master_switch);
        root.append(&header_card);

        // Transport Selector Card.
        let transport_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["ds-card"]).build();
        let transport_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let transport_lbl = gtk::Label::builder()
            .label("Connection Transport")
            .css_classes(["ds-section"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .hexpand(true)
            .build();
        let transport_dropdown = build_transport_dropdown();
        crate::ui::a11y::dropdown_labelled_by(&transport_dropdown, &transport_lbl, None);
        let refresh_btn =
            gtk::Button::builder().label("Rescan Drives").css_classes(["ds-btn"]).valign(gtk::Align::Center).build();
        transport_row.append(&transport_lbl);
        transport_row.append(&refresh_btn);
        let transport_hint = gtk::Label::builder()
            .css_classes(["ds-subtitle"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .build();
        transport_card.append(&transport_row);
        transport_card.append(&transport_dropdown);
        transport_card.append(&transport_hint);
        root.append(&transport_card);

        // Drives Picker Card.
        let drives_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["ds-card"]).build();
        let drives_hdr = gtk::Label::builder()
            .label("DRIVES EXPOSED WITH READ / WRITE ACCESS (ACTIVE SESSION ONLY)")
            .css_classes(["ds-section"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .build();
        let drives_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        drives_card.append(&drives_hdr);
        drives_card.append(&drives_box);
        root.append(&drives_card);

        // Error banner (hidden unless needed).
        let error_label = gtk::Label::builder()
            .css_classes(["ds-warn-badge"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .visible(false)
            .build();
        root.append(&error_label);

        // Live Connection Details Card (revealed ONLY while sharing is active).
        let live_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(16)
            .css_classes(["ds-card-active"])
            .build();
        let conn_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).hexpand(true).build();
        let conn_hdr = gtk::Label::builder()
            .label("CONNECT FROM ANY DEVICE")
            .css_classes(["ds-section"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .build();
        let uri_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let uri_label = gtk::Label::builder()
            .css_classes(["ds-mono"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .selectable(true)
            .hexpand(true)
            .build();
        let copy_uri_btn =
            gtk::Button::builder().label("Copy").css_classes(["ds-btn"]).valign(gtk::Align::Center).build();
        uri_row.append(&uri_label);
        uri_row.append(&copy_uri_btn);

        let unc_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let unc_label = gtk::Label::builder()
            .css_classes(["ds-mono"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .selectable(true)
            .hexpand(true)
            .build();
        let copy_unc_btn =
            gtk::Button::builder().label("Copy").css_classes(["ds-btn"]).valign(gtk::Align::Center).build();
        unc_row.append(&unc_label);
        unc_row.append(&copy_unc_btn);

        let cred_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let cred_label = gtk::Label::builder()
            .css_classes(["ds-mono"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .selectable(true)
            .hexpand(true)
            .build();
        let copy_pin_btn =
            gtk::Button::builder().label("Copy PIN").css_classes(["ds-btn"]).valign(gtk::Align::Center).build();
        cred_row.append(&cred_label);
        cred_row.append(&copy_pin_btn);

        let tips = gtk::Label::builder()
            .label(
                "• macOS: Finder → ⌘K → paste smb:// (or click NeoDesk in Network)\n\
                 • iOS / iPadOS: Files → ••• → Connect to Server (or scan QR)\n\
                 • Windows: File Explorer address bar → paste \\\\IP\\ (or Map Network Drive)\n\
                 • Linux: File Explorer → paste smb://",
            )
            .css_classes(["ds-subtitle"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .build();
        conn_col.append(&conn_hdr);
        conn_col.append(&uri_row);
        conn_col.append(&unc_row);
        conn_col.append(&cred_row);
        conn_col.append(&tips);

        let qr_matrix: Rc<RefCell<Option<QrMatrix>>> = Rc::new(RefCell::new(None));
        let qr_area = gtk::DrawingArea::builder().content_width(148).content_height(148).build();
        {
            let qr_draw = Rc::clone(&qr_matrix);
            qr_area.set_draw_func(move |_area, cr, width, height| {
                cr.set_source_rgb(1.0, 1.0, 1.0);
                let _ = cr.paint();
                let Some(matrix) = qr_draw.borrow().clone() else { return };
                let quiet = 2_usize;
                let total = matrix.size + quiet * 2;
                #[allow(clippy::cast_precision_loss)]
                let total_f = total as f64;
                let cell = (f64::from(width.min(height)) / total_f).floor().max(1.0);
                let span = cell * total_f;
                let ox = ((f64::from(width) - span) / 2.0).floor();
                let oy = ((f64::from(height) - span) / 2.0).floor();
                cr.set_source_rgb(0.07, 0.07, 0.09);
                for y in 0..matrix.size {
                    for x in 0..matrix.size {
                        if matrix.get(x, y) {
                            #[allow(clippy::cast_precision_loss)]
                            let (px, py) = ((x + quiet) as f64, (y + quiet) as f64);
                            cr.rectangle(ox + px * cell, oy + py * cell, cell, cell);
                        }
                    }
                }
                let _ = cr.fill();
            });
        }
        let qr_frame = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["ds-qr-frame"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        qr_frame.append(&qr_area);

        live_card.append(&conn_col);
        live_card.append(&qr_frame);

        let live_revealer = gtk::Revealer::builder()
            .child(&live_card)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(180)
            .reveal_child(false)
            .build();
        root.append(&live_revealer);

        let scroller = gtk::ScrolledWindow::builder()
            .child(&root)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .vexpand(true)
            .build();
        let overlay = gtk::Overlay::builder().child(&scroller).build();
        wire_responsive(&overlay, &window, &root, &title_row, &live_card, &qr_frame);
        window.set_child(Some(&overlay));

        let surface = Self(Rc::new(Inner {
            dirs: dirs.clone(),
            window: window.clone(),
            status_pill,
            master_switch: master_switch.clone(),
            transport_dropdown,
            transport_hint,
            drives_box,
            drive_rows: RefCell::new(Vec::new()),
            live_revealer,
            uri_label,
            unc_label,
            cred_label,
            qr_area,
            qr_matrix,
            error_label,
            active: Cell::new(false),
            busy: Cell::new(false),
            suppress_switch: Cell::new(false),
            current_pin: RefCell::new(String::new()),
            current_uri: RefCell::new(String::new()),
            current_unc: RefCell::new(String::new()),
        }));

        surface.refresh_drives_and_transport();

        // Rescan drives button.
        {
            let this = surface.clone();
            refresh_btn.connect_clicked(move |_| this.refresh_drives_and_transport());
        }

        // Copy buttons.
        {
            let this = surface.clone();
            copy_uri_btn.connect_clicked(move |_| this.copy_text(&this.0.current_uri.borrow()));
        }
        {
            let this = surface.clone();
            copy_unc_btn.connect_clicked(move |_| this.copy_text(&this.0.current_unc.borrow()));
        }
        {
            let this = surface.clone();
            copy_pin_btn.connect_clicked(move |_| this.copy_text(&this.0.current_pin.borrow()));
        }

        // Master switch toggles sharing cleanly via neodesk-helper.
        {
            let this = surface.clone();
            master_switch.connect_state_set(move |_, want_on| {
                if this.0.suppress_switch.get() {
                    return glib::Propagation::Proceed;
                }
                if this.0.busy.get() {
                    return glib::Propagation::Stop;
                }
                if want_on {
                    this.start_sharing();
                } else {
                    this.stop_sharing();
                }
                glib::Propagation::Stop
            });
        }

        // Strict active-only safety: closing the Target Drive Share window automatically stops sharing!
        {
            let this = surface.clone();
            window.connect_close_request(move |_| {
                if this.0.active.get() {
                    this.stop_sharing();
                }
                glib::Propagation::Proceed
            });
        }

        surface
    }

    /// Underlying GTK window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.0.window
    }

    /// Toggle visibility of the Target Drive Share window (`true` = now visible).
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.0.window.is_visible() {
            if self.0.active.get() {
                self.stop_sharing();
            }
            self.0.window.set_visible(false);
            false
        } else {
            self.refresh_drives_and_transport();
            self.0.window.present();
            true
        }
    }

    /// Explicitly open or close the window (used by `neodesk drive-share [open|close|toggle|stop]`).
    ///
    /// # Errors
    /// Returns an error if `action` is not a recognized `drive-share` command.
    pub fn handle_request(&self, action: &str) -> Result<serde_json::Value, String> {
        match action {
            "" | "toggle" => Ok(serde_json::json!({ "open": self.toggle(), "active": self.0.active.get() })),
            "open" => {
                self.refresh_drives_and_transport();
                self.0.window.present();
                Ok(serde_json::json!({ "open": true, "active": self.0.active.get() }))
            }
            "close" => {
                if self.0.active.get() {
                    self.stop_sharing();
                }
                self.0.window.set_visible(false);
                Ok(serde_json::json!({ "open": false, "active": false }))
            }
            "stop" => {
                self.stop_sharing();
                Ok(serde_json::json!({ "open": self.0.window.is_visible(), "active": false }))
            }
            "status" => Ok(serde_json::json!({ "open": self.0.window.is_visible(), "active": self.0.active.get() })),
            other => Err(format!("drive-share: unknown action {other:?} (toggle, open, close, stop, status)")),
        }
    }

    fn copy_text(&self, value: &str) {
        if !value.is_empty() {
            self.0.window.clipboard().set_text(value);
        }
    }

    fn refresh_drives_and_transport(&self) {
        let caps = TransportCapabilities::detect();
        let mut parts = Vec::new();
        if caps.thunderbolt_ifaces.is_empty() {
            parts.push("Thunderbolt peer link activates automatically on cable connect (thunderbolt_net)".to_owned());
        } else {
            parts.push(format!("Thunderbolt ready ({})", caps.thunderbolt_ifaces.join(", ")));
        }
        if !caps.udc_controllers.is_empty() {
            parts.push(format!("USB-C Direct Block UDC ({})", caps.udc_controllers.join(", ")));
        }
        if !caps.lan_ifaces.is_empty() {
            parts.push(format!("LAN/Wi-Fi ({})", caps.lan_ifaces.join(", ")));
        }
        if !caps.smbd_available {
            parts.push("Samba (`smbd`) missing — install `samba`".to_owned());
        }
        self.0.transport_hint.set_label(&parts.join("  •  "));

        while let Some(child) = self.0.drives_box.first_child() {
            self.0.drives_box.remove(&child);
        }
        let mut rows = Vec::new();
        for drive in drive_share::discover_shareable_drives(&self.0.dirs.home) {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
            let cap = drive_share::format_capacity(drive.total_bytes);
            let label = if cap.is_empty() {
                format!("{}  ({})", drive.name, drive.path.display())
            } else {
                format!("{}  —  {}  ({})", drive.name, cap, drive.path.display())
            };
            let check_lbl = gtk::Label::builder()
                .label(&label)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .width_chars(1)
                .hexpand(true)
                .build();
            let check =
                gtk::CheckButton::builder().child(&check_lbl).active(drive.default_selected).hexpand(true).build();
            row.append(&check);
            if drive.is_system_root {
                let warn = gtk::Label::builder()
                    .label("Full OS R/W")
                    .css_classes(["ds-warn-badge"])
                    .valign(gtk::Align::Center)
                    .build();
                row.append(&warn);
            }
            self.0.drives_box.append(&row);
            rows.push(DriveRow { drive, check });
        }
        self.0.drive_rows.replace(rows);

        // Reflect any already-live session from tmpfs state.json.
        let state_path = Path::new(drive_share::RUNTIME_DIR).join("state.json");
        if let Ok(raw) = std::fs::read_to_string(&state_path)
            && let Ok(status) = DriveShareStatus::from_json(&raw)
            && status.active
        {
            self.apply_active_ui(&status, &self.0.current_pin.borrow());
        }
    }

    fn set_switch_visual(&self, active: bool) {
        self.0.suppress_switch.set(true);
        self.0.master_switch.set_active(active);
        self.0.master_switch.set_state(active);
        self.0.suppress_switch.set(false);
    }

    fn show_error(&self, msg: &str) {
        if msg.is_empty() {
            self.0.error_label.set_visible(false);
        } else {
            self.0.error_label.set_label(msg);
            self.0.error_label.set_visible(true);
        }
    }

    fn start_sharing(&self) {
        let shares: Vec<ShareSpec> = self
            .0
            .drive_rows
            .borrow()
            .iter()
            .filter(|r| r.check.is_active())
            .map(|r| ShareSpec { name: r.drive.name.clone(), path: r.drive.path.display().to_string(), writable: true })
            .collect();
        if shares.is_empty() {
            self.show_error("Select at least one drive or folder to share.");
            self.set_switch_visual(false);
            return;
        }

        let caps = TransportCapabilities::detect();
        let direct_only = self.0.transport_dropdown.selected() == 1;
        let mut interfaces = Vec::new();
        interfaces.extend(caps.thunderbolt_ifaces.iter().cloned());
        interfaces.extend(caps.usb_ifaces.iter().cloned());
        if !direct_only {
            interfaces.extend(caps.lan_ifaces.iter().cloned());
        }
        if interfaces.is_empty() {
            if direct_only {
                self.show_error("No Thunderbolt or USB-C peer link detected yet. Connect the cable or switch to Thunderbolt + Local Network.");
                self.set_switch_visual(false);
                return;
            }
            interfaces.push("lo".to_owned());
        }

        let unix_user = std::env::var("USER").unwrap_or_else(|_| drive_share::DEFAULT_SHARE_USER.to_owned());
        let pin = drive_share::generate_ephemeral_pin();
        let req = DriveShareRequest {
            unix_user,
            pin: pin.clone(),
            interfaces,
            transport: if direct_only { ShareTransport::ThunderboltOnly } else { ShareTransport::ThunderboltAndLan },
            port: DEFAULT_SMB_PORT,
            advertise_mdns: true,
            gadget_block_device: None,
            shares,
        };
        let Ok(payload) = req.to_json() else {
            self.show_error("Failed to build Target Drive Share request.");
            self.set_switch_visual(false);
            return;
        };

        self.show_error("");
        self.0.busy.set(true);
        self.0.status_pill.set_label("Starting…");
        self.0.current_pin.replace(pin.clone());

        let (tx, rx) = std::sync::mpsc::channel::<Result<DriveShareStatus, String>>();
        std::thread::spawn(move || {
            let res = invoke_helper_start(&payload);
            let _ = tx.send(res);
        });

        let this = self.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(60), move || {
            let Ok(result) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.0.busy.set(false);
            match result {
                Ok(status) => this.apply_active_ui(&status, &pin),
                Err(err) => {
                    this.0.active.set(false);
                    this.set_switch_visual(false);
                    this.0.status_pill.set_label("OFF — Drives Private");
                    this.0.status_pill.remove_css_class("ds-pill-live");
                    this.0.status_pill.add_css_class("ds-pill-off");
                    this.0.live_revealer.set_reveal_child(false);
                    this.show_error(&err);
                }
            }
            glib::ControlFlow::Break
        });
    }

    fn apply_active_ui(&self, status: &DriveShareStatus, pin: &str) {
        self.0.active.set(true);
        self.set_switch_visual(true);
        self.show_error("");
        self.0.status_pill.set_label("ACTIVE — Read/Write Live");
        self.0.status_pill.remove_css_class("ds-pill-off");
        self.0.status_pill.add_css_class("ds-pill-live");
        let uri = status.primary_smb_uri().unwrap_or_else(|| format!("smb://{}.local", status.hostname));
        let unc = status.primary_windows_unc().unwrap_or_else(|| format!(r"\\{}.local\", status.hostname));
        let user = std::env::var("USER").unwrap_or_else(|_| drive_share::DEFAULT_SHARE_USER.to_owned());
        self.0.current_uri.replace(uri.clone());
        self.0.current_unc.replace(unc.clone());
        let uri_text = format!("macOS / iOS / Linux:  {uri}");
        let unc_text = format!("Windows Explorer:     {unc}");
        let pin_shown = if pin.is_empty() { "(active session)" } else { pin };
        let cred_text = format!("User: {user}    One-Time PIN: {pin_shown}");
        self.0.uri_label.set_label(&uri_text);
        self.0.uri_label.set_tooltip_text(Some(&uri_text));
        self.0.unc_label.set_label(&unc_text);
        self.0.unc_label.set_tooltip_text(Some(&unc_text));
        self.0.cred_label.set_label(&cred_text);
        self.0.cred_label.set_tooltip_text(Some(&cred_text));
        self.0.qr_matrix.replace(qr::encode(uri.as_bytes()));
        self.0.qr_area.queue_draw();
        self.0.live_revealer.set_reveal_child(true);
    }

    fn stop_sharing(&self) {
        self.0.busy.set(true);
        self.0.active.set(false);
        self.0.current_pin.borrow_mut().clear();
        self.0.live_revealer.set_reveal_child(false);
        self.0.status_pill.set_label("Stopping…");
        self.set_switch_visual(false);

        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::spawn(move || {
            let _ = tx.send(invoke_helper_stop());
        });

        let this = self.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(60), move || {
            let Ok(result) = rx.try_recv() else {
                return glib::ControlFlow::Continue;
            };
            this.0.busy.set(false);
            this.0.status_pill.set_label("OFF — Drives Private");
            this.0.status_pill.remove_css_class("ds-pill-live");
            this.0.status_pill.add_css_class("ds-pill-off");
            if let Err(err) = result {
                this.show_error(&err);
            } else {
                this.show_error("");
            }
            glib::ControlFlow::Break
        });
    }
}

fn make_transport_factory(wrap: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let label = if wrap {
            gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .max_width_chars(42)
                .build()
        } else {
            gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .max_width_chars(42)
                .hexpand(true)
                .build()
        };
        item.set_child(Some(&label));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let (Some(label), Some(option)) =
            (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>())
        {
            label.set_label(&option.string());
        }
    });
    factory
}

fn build_transport_dropdown() -> gtk::DropDown {
    let transport_model = gtk::StringList::new(&[
        "Thunderbolt / USB-C + Local Network (Windows, macOS, iOS, iPadOS, Linux)",
        "Thunderbolt / USB-C Direct Cable Only",
    ]);
    let dropdown = gtk::DropDown::new(Some(transport_model), gtk::Expression::NONE);
    dropdown.set_hexpand(true);
    dropdown.set_factory(Some(&make_transport_factory(false)));
    dropdown.set_list_factory(Some(&make_transport_factory(true)));
    dropdown.set_selected(0);
    dropdown
}

fn wire_responsive(
    overlay: &gtk::Overlay,
    window: &gtk::Window,
    root: &gtk::Box,
    title_row: &gtk::Box,
    live_card: &gtk::Box,
    qr_frame: &gtk::Box,
) {
    let sizer = gtk::DrawingArea::builder().can_target(false).accessible_role(gtk::AccessibleRole::None).build();
    let last_state: Cell<Option<(bool, bool)>> = Cell::new(None);
    let win_ref = window.clone();
    let root_ref = root.clone();
    let title_ref = title_row.clone();
    let live_ref = live_card.clone();
    let qr_ref = qr_frame.clone();
    sizer.connect_resize(move |_, width, _| {
        if width <= 0 {
            return;
        }
        let state = (width < 640, width < 520);
        if last_state.replace(Some(state)) == Some(state) {
            return;
        }
        let (narrow, compact) = state;
        let win = win_ref.clone();
        let root = root_ref.clone();
        let title_row = title_ref.clone();
        let live_card = live_ref.clone();
        let qr_frame = qr_ref.clone();
        glib::idle_add_local_once(move || {
            if narrow {
                title_row.set_orientation(gtk::Orientation::Vertical);
                title_row.set_spacing(6);
                live_card.set_orientation(gtk::Orientation::Vertical);
                live_card.set_spacing(12);
                qr_frame.set_halign(gtk::Align::Center);
            } else {
                title_row.set_orientation(gtk::Orientation::Horizontal);
                title_row.set_spacing(10);
                live_card.set_orientation(gtk::Orientation::Horizontal);
                live_card.set_spacing(16);
                qr_frame.set_halign(gtk::Align::End);
            }
            if compact {
                win.add_css_class("ds-compact");
                root.set_margin_start(10);
                root.set_margin_end(10);
                root.set_margin_top(10);
                root.set_margin_bottom(10);
                root.set_spacing(10);
            } else {
                win.remove_css_class("ds-compact");
                root.set_margin_start(18);
                root.set_margin_end(18);
                root.set_margin_top(16);
                root.set_margin_bottom(16);
                root.set_spacing(14);
            }
        });
    });
    overlay.add_overlay(&sizer);
}

fn invoke_helper_start(payload_json: &str) -> Result<DriveShareStatus, String> {
    if !Path::new(HELPER).is_file() {
        return Err(format!("{HELPER} is not installed"));
    }
    let mut child = Command::new(PKEXEC)
        .args([HELPER, "drive-share-start"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to launch target drive share helper: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload_json.as_bytes());
    }
    let out = child.wait_with_output().map_err(|err| format!("helper wait failed: {err}"))?;
    if !out.status.success() {
        let err_msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err_msg.is_empty() {
            "Target Drive Share was canceled or failed to start.".to_owned()
        } else {
            err_msg
        });
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    DriveShareStatus::from_json(stdout.trim())
}

fn invoke_helper_stop() -> Result<(), String> {
    if !Path::new(HELPER).is_file() {
        return Ok(());
    }
    let out = Command::new(PKEXEC)
        .args([HELPER, "drive-share-stop"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| format!("failed to stop target drive share: {err}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "Failed to stop Target Drive Share.".to_owned() } else { msg });
    }
    Ok(())
}
