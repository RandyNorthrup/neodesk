// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass **NeoDesk Device Manager** (`neodesk devices`, `H237`).
//!
//! Built on [`Overlay`] using NeoDesk's theme-native frosted-glass sheet (`neodesk-glass neodesk-sheet`),
//! delivering a meaningful Windows-Device-Manager experience tailored for Linux / NeoDesk OS:
//! - Root computer node (`hostname · Kernel · Firmware`) and live summary health badges
//! - Categorized, expandable hardware tree across all 14 Windows-familiar categories
//! - Live search across device names, manufacturers, drivers, and Hardware IDs (`PCI\VEN_...`, `USB\VID_...`)
//! - **Scan for hardware changes** (non-blocking PCI / SCSI / USB / udev rescan + inventory refresh)
//! - **Show hidden devices** toggle revealing PCI bridges, USB root hubs, virtual power/firmware nodes
//! - Multi-tab **Properties** inspector (`General`, `Driver`, `Details`, `Resources`) with 1-click Copy,
//!   safe **Enable / Disable** & **Reload Driver** via `neodesk-helper` (with critical hardware guards),
//!   and direct jump into **Input Settings** for mice, trackpads, touchscreens, smart pencils, and keyboards.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use neodesk_core::devices::{DeviceCategory, DeviceEntry, DeviceHealth, DeviceInventory, InputKind};
use neodesk_core::responsive::{self, Orientation};
use serde_json::{Value, json};

use crate::ui::{a11y, overlay::Overlay, style};

/// Overlay sheet width in logical pixels.
pub const WIDTH_PX: i32 = 1080;
/// Overlay sheet height in logical pixels.
pub const HEIGHT_PX: i32 = 700;
/// Left hardware tree pane width in logical pixels.
const TREE_WIDTH_PX: i32 = 420;
/// Background worker polling interval while an async scan/helper op is running.
const POLL_INTERVAL: Duration = Duration::from_millis(45);
/// Privileged OS helper binary.
const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
/// Polkit elevation wrapper.
const PKEXEC: &str = "/usr/bin/pkexec";

/// Theme-adaptive styling layered over NeoDesk's shared `.neodesk-glass` stylesheet (zero hard-coded theme colours).
pub const CSS: &str = "
.dm-sheet { padding: 18px 20px; }
.dm-sheet.dm-compact { padding: 10px; }
.dm-sheet.dm-compact .dm-card { padding: 10px; }
.dm-sheet.dm-compact .dm-tab-btn { padding: 4px 10px; }
.dm-title { font-size: 14pt; font-weight: 800; }
.dm-subtitle { font-size: 9pt; opacity: 0.74; }
.dm-section { font-size: 8.5pt; font-weight: 700; letter-spacing: 0.8px; opacity: 0.68; }
.dm-card {
  padding: 12px 14px;
  border-radius: 12px;
  background: rgba(255, 255, 255, 0.045);
  border: 1px solid rgba(255, 255, 255, 0.09);
}
.dm-pane {
  padding: 8px;
  border-radius: 14px;
  background: rgba(255, 255, 255, 0.035);
  border: 1px solid rgba(255, 255, 255, 0.08);
}
.dm-cat-btn {
  padding: 6px 8px;
  border-radius: 9px;
  background: rgba(255, 255, 255, 0.03);
  border: none;
}
.dm-cat-btn:hover { background: rgba(255, 255, 255, 0.085); }
.dm-cat-label { font-weight: 700; font-size: 9.5pt; }
.dm-cat-count {
  font-size: 8pt;
  font-weight: 700;
  padding: 1px 7px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.10);
  opacity: 0.85;
}
.dm-dev-btn {
  padding: 6px 10px 6px 26px;
  border-radius: 9px;
  background: transparent;
  border: 1px solid transparent;
}
.dm-dev-btn:hover { background: rgba(255, 255, 255, 0.075); }
.dm-dev-btn.dm-selected {
  background: rgba(255, 255, 255, 0.14);
  border-color: rgba(255, 255, 255, 0.24);
}
/* The list cuts off what its rows draw outside of themselves. */
.dm-pane button.dm-cat-btn:focus-visible, .dm-pane button.dm-dev-btn:focus-visible { outline-offset: -2px; }
.dm-dev-name { font-size: 9.5pt; font-weight: 600; }
.dm-dev-sub { font-size: 8pt; opacity: 0.70; }
.dm-pill {
  padding: 2px 9px;
  border-radius: 999px;
  font-size: 8pt;
  font-weight: 700;
  background: rgba(255, 255, 255, 0.09);
  border: 1px solid rgba(255, 255, 255, 0.14);
}
.dm-pill-ok {
  background: color-mix(in srgb, var(--nd-ok, #76e09e) 20%, transparent);
  border-color: color-mix(in srgb, var(--nd-ok, #76e09e) 48%, transparent);
  color: var(--nd-ok, #76e09e);
}
.dm-pill-warn {
  background: color-mix(in srgb, var(--nd-warn, #f0c274) 22%, transparent);
  border-color: color-mix(in srgb, var(--nd-warn, #f0c274) 52%, transparent);
  color: var(--nd-warn, #f0c274);
}
.dm-pill-dim {
  background: rgba(255, 255, 255, 0.06);
  border-color: rgba(255, 255, 255, 0.12);
  opacity: 0.72;
}
.dm-tab-btn {
  padding: 5px 14px;
  border-radius: 9px;
  font-size: 9pt;
  font-weight: 600;
}
.dm-tab-btn.dm-tab-active {
  background: rgba(255, 255, 255, 0.18);
  border-color: rgba(255, 255, 255, 0.30);
}
.dm-prop-key { font-size: 8.5pt; opacity: 0.72; font-weight: 600; }
.dm-prop-val { font-size: 9pt; }
.dm-mono { font-family: monospace; font-size: 8.5pt; }
.dm-status-box {
  padding: 10px 12px;
  border-radius: 10px;
  background: rgba(255, 255, 255, 0.045);
  border: 1px solid rgba(255, 255, 255, 0.10);
}
.dm-status-warn {
  background: color-mix(in srgb, var(--nd-warn, #f0c274) 14%, transparent);
  border-color: color-mix(in srgb, var(--nd-warn, #f0c274) 38%, transparent);
}
.dm-danger-btn {
  background: color-mix(in srgb, var(--nd-danger, #e8737c) 22%, transparent);
  border-color: color-mix(in srgb, var(--nd-danger, #e8737c) 45%, transparent);
}
.dm-footer { font-size: 8.5pt; opacity: 0.78; }
";

/// Properties inspector tab in Windows Device Manager style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    /// Device status, bus/location summary, Enable/Disable, Reload Driver, Input Settings jump.
    General,
    /// Kernel driver module, version, binding state, and safe driver reload.
    Driver,
    /// Windows-style Hardware IDs (`PCI\VEN_...`, `USB\VID_...`, `HID\VID_...`) and full properties table.
    Details,
    /// IRQ lines, MMIO BAR memory ranges, USB power draw, and storage/compute capacities.
    Resources,
}

impl InspectorTab {
    const ALL: [Self; 4] = [Self::General, Self::Driver, Self::Details, Self::Resources];

    const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Driver => "Driver",
            Self::Details => "Details",
            Self::Resources => "Resources",
        }
    }
}

/// Callback invoked when the user clicks "Configure in Input Settings" on an input device.
pub type OpenInputSettings = Rc<dyn Fn()>;

struct Inner {
    surface: Overlay,
    _css: gtk::CssProvider,
    open_input_settings: OpenInputSettings,
    inventory: RefCell<DeviceInventory>,
    expanded: RefCell<HashSet<DeviceCategory>>,
    selected_id: RefCell<Option<String>>,
    active_tab: Cell<InspectorTab>,
    show_hidden: Cell<bool>,
    query: RefCell<String>,
    busy: Cell<bool>,
    compact_props: Cell<bool>,
    // Widgets updated dynamically
    subtitle_label: gtk::Label,
    summary_pill: gtk::Label,
    health_pill: gtk::Label,
    search_entry: gtk::SearchEntry,
    scan_btn: gtk::Button,
    tree_box: gtk::Box,
    detail_box: gtk::Box,
    footer_label: gtk::Label,
}

/// Centered frosted-glass Windows-style Device Manager overlay (`neodesk devices`).
#[derive(Clone)]
pub struct DeviceManager {
    inner: Rc<Inner>,
}

impl DeviceManager {
    /// Construct the hidden Device Manager overlay surface.
    #[must_use]
    #[allow(clippy::too_many_lines)] // lays out header, toolbar, split tree/properties panes, and footer
    pub fn new(open_input_settings: OpenInputSettings) -> Self {
        let css = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let surface = Overlay::new("neodesk-devices", "Device Manager", true);

        let sheet = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        sheet.add_css_class("neodesk-glass");
        sheet.add_css_class("neodesk-sheet");
        sheet.add_css_class("dm-sheet");

        // Header row: icon + title/host node + summary pills + close button.
        let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
        let hdr_icon = gtk::Image::from_icon_name("computer-symbolic");
        hdr_icon.set_pixel_size(28);
        let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        let title = gtk::Label::builder()
            .label("Device Manager")
            .css_classes(["dm-title"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        let subtitle_label = gtk::Label::builder()
            .label("Scanning system hardware…")
            .css_classes(["dm-subtitle"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        title_col.append(&title);
        title_col.append(&subtitle_label);

        let summary_pill =
            gtk::Label::builder().label("0 devices").css_classes(["dm-pill"]).valign(gtk::Align::Center).build();
        let health_pill = gtk::Label::builder()
            .label("Checking…")
            .css_classes(["dm-pill", "dm-pill-ok"])
            .valign(gtk::Align::Center)
            .build();
        let close_btn = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close (Esc)").build();
        close_btn.set_valign(gtk::Align::Center);
        a11y::name(&close_btn, "Close Device Manager", None);

        header.append(&hdr_icon);
        header.append(&title_col);
        header.append(&summary_pill);
        header.append(&health_pill);
        header.append(&close_btn);
        sheet.append(&header);

        // Toolbar: search entry + Scan for hardware changes + Show hidden toggle.
        let toolbar = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Filter by device name, manufacturer, driver, PCI\\VEN_..., USB\\VID_...")
            .hexpand(true)
            .build();
        a11y::name(&search_entry, "Filter hardware devices", None);

        let scan_btn = gtk::Button::builder()
            .label("Scan for hardware changes")
            .tooltip_text("Trigger PCI, USB, SCSI and udev hardware rescan and refresh the device tree")
            .build();

        let hidden_box = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).build();
        hidden_box.set_valign(gtk::Align::Center);
        let hidden_lbl =
            gtk::Label::builder().label("Show hidden").css_classes(["dm-subtitle"]).valign(gtk::Align::Center).build();
        let hidden_switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
        a11y::name(&hidden_switch, "Show hidden system devices", None);
        hidden_box.append(&hidden_lbl);
        hidden_box.append(&hidden_switch);

        let toolbar_actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(10)
            .row_spacing(6)
            .build();
        toolbar_actions.insert(&scan_btn, -1);
        toolbar_actions.insert(&hidden_box, -1);

        toolbar.append(&search_entry);
        toolbar.append(&toolbar_actions);
        sheet.append(&toolbar);

        // Main split pane: Left categorized hardware tree | Right multi-tab Properties inspector.
        let split = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).vexpand(true).build();

        let tree_pane = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .vexpand(true)
            .css_classes(["dm-pane"])
            .build();
        let tree_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).build();
        let tree_scroll = gtk::ScrolledWindow::builder()
            .child(&tree_box)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .vexpand(true)
            .build();
        tree_pane.append(&tree_scroll);

        let detail_pane = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["dm-pane"])
            .build();
        let detail_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(8)
            .margin_end(8)
            .build();
        let detail_scroll = gtk::ScrolledWindow::builder()
            .child(&detail_box)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .vexpand(true)
            .build();
        detail_pane.append(&detail_scroll);

        split.append(&tree_pane);
        split.append(&detail_pane);
        sheet.append(&split);

        // Footer bar.
        let footer_label = gtk::Label::builder()
            .label("Ready.")
            .css_classes(["dm-footer"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        sheet.append(&footer_label);

        surface.set_child(&sheet);

        let mut default_expanded = HashSet::new();
        for cat in [
            DeviceCategory::AttentionRequired,
            DeviceCategory::DisplayAdapters,
            DeviceCategory::NetworkAdapters,
            DeviceCategory::Audio,
            DeviceCategory::Keyboards,
            DeviceCategory::MiceAndTrackpads,
            DeviceCategory::TouchAndStylus,
            DeviceCategory::DiskDrives,
            DeviceCategory::CamerasAndImaging,
        ] {
            default_expanded.insert(cat);
        }

        let inner = Rc::new(Inner {
            surface,
            _css: css,
            open_input_settings,
            inventory: RefCell::new(DeviceInventory::default()),
            expanded: RefCell::new(default_expanded),
            selected_id: RefCell::new(None),
            active_tab: Cell::new(InspectorTab::General),
            show_hidden: Cell::new(false),
            query: RefCell::new(String::new()),
            busy: Cell::new(false),
            compact_props: Cell::new(false),
            subtitle_label,
            summary_pill: summary_pill.clone(),
            health_pill: health_pill.clone(),
            search_entry: search_entry.clone(),
            scan_btn: scan_btn.clone(),
            tree_box,
            detail_box,
            footer_label,
        });

        let dm = Self { inner };
        dm.wire_responsive(&sheet, &summary_pill, &health_pill, &toolbar, &split, &tree_pane);
        dm.connect_controls(&close_btn, &search_entry, &scan_btn, &hidden_switch);
        dm
    }

    #[allow(clippy::too_many_arguments)]
    fn wire_responsive(
        &self,
        sheet: &gtk::Box,
        summary_pill: &gtk::Label,
        health_pill: &gtk::Label,
        toolbar: &gtk::Box,
        split: &gtk::Box,
        tree_pane: &gtk::Box,
    ) {
        let sheet_ref = sheet.clone();
        let summary_ref = summary_pill.clone();
        let health_ref = health_pill.clone();
        let toolbar_ref = toolbar.clone();
        let split_ref = split.clone();
        let tree_ref = tree_pane.clone();
        let weak = Rc::downgrade(&self.inner);
        self.inner.surface.connect_viewport_resize(move |vw, vh| {
            let (sw, sh) = responsive::overlay_sheet_size(vw, vh, WIDTH_PX, HEIGHT_PX, 320, 320);
            let portrait = Orientation::for_size(vw, vh) == Orientation::Portrait
                || Orientation::for_size(sw, sh) == Orientation::Portrait;
            let compact = sw < 780 || sh < 480 || (portrait && sw < 960);
            sheet_ref.set_size_request(sw, sh);
            summary_ref.set_visible(sw >= 720);
            health_ref.set_visible(sw >= 500);
            toolbar_ref.set_orientation(if sw < 720 {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });
            if compact {
                sheet_ref.add_css_class("dm-compact");
                split_ref.set_orientation(gtk::Orientation::Vertical);
                tree_ref.set_width_request(-1);
                tree_ref.set_hexpand(true);
                tree_ref.set_vexpand(false);
                tree_ref.set_height_request((sh / 3).clamp(120, 240));
            } else {
                sheet_ref.remove_css_class("dm-compact");
                split_ref.set_orientation(gtk::Orientation::Horizontal);
                tree_ref.set_width_request(TREE_WIDTH_PX);
                tree_ref.set_hexpand(false);
                tree_ref.set_vexpand(true);
                tree_ref.set_height_request(-1);
            }
            let stack_props = sw < 540;
            if let Some(inner) = weak.upgrade()
                && inner.compact_props.replace(stack_props) != stack_props
            {
                let weak_rebuild = Rc::downgrade(&inner);
                glib::idle_add_local_once(move || {
                    if let Some(inner) = weak_rebuild.upgrade() {
                        Self { inner }.rebuild_detail();
                    }
                });
            }
        });
    }

    fn connect_controls(
        &self,
        close_btn: &gtk::Button,
        search_entry: &gtk::SearchEntry,
        scan_btn: &gtk::Button,
        hidden_switch: &gtk::Switch,
    ) {
        self.inner.surface.bind_search(search_entry);
        let weak = Rc::downgrade(&self.inner);
        self.inner.surface.set_on_closed(move || {
            if let Some(inner) = weak.upgrade()
                && !inner.search_entry.text().is_empty()
            {
                inner.search_entry.set_text("");
            }
        });

        let weak = Rc::downgrade(&self.inner);
        close_btn.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.surface.close();
            }
        });

        let weak = Rc::downgrade(&self.inner);
        search_entry.connect_search_changed(move |entry| {
            if let Some(inner) = weak.upgrade() {
                *inner.query.borrow_mut() = entry.text().to_string();
                let dm = Self { inner };
                dm.rebuild_tree();
                dm.rebuild_detail();
            }
        });

        let weak = Rc::downgrade(&self.inner);
        hidden_switch.connect_state_set(move |_, active| {
            if let Some(inner) = weak.upgrade() {
                inner.show_hidden.set(active);
                let dm = Self { inner };
                dm.rebuild_tree();
                dm.rebuild_detail();
            }
            glib::Propagation::Proceed
        });

        let weak = Rc::downgrade(&self.inner);
        scan_btn.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.scan_for_hardware_changes();
            }
        });
    }

    /// Underlying GTK overlay window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.surface.window()
    }

    /// Handle an IPC `devices` request (`toggle`, `open`, `close`, `scan`).
    ///
    /// # Errors
    /// Unknown action string.
    pub fn handle_request(&self, action: &str) -> Result<Value, String> {
        let open = match action {
            "" | "toggle" => self.toggle(),
            "open" => {
                self.open();
                true
            }
            "close" => {
                self.close();
                false
            }
            "scan" => {
                self.open();
                self.scan_for_hardware_changes();
                true
            }
            other => {
                return Err(format!(
                    "devices: unknown action {} (toggle, open, close, scan)",
                    neodesk_core::pyrepr::string(other)
                ));
            }
        };
        Ok(json!({"open": open}))
    }

    /// Open Device Manager and populate the live hardware tree immediately before Frame 1.
    pub fn open(&self) {
        if self.inner.inventory.borrow().devices.is_empty() {
            let started = Instant::now();
            let inv = DeviceInventory::scan_system();
            self.apply_inventory(inv, started.elapsed().as_millis(), None);
            self.inner.surface.open();
        } else {
            self.inner.surface.open();
            self.refresh_inventory(false, None);
        }
        self.inner.search_entry.grab_focus();
    }

    /// Close Device Manager.
    pub fn close(&self) {
        self.inner.surface.close();
    }

    /// Toggle visibility, refreshing hardware on open.
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.inner.surface.is_open() && !self.inner.surface.is_open_on_other_target() {
            self.close();
            false
        } else {
            self.open();
            true
        }
    }

    /// Trigger a full OS hardware bus rescan (`neodesk-helper device-rescan`) then reload inventory.
    fn scan_for_hardware_changes(&self) {
        if self.inner.busy.get() {
            return;
        }
        self.refresh_inventory(true, Some("Scanning PCI, USB, SCSI, and udev buses for hardware changes…"));
    }

    /// Scan hardware off the GTK main thread so the compositor frame never stalls.
    fn refresh_inventory(&self, rescan_buses: bool, status_msg: Option<&str>) {
        if self.inner.busy.get() {
            return;
        }
        self.inner.busy.set(true);
        self.inner.scan_btn.set_sensitive(false);
        self.inner.footer_label.set_label(status_msg.unwrap_or("Refreshing live hardware inventory…"));

        let (tx, rx) = mpsc::channel::<(DeviceInventory, u128, Option<String>)>();
        std::thread::spawn(move || {
            let started = Instant::now();
            let note = if rescan_buses {
                match run_helper(&["device-rescan"]) {
                    Ok(out) => Some(if out.is_empty() { "Hardware bus rescan completed.".to_owned() } else { out }),
                    Err(err) => Some(format!("Bus rescan skipped ({err}); refreshed live sysfs.")),
                }
            } else {
                None
            };
            let inv = DeviceInventory::scan_system();
            let _ = tx.send((inv, started.elapsed().as_millis(), note));
        });

        let weak = Rc::downgrade(&self.inner);
        glib::timeout_add_local(POLL_INTERVAL, move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            match rx.try_recv() {
                Ok((inv, elapsed_ms, note)) => {
                    let dm = Self { inner };
                    dm.apply_inventory(inv, elapsed_ms, note);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    inner.busy.set(false);
                    inner.scan_btn.set_sensitive(true);
                    glib::ControlFlow::Break
                }
            }
        });
    }

    fn apply_inventory(&self, inv: DeviceInventory, elapsed_ms: u128, note: Option<String>) {
        let total_visible = inv.devices.iter().filter(|d| !d.hidden).count();
        let hidden_count = inv.devices.len().saturating_sub(total_visible);
        let drivers_bound = inv.devices.iter().filter(|d| !d.hidden && d.driver.is_some()).count();
        let issues = inv.issue_count();

        self.inner.subtitle_label.set_label(&format!("{}  ·  Linux {}  ·  {}", inv.hostname, inv.kernel, inv.firmware));
        self.inner
            .summary_pill
            .set_label(&format!("{total_visible} devices · {drivers_bound} drivers ({hidden_count} hidden)"));

        self.inner.health_pill.remove_css_class("dm-pill-ok");
        self.inner.health_pill.remove_css_class("dm-pill-warn");
        if issues > 0 {
            self.inner.health_pill.add_css_class("dm-pill-warn");
            self.inner
                .health_pill
                .set_label(&format!("{issues} {} attention", if issues == 1 { "needs" } else { "need" }));
            self.inner.expanded.borrow_mut().insert(DeviceCategory::AttentionRequired);
        } else {
            self.inner.health_pill.add_css_class("dm-pill-ok");
            self.inner.health_pill.set_label("All devices healthy");
        }

        // Preserve selection if it still exists; otherwise pick first attention device or first visible device.
        let prev_sel = self.inner.selected_id.borrow().clone();
        let next_sel = prev_sel
            .filter(|id| inv.devices.iter().any(|d| &d.id == id))
            .or_else(|| inv.devices.iter().find(|d| !d.hidden && d.health.needs_attention()).map(|d| d.id.clone()))
            .or_else(|| inv.devices.iter().find(|d| !d.hidden).map(|d| d.id.clone()));
        *self.inner.selected_id.borrow_mut() = next_sel;

        *self.inner.inventory.borrow_mut() = inv;
        self.inner.busy.set(false);
        self.inner.scan_btn.set_sensitive(true);
        let footer = match note {
            Some(msg) => format!("{msg} ({total_visible} visible devices scanned in {elapsed_ms} ms)"),
            None => format!("Scanned {total_visible} visible devices ({hidden_count} hidden) in {elapsed_ms} ms."),
        };
        self.inner.footer_label.set_label(&footer);
        self.rebuild_tree();
        self.rebuild_detail();
    }

    fn rebuild_tree(&self) {
        clear_box(&self.inner.tree_box);
        let inv = self.inner.inventory.borrow();
        let query = self.inner.query.borrow().clone();
        let filtering = !query.trim().is_empty();
        let matched = inv.filtered(self.inner.show_hidden.get(), &query);

        if matched.is_empty() {
            let empty_text = if filtering {
                format!("No results for \u{201c}{}\u{201d}", query.trim())
            } else {
                "No hardware devices found.".to_owned()
            };
            let empty = gtk::Label::builder().label(&empty_text).css_classes(["dm-subtitle"]).margin_top(24).build();
            self.inner.tree_box.append(&empty);
            return;
        }

        let mut grouped: BTreeMap<DeviceCategory, Vec<&DeviceEntry>> = BTreeMap::new();
        for dev in matched {
            grouped.entry(dev.category).or_default().push(dev);
        }

        let selected_id = self.inner.selected_id.borrow().clone();
        let expanded_set = self.inner.expanded.borrow().clone();

        for cat in DeviceCategory::ALL {
            let Some(entries) = grouped.get(&cat) else {
                continue;
            };
            let is_expanded = filtering || expanded_set.contains(&cat);

            // Category disclosure button.
            let cat_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
            let arrow = gtk::Label::builder().label(if is_expanded { "▾" } else { "▸" }).width_request(12).build();
            let icon = gtk::Image::from_icon_name(cat.icon());
            icon.set_pixel_size(16);
            let lbl = gtk::Label::builder()
                .label(cat.label())
                .css_classes(["dm-cat-label"])
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            let count = gtk::Label::builder()
                .label(entries.len().to_string())
                .css_classes(if cat == DeviceCategory::AttentionRequired {
                    vec!["dm-pill", "dm-pill-warn"]
                } else {
                    vec!["dm-cat-count"]
                })
                .build();
            cat_row.append(&arrow);
            cat_row.append(&icon);
            cat_row.append(&lbl);
            cat_row.append(&count);

            let cat_btn = gtk::Button::builder().child(&cat_row).css_classes(["dm-cat-btn"]).build();
            let weak = Rc::downgrade(&self.inner);
            cat_btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    {
                        let mut exp = inner.expanded.borrow_mut();
                        if !exp.remove(&cat) {
                            exp.insert(cat);
                        }
                    }
                    Self { inner }.rebuild_tree();
                }
            });
            self.inner.tree_box.append(&cat_btn);

            if !is_expanded {
                continue;
            }

            for dev in entries {
                let row = self.build_device_tree_row(dev, selected_id.as_deref() == Some(dev.id.as_str()));
                self.inner.tree_box.append(&row);
            }
        }
    }

    fn build_device_tree_row(&self, dev: &DeviceEntry, selected: bool) -> gtk::Button {
        let hbox = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let icon_name = dev.input_kind.map_or_else(|| dev.category.icon(), InputKind::icon);
        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(16);

        let text_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).hexpand(true).build();
        let name_lbl = gtk::Label::builder()
            .label(&dev.name)
            .css_classes(["dm-dev-name"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        let driver_txt = dev.driver.as_deref().unwrap_or("No driver");
        let sub_txt = if dev.hidden {
            format!("{} · {driver_txt} · Hidden", dev.manufacturer)
        } else {
            format!("{} · {driver_txt}", dev.manufacturer)
        };
        let sub_lbl = gtk::Label::builder()
            .label(&sub_txt)
            .css_classes(["dm-dev-sub"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        text_col.append(&name_lbl);
        text_col.append(&sub_lbl);

        let badge = health_badge(&dev.health, true);
        hbox.append(&icon);
        hbox.append(&text_col);
        hbox.append(&badge);

        let btn = gtk::Button::builder().child(&hbox).css_classes(["dm-dev-btn"]).build();
        if selected {
            btn.add_css_class("dm-selected");
        }
        let dev_id = dev.id.clone();
        let weak = Rc::downgrade(&self.inner);
        btn.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                *inner.selected_id.borrow_mut() = Some(dev_id.clone());
                let dm = Self { inner };
                dm.rebuild_tree();
                dm.rebuild_detail();
            }
        });
        btn
    }

    fn rebuild_detail(&self) {
        clear_box(&self.inner.detail_box);
        let selected_dev = {
            let inv = self.inner.inventory.borrow();
            let sel = self.inner.selected_id.borrow();
            sel.as_ref().and_then(|id| inv.devices.iter().find(|d| &d.id == id).cloned())
        };

        let Some(dev) = selected_dev else {
            let prompt = gtk::Label::builder()
                .label("Select a device on the left to inspect its properties, driver, hardware IDs, and resources.")
                .css_classes(["dm-subtitle"])
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .width_chars(1)
                .margin_top(36)
                .build();
            self.inner.detail_box.append(&prompt);
            return;
        };

        // Top Device Properties Header Card.
        let hdr_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["dm-card"]).build();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
        let icon = gtk::Image::from_icon_name(dev.input_kind.map_or_else(|| dev.category.icon(), InputKind::icon));
        icon.set_pixel_size(32);
        let title_col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        let title = gtk::Label::builder()
            .label(&dev.name)
            .css_classes(["dm-title"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .selectable(true)
            .build();
        let sub = gtk::Label::builder()
            .label(format!("{}  ·  {}  ·  {}", dev.category.label(), dev.manufacturer, dev.bus))
            .css_classes(["dm-subtitle"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .build();
        title_col.append(&title);
        title_col.append(&sub);
        top.append(&icon);
        top.append(&title_col);
        top.append(&health_badge(&dev.health, false));
        hdr_card.append(&top);

        if !dev.capabilities.is_empty() {
            let chips = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .column_spacing(6)
                .row_spacing(6)
                .max_children_per_line(8)
                .build();
            for cap in &dev.capabilities {
                let chip = gtk::Label::builder().label(cap).css_classes(["dm-pill"]).build();
                chips.insert(&chip, -1);
            }
            hdr_card.append(&chips);
        }
        self.inner.detail_box.append(&hdr_card);

        // Windows Properties Tab Switcher (General | Driver | Details | Resources).
        let tabs_row = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .column_spacing(6)
            .row_spacing(6)
            .build();
        let active_tab = self.inner.active_tab.get();
        for tab in InspectorTab::ALL {
            let btn = gtk::Button::builder().label(tab.label()).css_classes(["dm-tab-btn"]).build();
            if tab == active_tab {
                btn.add_css_class("dm-tab-active");
            }
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.active_tab.set(tab);
                    Self { inner }.rebuild_detail();
                }
            });
            tabs_row.insert(&btn, -1);
        }
        self.inner.detail_box.append(&tabs_row);

        // Active Tab Body.
        let body = match active_tab {
            InspectorTab::General => self.build_general_tab(&dev),
            InspectorTab::Driver => self.build_driver_tab(&dev),
            InspectorTab::Details => self.build_details_tab(&dev),
            InspectorTab::Resources => self.build_resources_tab(&dev),
        };
        self.inner.detail_box.append(&body);
    }

    fn build_general_tab(&self, dev: &DeviceEntry) -> gtk::Box {
        let stacked = self.inner.compact_props.get();
        let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();

        // Facts card.
        let info_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["dm-card"]).build();
        info_card.append(&prop_row("Device type", dev.category.label(), false, stacked));
        if let Some(kind) = dev.input_kind {
            info_card.append(&prop_row("Input class", kind.label(), false, stacked));
        }
        info_card.append(&prop_row("Manufacturer", &dev.manufacturer, false, stacked));
        info_card.append(&prop_row("Bus / transport", &dev.bus, false, stacked));
        info_card.append(&prop_row("Location", &dev.location, true, stacked));
        box_.append(&info_card);

        // Device status box (authentic Windows Device Manager status readout).
        let status_card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(if dev.health.needs_attention() {
                vec!["dm-status-box", "dm-status-warn"]
            } else {
                vec!["dm-status-box"]
            })
            .build();
        status_card.append(&section_heading("DEVICE STATUS"));
        let summary = gtk::Label::builder()
            .label(dev.health.summary())
            .css_classes(["dm-prop-val"])
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .selectable(true)
            .build();
        status_card.append(&summary);
        if let Some(reason) = &dev.control.critical_reason {
            let guard = gtk::Label::builder()
                .label(format!("Safety lock: {reason}"))
                .css_classes(["dm-subtitle"])
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .width_chars(1)
                .build();
            status_card.append(&guard);
        }
        box_.append(&status_card);

        if let Some(actions) = self.build_general_actions(dev) {
            box_.append(&actions);
        }
        box_
    }

    fn build_general_actions(&self, dev: &DeviceEntry) -> Option<gtk::FlowBox> {
        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .column_spacing(8)
            .row_spacing(6)
            .build();
        let mut has_action = false;

        if dev.control.can_toggle()
            && let (Some(bus), Some(sysfs_id)) = (dev.control.bus.clone(), dev.control.sysfs_id.clone())
        {
            has_action = true;
            let enabling = !dev.control.enabled;
            let btn = action_button(if enabling { "Enable device" } else { "Disable device" });
            if !enabling {
                btn.add_css_class("dm-danger-btn");
            }
            let dev_name = dev.name.clone();
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let state = if enabling { "enable" } else { "disable" };
                    let verb = if enabling { "Enabling" } else { "Disabling" };
                    Self { inner }.run_helper_and_refresh(
                        vec!["device-set-enabled".to_owned(), bus.clone(), sysfs_id.clone(), state.to_owned()],
                        &format!("{verb} {dev_name}…"),
                    );
                }
            });
            actions.insert(&btn, -1);
        }

        if let Some(module) = dev.control.reloadable_module.clone() {
            has_action = true;
            let btn = action_button(&format!("Reload driver ({module})"));
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Self { inner }.run_helper_and_refresh(
                        vec!["device-reload-driver".to_owned(), module.clone()],
                        &format!("Reloading kernel driver {module}…"),
                    );
                }
            });
            actions.insert(&btn, -1);
        }

        if dev.input_kind.is_some() {
            has_action = true;
            let btn = action_button("Configure in Input Settings");
            let open_input = Rc::clone(&self.inner.open_input_settings);
            let weak = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.surface.close();
                }
                open_input();
            });
            actions.insert(&btn, -1);
        }

        has_action.then_some(actions)
    }

    fn build_driver_tab(&self, dev: &DeviceEntry) -> gtk::Box {
        let stacked = self.inner.compact_props.get();
        let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();

        let card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["dm-card"]).build();
        card.append(&section_heading("KERNEL DRIVER"));
        card.append(&prop_row("Driver module", dev.driver.as_deref().unwrap_or("None (unbound)"), true, stacked));
        card.append(&prop_row(
            "Driver version",
            dev.driver_version.as_deref().unwrap_or("Kernel built-in / not reported"),
            true,
            stacked,
        ));
        card.append(&prop_row("Binding status", dev.health.short_label(), false, stacked));
        card.append(&prop_row("Sysfs node", &dev.sysfs_path, true, stacked));
        box_.append(&card);

        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .column_spacing(8)
            .row_spacing(6)
            .build();
        if let Some(module) = dev.control.reloadable_module.clone() {
            let reload_btn = action_button(&format!("Reload driver ({module})"));
            let weak = Rc::downgrade(&self.inner);
            reload_btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Self { inner }.run_helper_and_refresh(
                        vec!["device-reload-driver".to_owned(), module.clone()],
                        &format!("Reloading kernel driver {module}…"),
                    );
                }
            });
            actions.insert(&reload_btn, -1);
        } else {
            let note = gtk::Label::builder()
                .label(if dev.control.critical_reason.is_some() {
                    "This driver backs an active core OS device and cannot be unloaded while the session is running."
                } else {
                    "This device uses a built-in kernel subsystem driver or has no reloadable kernel module."
                })
                .css_classes(["dm-subtitle"])
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .width_chars(1)
                .build();
            box_.append(&note);
        }
        if actions.first_child().is_some() {
            box_.append(&actions);
        }
        box_
    }

    fn build_details_tab(&self, dev: &DeviceEntry) -> gtk::Box {
        let stacked = self.inner.compact_props.get();
        let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();

        // Hardware IDs card with 1-click Copy.
        let ids_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["dm-card"]).build();
        let copy_ids_btn = (!dev.hardware_ids.is_empty()).then(|| {
            let copy_btn = gtk::Button::builder().label("Copy IDs").build();
            let payload = dev.hardware_ids.join("\n");
            let count = dev.hardware_ids.len();
            let weak = Rc::downgrade(&self.inner);
            copy_btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.surface.window().clipboard().set_text(&payload);
                    inner.footer_label.set_label(&format!("Copied {count} Hardware ID(s) to clipboard."));
                }
            });
            copy_btn
        });
        let ids_hdr = card_header("HARDWARE IDS", copy_ids_btn.as_ref(), stacked);
        ids_card.append(&ids_hdr);
        if dev.hardware_ids.is_empty() {
            ids_card.append(
                &gtk::Label::builder()
                    .label("No hardware IDs exposed by sysfs.")
                    .css_classes(["dm-subtitle"])
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .width_chars(1)
                    .build(),
            );
        } else {
            for hid in &dev.hardware_ids {
                ids_card.append(
                    &gtk::Label::builder()
                        .label(hid)
                        .css_classes(["dm-mono"])
                        .xalign(0.0)
                        .wrap(true)
                        .wrap_mode(gtk::pango::WrapMode::WordChar)
                        .width_chars(1)
                        .selectable(true)
                        .build(),
                );
            }
        }
        box_.append(&ids_card);

        // Full Properties key/value card.
        let props_card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["dm-card"]).build();
        let copy_all_btn = gtk::Button::builder().label("Copy All").build();
        let summary_text = format_device_report(dev);
        let weak = Rc::downgrade(&self.inner);
        copy_all_btn.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.surface.window().clipboard().set_text(&summary_text);
                inner.footer_label.set_label("Copied full device diagnostic report to clipboard.");
            }
        });
        let props_hdr = card_header("DEVICE PROPERTIES", Some(&copy_all_btn), stacked);
        props_card.append(&props_hdr);
        props_card.append(&prop_row("Device ID", &dev.id, true, stacked));
        props_card.append(&prop_row("Sysfs Path", &dev.sysfs_path, true, stacked));
        for (k, v) in &dev.details {
            props_card.append(&prop_row(k, v, true, stacked));
        }
        box_.append(&props_card);
        box_
    }

    fn build_resources_tab(&self, dev: &DeviceEntry) -> gtk::Box {
        let stacked = self.inner.compact_props.get();
        let box_ = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        let card =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["dm-card"]).build();
        card.append(&section_heading("HARDWARE RESOURCES"));
        if dev.resources.is_empty() {
            card.append(
                &gtk::Label::builder()
                    .label("This device does not allocate dedicated IRQ lines, memory-mapped I/O ranges, or reported power budgets.")
                    .css_classes(["dm-subtitle"])
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .width_chars(1)
                    .build(),
            );
        } else {
            for (k, v) in &dev.resources {
                card.append(&prop_row(k, v, true, stacked));
            }
        }
        box_.append(&card);
        box_
    }

    fn run_helper_and_refresh(&self, args: Vec<String>, status_msg: &str) {
        if self.inner.busy.get() {
            return;
        }
        self.inner.busy.set(true);
        self.inner.scan_btn.set_sensitive(false);
        self.inner.footer_label.set_label(status_msg);

        let (tx, rx) = mpsc::channel::<(DeviceInventory, u128, String)>();
        std::thread::spawn(move || {
            let started = Instant::now();
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let note = match run_helper(&arg_refs) {
                Ok(out) if out.is_empty() => "Operation completed successfully.".to_owned(),
                Ok(out) => out,
                Err(err) => format!("Action failed: {err}"),
            };
            let inv = DeviceInventory::scan_system();
            let _ = tx.send((inv, started.elapsed().as_millis(), note));
        });

        let weak: Weak<Inner> = Rc::downgrade(&self.inner);
        glib::timeout_add_local(POLL_INTERVAL, move || {
            let Some(inner) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            match rx.try_recv() {
                Ok((inv, elapsed_ms, note)) => {
                    Self { inner }.apply_inventory(inv, elapsed_ms, Some(note));
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    inner.busy.set(false);
                    inner.scan_btn.set_sensitive(true);
                    glib::ControlFlow::Break
                }
            }
        });
    }
}

fn run_helper(args: &[&str]) -> Result<String, String> {
    let out =
        Command::new(PKEXEC).arg(HELPER).args(args).stdin(Stdio::null()).output().map_err(|err| err.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(if stderr.is_empty() { format!("exit status {}", out.status) } else { stderr })
    }
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn section_heading(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(["dm-section"])
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_chars(1)
        .build()
}

fn action_button(text: &str) -> gtk::Button {
    let max_chars = i32::try_from(text.chars().count()).unwrap_or(24).min(24);
    let lbl =
        gtk::Label::builder().label(text).ellipsize(gtk::pango::EllipsizeMode::End).width_chars(max_chars).build();
    let btn = gtk::Button::builder().child(&lbl).build();
    btn.set_tooltip_text(Some(text));
    btn
}

fn card_header(title: &str, action: Option<&gtk::Button>, stacked: bool) -> gtk::Widget {
    let heading =
        gtk::Label::builder().label(title).css_classes(["dm-section"]).xalign(0.0).valign(gtk::Align::Center).build();
    if stacked {
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(8)
            .row_spacing(6)
            .build();
        flow.insert(&heading, -1);
        if let Some(btn) = action {
            flow.insert(btn, -1);
        }
        flow.upcast()
    } else {
        heading.set_hexpand(true);
        heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
        heading.set_width_chars(1);
        let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        row.append(&heading);
        if let Some(btn) = action {
            row.append(btn);
        }
        row.upcast()
    }
}

fn health_badge(health: &DeviceHealth, compact: bool) -> gtk::Label {
    let (label, class) = match health {
        DeviceHealth::Working => (if compact { "●" } else { "Working" }, "dm-pill-ok"),
        DeviceHealth::NoDriver => (if compact { "⚠" } else { "No driver" }, "dm-pill-warn"),
        DeviceHealth::Warning(_) => (if compact { "⚠" } else { "Warning" }, "dm-pill-warn"),
        DeviceHealth::Disabled => (if compact { "⊘" } else { "Disabled" }, "dm-pill-dim"),
    };
    gtk::Label::builder()
        .label(label)
        .css_classes(["dm-pill", class])
        .valign(gtk::Align::Center)
        .tooltip_text(health.summary())
        .build()
}

fn prop_row(key: &str, value: &str, monospace: bool, stacked: bool) -> gtk::Box {
    let row = gtk::Box::builder()
        .orientation(if stacked { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal })
        .spacing(if stacked { 2 } else { 12 })
        .build();
    let k = gtk::Label::builder()
        .label(key)
        .css_classes(["dm-prop-key"])
        .xalign(0.0)
        .width_request(if stacked { -1 } else { 150 })
        .wrap(stacked)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .valign(gtk::Align::Start)
        .build();
    let v = gtk::Label::builder()
        .label(value)
        .css_classes(if monospace { vec!["dm-mono"] } else { vec!["dm-prop-val"] })
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .width_chars(1)
        .selectable(true)
        .build();
    row.append(&k);
    row.append(&v);
    row
}

fn format_device_report(dev: &DeviceEntry) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "Device: {}", dev.name);
    let _ = writeln!(out, "Category: {}", dev.category.label());
    let _ = writeln!(out, "Manufacturer: {}", dev.manufacturer);
    let _ = writeln!(out, "Bus: {}", dev.bus);
    let _ = writeln!(out, "Location: {}", dev.location);
    let _ = writeln!(out, "Status: {}", dev.health.summary());
    let _ = writeln!(out, "Driver: {}", dev.driver.as_deref().unwrap_or("None"));
    if let Some(ver) = &dev.driver_version {
        let _ = writeln!(out, "Driver Version: {ver}");
    }
    let _ = writeln!(out, "Sysfs: {}", dev.sysfs_path);
    if !dev.hardware_ids.is_empty() {
        let _ = writeln!(out, "Hardware IDs:");
        for hid in &dev.hardware_ids {
            let _ = writeln!(out, "  {hid}");
        }
    }
    if !dev.resources.is_empty() {
        let _ = writeln!(out, "Resources:");
        for (k, v) in &dev.resources {
            let _ = writeln!(out, "  {k}: {v}");
        }
    }
    if !dev.details.is_empty() {
        let _ = writeln!(out, "Details:");
        for (k, v) in &dev.details {
            let _ = writeln!(out, "  {k}: {v}");
        }
    }
    out
}
