// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Unified bare-metal hardware & connected input device discovery engine (`H236`, `H237`).
//!
//! Powers BOTH:
//! - **Settings → Keyboard & touchpad / Connected Input Devices (`H236`)**: live detection of
//!   connected mice, trackpads, touchscreens, smart pencils / drawing tablets, and keyboards.
//! - **NeoDesk Device Manager (`H237`)**: Windows-Device-Manager-style categorized hardware tree
//!   with PCI/USB vendor & device name resolution (`/usr/share/hwdata/{pci,usb}.ids`), kernel
//!   drivers, Windows-familiar Hardware IDs (`PCI\VEN_...`, `USB\VID_...`, `HID\VID_...`),
//!   driver health / unclaimed-device alerts, IRQ/MMIO/power resources, and safety guards
//!   preventing disabling critical root storage or active display adapters.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// High-level hardware category shown as an expandable node in Device Manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceCategory {
    /// PCI/USB/platform devices missing a kernel driver or reporting an error.
    AttentionRequired,
    /// GPUs and display controllers (DRM / PCI class `0x03`).
    DisplayAdapters,
    /// Wi-Fi, Ethernet, USB/Thunderbolt network adapters.
    NetworkAdapters,
    /// Bluetooth HCI controllers.
    Bluetooth,
    /// ALSA / PipeWire audio cards and studio interfaces.
    Audio,
    /// Physical keyboards.
    Keyboards,
    /// Mice and precision trackpads / touchpads.
    MiceAndTrackpads,
    /// Touchscreens, smart pencils / styluses, and drawing tablets.
    TouchAndStylus,
    /// Physical disks (`NVMe`, SATA, USB) and storage host controllers.
    DiskDrives,
    /// Webcams, capture cards (Blackmagic/Elgato), and imaging hardware.
    CamerasAndImaging,
    /// USB host controllers, connected USB peripherals, and Thunderbolt / USB4 domains.
    UsbAndThunderbolt,
    /// Logical/physical CPU packages and cores.
    Processors,
    /// Batteries, AC adapters, and power supplies.
    BatteriesAndPower,
    /// Low-level PCI bridges, ACPI/DMI/firmware/TPM/virtual input system devices.
    SystemDevices,
}

impl DeviceCategory {
    /// Canonical display order matching Windows Device Manager ergonomics.
    pub const ALL: [Self; 14] = [
        Self::AttentionRequired,
        Self::DisplayAdapters,
        Self::NetworkAdapters,
        Self::Bluetooth,
        Self::Audio,
        Self::Keyboards,
        Self::MiceAndTrackpads,
        Self::TouchAndStylus,
        Self::DiskDrives,
        Self::CamerasAndImaging,
        Self::UsbAndThunderbolt,
        Self::Processors,
        Self::BatteriesAndPower,
        Self::SystemDevices,
    ];

    /// Human-readable category heading.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AttentionRequired => "Other / Needs Attention",
            Self::DisplayAdapters => "Display adapters",
            Self::NetworkAdapters => "Network adapters",
            Self::Bluetooth => "Bluetooth",
            Self::Audio => "Audio inputs and outputs",
            Self::Keyboards => "Keyboards",
            Self::MiceAndTrackpads => "Mice and trackpads",
            Self::TouchAndStylus => "Touchscreens & smart pencils",
            Self::DiskDrives => "Disk drives & storage",
            Self::CamerasAndImaging => "Cameras & capture devices",
            Self::UsbAndThunderbolt => "USB & Thunderbolt controllers",
            Self::Processors => "Processors",
            Self::BatteriesAndPower => "Batteries & power",
            Self::SystemDevices => "System & firmware devices",
        }
    }

    /// Adwaita symbolic icon name for this hardware category.
    #[must_use]
    pub const fn icon(self) -> &'static str {
        match self {
            Self::AttentionRequired => "dialog-warning-symbolic",
            Self::DisplayAdapters => "video-display-symbolic",
            Self::NetworkAdapters => "network-wired-symbolic",
            Self::Bluetooth => "bluetooth-active-symbolic",
            Self::Audio => "audio-card-symbolic",
            Self::Keyboards => "input-keyboard-symbolic",
            Self::MiceAndTrackpads => "input-mouse-symbolic",
            Self::TouchAndStylus => "input-tablet-symbolic",
            Self::DiskDrives => "drive-harddisk-symbolic",
            Self::CamerasAndImaging => "camera-web-symbolic",
            Self::UsbAndThunderbolt => "media-removable-symbolic",
            Self::Processors => "computer-symbolic",
            Self::BatteriesAndPower => "battery-full-symbolic",
            Self::SystemDevices => "emblem-system-symbolic",
        }
    }

    /// True when this category represents user-facing human input devices (`H236`).
    #[must_use]
    pub const fn is_input(self) -> bool {
        matches!(self, Self::Keyboards | Self::MiceAndTrackpads | Self::TouchAndStylus)
    }
}

/// Specific human-input device classification used by Settings (`H236`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputKind {
    /// Discrete mouse or trackball.
    Mouse,
    /// Precision trackpad / touchpad.
    Touchpad,
    /// Direct-input touchscreen display.
    Touchscreen,
    /// Smart pencil, active stylus, or drawing tablet.
    Stylus,
    /// Physical keyboard.
    Keyboard,
    /// Gamepad / joystick controller.
    GameController,
}

impl InputKind {
    /// Friendly label shown in Connected Input Devices rows.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mouse => "Mouse",
            Self::Touchpad => "Trackpad",
            Self::Touchscreen => "Touchscreen",
            Self::Stylus => "Smart Pencil / Tablet",
            Self::Keyboard => "Keyboard",
            Self::GameController => "Game Controller",
        }
    }

    /// Symbolic icon representing this input class.
    #[must_use]
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Mouse => "input-mouse-symbolic",
            Self::Touchpad => "input-touchpad-symbolic",
            Self::Touchscreen => "touch-disabled-symbolic",
            Self::Stylus => "input-tablet-symbolic",
            Self::Keyboard => "input-keyboard-symbolic",
            Self::GameController => "input-gaming-symbolic",
        }
    }
}

/// Live operational health state shown in Device Manager (mirroring Windows status badges).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceHealth {
    /// Driver bound and hardware operating normally.
    Working,
    /// Explicitly disabled/deauthorized by the user.
    Disabled,
    /// Hardware detected on the bus with no bound kernel driver.
    NoDriver,
    /// Device reported a non-fatal warning or degraded condition.
    Warning(String),
}

impl DeviceHealth {
    /// Concise status pill label.
    #[must_use]
    pub fn short_label(&self) -> &str {
        match self {
            Self::Working => "Working",
            Self::Disabled => "Disabled",
            Self::NoDriver => "No driver",
            Self::Warning(_) => "Warning",
        }
    }

    /// Detailed Windows-Device-Manager-style status sentence for the `General` properties tab.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Working => "This device is working properly.".to_owned(),
            Self::Disabled => "This device is disabled. Choose Enable to re-activate it.".to_owned(),
            Self::NoDriver => {
                "No kernel driver is currently bound to this device. A driver or firmware package may be needed."
                    .to_owned()
            }
            Self::Warning(msg) => msg.clone(),
        }
    }

    /// True when this device should be highlighted as needing attention.
    #[must_use]
    pub const fn needs_attention(&self) -> bool {
        matches!(self, Self::NoDriver | Self::Warning(_))
    }
}

/// Safe privileged control descriptor passed to `neodesk-helper` (`device-set-enabled` / `device-reload-driver`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceControl {
    /// Control bus (`"pci"` or `"usb"`), if runtime enable/disable is supported.
    pub bus: Option<String>,
    /// Canonical sysfs identifier (`"0000:00:14.3"` or `"1-2"`).
    pub sysfs_id: Option<String>,
    /// Whether this device is currently enabled / authorized.
    pub enabled: bool,
    /// Non-empty when disabling this device is blocked to protect the live OS session.
    pub critical_reason: Option<String>,
    /// Kernel module eligible for safe reload via `neodesk-helper device-reload-driver`.
    pub reloadable_module: Option<String>,
}

impl DeviceControl {
    /// True when the user may safely toggle Enable / Disable on this device.
    #[must_use]
    pub fn can_toggle(&self) -> bool {
        self.bus.is_some() && self.sysfs_id.is_some() && self.critical_reason.is_none()
    }
}

/// One hardware device entry in [`DeviceInventory`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEntry {
    /// Stable unique identifier (`"pci:0000:00:02.0"`, `"usb:1-2"`, `"input:event4"`, ...).
    pub id: String,
    /// Human-friendly product / model name.
    pub name: String,
    /// Resolved vendor / manufacturer name.
    pub manufacturer: String,
    /// Tree category.
    pub category: DeviceCategory,
    /// Present when this is a human input device (`H236`).
    pub input_kind: Option<InputKind>,
    /// Bus / transport description (`"PCI Express"`, `"USB 3.2 (5 Gbps)"`, `"Bluetooth"`, ...).
    pub bus: String,
    /// Physical slot / bus address / device node.
    pub location: String,
    /// Active kernel driver name, if bound.
    pub driver: Option<String>,
    /// Driver version string from sysfs or kernel release.
    pub driver_version: Option<String>,
    /// Operational health.
    pub health: DeviceHealth,
    /// Hidden by default unless **"Show hidden system devices"** is toggled on.
    pub hidden: bool,
    /// Windows-style Hardware IDs (`PCI\VEN_...`, `USB\VID_...`, `HID\VID_...`) + modalias.
    pub hardware_ids: Vec<String>,
    /// Canonical Linux sysfs path.
    pub sysfs_path: String,
    /// Short capability chips (`"Multi-touch"`, `"Pressure"`, `"NVMe"`, `"5 Gbps"`, ...).
    pub capabilities: Vec<String>,
    /// Real hardware resources shown in the `Resources` tab (IRQ, MMIO ranges, power mA, capacity).
    pub resources: Vec<(String, String)>,
    /// Extra key/value properties shown in the `Details` tab.
    pub details: Vec<(String, String)>,
    /// Safe runtime enable/disable and driver reload metadata.
    pub control: DeviceControl,
}

/// Complete live snapshot of every hardware device on this NeoDesk OS machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInventory {
    /// Machine hostname.
    pub hostname: String,
    /// Running Linux kernel release.
    pub kernel: String,
    /// Motherboard / system vendor and UEFI/BIOS firmware summary.
    pub firmware: String,
    /// All discovered hardware entries.
    pub devices: Vec<DeviceEntry>,
}

impl DeviceInventory {
    /// Scan the live host machine (`/sys`, `/proc`, `/usr/share/hwdata`).
    ///
    /// When `NEODESK_DEVICES_SYSFS_ROOT` is set (used exclusively by hermetic UI test scenery so
    /// screenshots and accessibility tests never depend on host hardware), scans that sysfs root.
    #[must_use]
    pub fn scan_system() -> Self {
        let sys_root = std::env::var_os("NEODESK_DEVICES_SYSFS_ROOT")
            .filter(|v| !v.is_empty())
            .map_or_else(|| PathBuf::from("/sys"), PathBuf::from);
        Self::scan_from(&sys_root, Path::new("/proc"), Path::new("/usr/share/hwdata"))
    }

    /// Scan an arbitrary sysfs / procfs / hwdata root (used by deterministic unit tests).
    #[must_use]
    pub fn scan_from(sys_root: &Path, proc_root: &Path, hwdata_root: &Path) -> Self {
        let hostname = read_trim(&proc_root.join("sys/kernel/hostname")).unwrap_or_else(|| "neodesk".to_owned());
        let kernel = read_trim(&proc_root.join("sys/kernel/osrelease")).unwrap_or_else(|| "Linux".to_owned());
        let firmware = read_firmware_summary(sys_root);
        let root_disk = detect_root_block_device(proc_root);

        let mut raw_pci = collect_pci_raw(sys_root);
        let mut raw_usb = collect_usb_raw(sys_root);
        let pci_pairs: HashSet<(String, String)> =
            raw_pci.iter().map(|d| (d.vendor_hex.clone(), d.device_hex.clone())).collect();
        let usb_pairs: HashSet<(String, String)> =
            raw_usb.iter().map(|d| (d.vendor_hex.clone(), d.product_hex.clone())).collect();

        let pci_db = IdLookup::load(&hwdata_root.join("pci.ids"), &pci_pairs);
        let usb_db = IdLookup::load(&hwdata_root.join("usb.ids"), &usb_pairs);

        let mut devices = Vec::new();
        let mut seen_pci_used: HashSet<String> = HashSet::new();

        // 1. Network adapters
        collect_network_devices(sys_root, &pci_db, &usb_db, &kernel, &mut devices, &mut seen_pci_used);
        // 2. Bluetooth controllers
        collect_bluetooth_devices(sys_root, &usb_db, &kernel, &mut devices);
        // 3. Audio devices
        collect_audio_devices(sys_root, &kernel, &mut devices);
        // 4. Connected input devices (Keyboards, Mice, Trackpads, Touchscreens, Smart Pencils / Tablets)
        collect_input_devices(sys_root, &usb_db, &kernel, &mut devices);
        // 5. Physical disk drives
        collect_block_devices(sys_root, root_disk.as_deref(), &kernel, &mut devices);
        // 6. Cameras & capture devices (V4L2)
        collect_camera_devices(sys_root, &kernel, &mut devices);
        // 7. Thunderbolt / USB4 domains & connected devices
        collect_thunderbolt_devices(sys_root, &kernel, &mut devices);
        // 8. PCI devices (Display adapters, Storage controllers, USB/TB controllers, Unclaimed/System devices)
        raw_pci.sort_by(|a, b| a.address.cmp(&b.address));
        for pci in raw_pci {
            if seen_pci_used.contains(&pci.address) {
                continue;
            }
            devices.push(build_pci_entry(sys_root, &pci, &pci_db, &kernel));
        }
        // 9. USB peripherals & root hubs
        raw_usb.sort_by(|a, b| a.sysfs_id.cmp(&b.sysfs_id));
        for usb in raw_usb {
            devices.push(build_usb_entry(&usb, &usb_db, &kernel));
        }
        // 10. Processors
        collect_processors(proc_root, &kernel, &mut devices);
        // 11. Batteries & power supplies
        collect_power_devices(sys_root, &kernel, &mut devices);

        devices.sort_by(|a, b| {
            a.category
                .cmp(&b.category)
                .then_with(|| a.hidden.cmp(&b.hidden))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Self { hostname, kernel, firmware, devices }
    }

    /// Return all visible non-hidden connected human input devices (`H236`).
    #[must_use]
    pub fn connected_inputs(&self) -> Vec<&DeviceEntry> {
        self.devices.iter().filter(|d| !d.hidden && d.input_kind.is_some()).collect()
    }

    /// Return connected input devices of one specific [`InputKind`].
    #[must_use]
    pub fn inputs_of_kind(&self, kind: InputKind) -> Vec<&DeviceEntry> {
        self.devices.iter().filter(|d| !d.hidden && d.input_kind == Some(kind)).collect()
    }

    /// True if at least one live input device of `kind` is currently connected.
    #[must_use]
    pub fn has_input_kind(&self, kind: InputKind) -> bool {
        self.devices.iter().any(|d| !d.hidden && d.input_kind == Some(kind))
    }

    /// Count of non-hidden devices requiring attention (no driver or warning).
    #[must_use]
    pub fn issue_count(&self) -> usize {
        self.devices.iter().filter(|d| !d.hidden && d.health.needs_attention()).count()
    }

    /// Filter devices by visibility (`show_hidden`) and case-insensitive search query.
    #[must_use]
    pub fn filtered(&self, show_hidden: bool, query: &str) -> Vec<&DeviceEntry> {
        let q = query.trim().to_ascii_lowercase();
        self.devices
            .iter()
            .filter(|d| show_hidden || !d.hidden)
            .filter(|d| {
                if q.is_empty() {
                    return true;
                }
                d.name.to_ascii_lowercase().contains(&q)
                    || d.manufacturer.to_ascii_lowercase().contains(&q)
                    || d.category.label().to_ascii_lowercase().contains(&q)
                    || d.driver.as_deref().is_some_and(|m| m.to_ascii_lowercase().contains(&q))
                    || d.hardware_ids.iter().any(|h| h.to_ascii_lowercase().contains(&q))
                    || d.location.to_ascii_lowercase().contains(&q)
                    || d.bus.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }
}

/// Lightweight streaming lookup against `/usr/share/hwdata/{pci,usb}.ids` for only the requested IDs.
struct IdLookup {
    vendors: HashMap<String, String>,
    devices: HashMap<(String, String), String>,
}

impl IdLookup {
    fn load(path: &Path, pairs: &HashSet<(String, String)>) -> Self {
        let mut vendors = HashMap::new();
        let mut devices = HashMap::new();
        if pairs.is_empty() {
            return Self { vendors, devices };
        }
        let wanted_vendors: HashSet<&str> = pairs.iter().map(|(v, _)| v.as_str()).collect();
        let Ok(file) = fs::File::open(path) else {
            return Self { vendors, devices };
        };
        let reader = BufReader::new(file);
        let mut current_vendor: Option<String> = None;
        for line in reader.lines().map_while(Result::ok) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !line.starts_with('\t') {
                // Stop once we enter device-class tables (`C 00 ...`)
                if line.starts_with("C ") {
                    break;
                }
                if line.len() >= 6 && &line[4..6] == "  " {
                    let vid = line[..4].to_ascii_lowercase();
                    if wanted_vendors.contains(vid.as_str()) {
                        vendors.insert(vid.clone(), line[6..].trim().to_owned());
                        current_vendor = Some(vid);
                    } else {
                        current_vendor = None;
                    }
                } else {
                    current_vendor = None;
                }
            } else if let Some(ref vid) = current_vendor
                && line.starts_with('\t')
                && !line.starts_with("\t\t")
                && line.len() >= 7
                && &line[5..7] == "  "
            {
                let did = line[1..5].to_ascii_lowercase();
                if pairs.contains(&(vid.clone(), did.clone())) {
                    devices.insert((vid.clone(), did), line[7..].trim().to_owned());
                }
            }
        }
        Self { vendors, devices }
    }

    fn vendor(&self, vid: &str) -> Option<&str> {
        self.vendors.get(vid).map(String::as_str)
    }

    fn device(&self, vid: &str, did: &str) -> Option<&str> {
        self.devices.get(&(vid.to_owned(), did.to_owned())).map(String::as_str)
    }
}

struct RawPci {
    address: String,
    sysfs: PathBuf,
    vendor_hex: String,
    device_hex: String,
    class_code: u32,
    driver: Option<String>,
    irq: Option<String>,
    modalias: Option<String>,
}

struct RawUsb {
    sysfs_id: String,
    sysfs: PathBuf,
    vendor_hex: String,
    product_hex: String,
    manufacturer: Option<String>,
    product: Option<String>,
    speed: Option<String>,
    max_power: Option<String>,
    authorized: bool,
    driver: Option<String>,
    dev_class: u8,
    modalias: Option<String>,
}

fn read_trim(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn read_hex_4(path: &Path) -> Option<String> {
    let s = read_trim(path)?;
    let clean = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(&s);
    if clean.len() <= 4 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("{:0>4}", clean.to_ascii_lowercase()))
    } else {
        None
    }
}

fn read_driver_name(dev_dir: &Path) -> Option<String> {
    fs::read_link(dev_dir.join("driver")).ok()?.file_name()?.to_str().map(str::to_owned)
}

fn read_driver_version(sys_root: &Path, driver: Option<&str>, kernel: &str) -> Option<String> {
    let name = driver?;
    read_trim(&sys_root.join("module").join(name).join("version")).or_else(|| Some(format!("Linux {kernel}")))
}

fn read_firmware_summary(sys_root: &Path) -> String {
    let dmi = sys_root.join("class/dmi/id");
    let vendor = read_trim(&dmi.join("sys_vendor")).unwrap_or_default();
    let product = read_trim(&dmi.join("product_name")).unwrap_or_default();
    let bios = read_trim(&dmi.join("bios_version")).unwrap_or_default();
    let mut parts = Vec::new();
    let model = format!("{vendor} {product}").trim().to_owned();
    if !model.is_empty() {
        parts.push(model);
    }
    if !bios.is_empty() {
        parts.push(format!("UEFI/BIOS {bios}"));
    }
    if parts.is_empty() { "Standard x86_64 PC".to_owned() } else { parts.join(" · ") }
}

fn detect_root_block_device(proc_root: &Path) -> Option<String> {
    let mounts = fs::read_to_string(proc_root.join("mounts")).ok()?;
    for line in mounts.lines() {
        let mut cols = line.split_whitespace();
        let (Some(src), Some(target)) = (cols.next(), cols.next()) else { continue };
        if target == "/"
            && let Some(dev_name) = src.strip_prefix("/dev/")
        {
            return Some(base_disk_name(dev_name));
        }
    }
    None
}

fn base_disk_name(dev: &str) -> String {
    if dev.starts_with("nvme") || dev.starts_with("mmcblk") {
        if let Some(idx) = dev.rfind('p')
            && dev[idx + 1..].chars().all(|c| c.is_ascii_digit())
        {
            return dev[..idx].to_owned();
        }
        return dev.to_owned();
    }
    dev.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned()
}

fn is_essential_module(module: &str) -> bool {
    matches!(
        module,
        "nvme"
            | "ahci"
            | "sd_mod"
            | "ext4"
            | "btrfs"
            | "dm_mod"
            | "i915"
            | "xe"
            | "amdgpu"
            | "nvidia"
            | "nouveau"
            | "xhci_pci"
            | "xhci_hcd"
            | "usbhid"
            | "hid_generic"
            | "atkbd"
            | "pcieport"
    )
}

fn collect_pci_raw(sys_root: &Path) -> Vec<RawPci> {
    let dir = sys_root.join("bus/pci/devices");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(address) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let Some(vendor_hex) = read_hex_4(&p.join("vendor")) else { continue };
        let Some(device_hex) = read_hex_4(&p.join("device")) else { continue };
        let class_code = read_trim(&p.join("class"))
            .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).ok())
            .unwrap_or(0);
        let driver = read_driver_name(&p);
        let irq = read_trim(&p.join("irq")).filter(|i| i != "0");
        let modalias = read_trim(&p.join("modalias"));
        out.push(RawPci { address, sysfs: p, vendor_hex, device_hex, class_code, driver, irq, modalias });
    }
    out
}

fn collect_usb_raw(sys_root: &Path) -> Vec<RawUsb> {
    let dir = sys_root.join("bus/usb/devices");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Some(sysfs_id) = entry.file_name().to_str().map(str::to_owned) else { continue };
        // Skip per-interface sub-entries (`1-2:1.0`); keep real USB devices & root hubs.
        if sysfs_id.contains(':') {
            continue;
        }
        let p = entry.path();
        let Some(vendor_hex) = read_hex_4(&p.join("idVendor")) else { continue };
        let Some(product_hex) = read_hex_4(&p.join("idProduct")) else { continue };
        let manufacturer = read_trim(&p.join("manufacturer"));
        let product = read_trim(&p.join("product"));
        let speed = read_trim(&p.join("speed"));
        let max_power = read_trim(&p.join("bMaxPower"));
        let authorized = read_trim(&p.join("authorized")).is_none_or(|v| v != "0");
        let dev_class = read_trim(&p.join("bDeviceClass"))
            .and_then(|s| u8::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0);
        let driver = read_driver_name(&p).or_else(|| first_usb_interface_driver(&p, &sysfs_id));
        let modalias = read_trim(&p.join("modalias"));
        out.push(RawUsb {
            sysfs_id,
            sysfs: p,
            vendor_hex,
            product_hex,
            manufacturer,
            product,
            speed,
            max_power,
            authorized,
            driver,
            dev_class,
            modalias,
        });
    }
    out
}

fn first_usb_interface_driver(dev_dir: &Path, sysfs_id: &str) -> Option<String> {
    let prefix = format!("{sysfs_id}:");
    let entries = fs::read_dir(dev_dir).ok()?;
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_some_and(|n| n.starts_with(&prefix))
            && let Some(drv) = read_driver_name(&entry.path())
        {
            return Some(drv);
        }
    }
    None
}

fn pci_class_classification(class_code: u32, driver: Option<&str>) -> (DeviceCategory, bool) {
    let base = (class_code >> 16) & 0xff;
    let sub = (class_code >> 8) & 0xff;
    match (base, sub) {
        (0x03, _) => (DeviceCategory::DisplayAdapters, false),
        (0x02, _) => (DeviceCategory::NetworkAdapters, false),
        (0x01, _) => (DeviceCategory::DiskDrives, false),
        (0x04, 0x01 | 0x03) => (DeviceCategory::Audio, false),
        (0x04, _) => (DeviceCategory::CamerasAndImaging, false),
        (0x0c, 0x03 | 0x0a) => (DeviceCategory::UsbAndThunderbolt, false),
        (0x0d, 0x11) => (DeviceCategory::Bluetooth, false),
        // Bridges, memory/ISA/LPC/SMBus/thermal/host-bus plumbing stay in hidden SystemDevices unless missing a driver.
        (0x05 | 0x06 | 0x08 | 0x0b | 0x0c | 0x11, _) => (DeviceCategory::SystemDevices, true),
        _ => {
            let missing = driver.is_none();
            if missing { (DeviceCategory::AttentionRequired, false) } else { (DeviceCategory::SystemDevices, true) }
        }
    }
}

fn build_pci_entry(sys_root: &Path, pci: &RawPci, pci_db: &IdLookup, kernel: &str) -> DeviceEntry {
    let (mut category, hidden) = pci_class_classification(pci.class_code, pci.driver.as_deref());
    let vendor_name =
        pci_db.vendor(&pci.vendor_hex).map_or_else(|| format!("PCI Vendor 0x{}", pci.vendor_hex), str::to_owned);
    let dev_name = pci_db
        .device(&pci.vendor_hex, &pci.device_hex)
        .map_or_else(|| format!("{vendor_name} Device {}", pci.device_hex), str::to_owned);

    let health = if pci.driver.is_some() || hidden { DeviceHealth::Working } else { DeviceHealth::NoDriver };
    if health.needs_attention() && category == DeviceCategory::SystemDevices {
        category = DeviceCategory::AttentionRequired;
    }

    let mut hw_ids =
        vec![format!("PCI\\VEN_{}&DEV_{}", pci.vendor_hex.to_ascii_uppercase(), pci.device_hex.to_ascii_uppercase())];
    if let Some(m) = &pci.modalias {
        hw_ids.push(m.clone());
    }

    let mut resources = Vec::new();
    if let Some(irq) = &pci.irq {
        resources.push(("IRQ".to_owned(), irq.clone()));
    }
    if let Ok(res_txt) = fs::read_to_string(pci.sysfs.join("resource")) {
        let mut bar_idx = 0usize;
        for line in res_txt.lines().take(6) {
            let mut cols = line.split_whitespace();
            let (Some(start), Some(end), Some(flags)) = (cols.next(), cols.next(), cols.next()) else { continue };
            let s = u64::from_str_radix(start.trim_start_matches("0x"), 16).unwrap_or(0);
            let e = u64::from_str_radix(end.trim_start_matches("0x"), 16).unwrap_or(0);
            let f = u64::from_str_radix(flags.trim_start_matches("0x"), 16).unwrap_or(0);
            if s != 0 && e > s {
                let kind = if (f & 0x100) != 0 { "I/O Port" } else { "Memory Range" };
                resources.push((format!("{kind} (BAR{bar_idx})"), format!("{start} – {end}")));
            }
            bar_idx += 1;
        }
    }

    let mut capabilities = Vec::new();
    if let Some(speed) = read_trim(&pci.sysfs.join("current_link_speed"))
        && speed != "Unknown"
        && let Some(width) = read_trim(&pci.sysfs.join("current_link_width"))
    {
        capabilities.push(format!("PCIe x{width} · {speed}"));
    }
    if category == DeviceCategory::DisplayAdapters
        && let Some(vram) = read_trim(&pci.sysfs.join("mem_info_vram_total")).and_then(|v| v.parse::<u64>().ok())
    {
        capabilities.push(format!("{} VRAM", format_bytes(vram)));
    }

    let critical_reason = match category {
        DeviceCategory::DisplayAdapters => {
            Some("Disabling an active display adapter would blank your desktop session.".to_owned())
        }
        DeviceCategory::DiskDrives => {
            Some("Storage controllers are protected to keep system disks mounted.".to_owned())
        }
        DeviceCategory::SystemDevices => Some("Core PCI bus and platform bridges cannot be disabled.".to_owned()),
        _ => None,
    };

    let reloadable_module = pci.driver.as_deref().filter(|m| !is_essential_module(m)).map(str::to_owned);
    let power_state = read_trim(&pci.sysfs.join("power_state")).unwrap_or_else(|| "D0".to_owned());
    let details = vec![
        ("PCI Address".to_owned(), pci.address.clone()),
        ("Class Code".to_owned(), format!("0x{:06x}", pci.class_code)),
        ("Power State".to_owned(), power_state),
        ("Sysfs Path".to_owned(), pci.sysfs.display().to_string()),
    ];

    DeviceEntry {
        id: format!("pci:{}", pci.address),
        name: dev_name,
        manufacturer: vendor_name,
        category,
        input_kind: None,
        bus: "PCI Express".to_owned(),
        location: format!("PCI {}", pci.address),
        driver_version: read_driver_version(sys_root, pci.driver.as_deref(), kernel),
        driver: pci.driver.clone(),
        health,
        hidden,
        hardware_ids: hw_ids,
        sysfs_path: pci.sysfs.display().to_string(),
        capabilities,
        resources,
        details,
        control: DeviceControl {
            bus: Some("pci".to_owned()),
            sysfs_id: Some(pci.address.clone()),
            enabled: pci.driver.is_some(),
            critical_reason,
            reloadable_module,
        },
    }
}

fn format_usb_speed(raw: Option<&str>) -> String {
    match raw {
        Some("1.5") => "USB 1.0 Low Speed (1.5 Mbps)".to_owned(),
        Some("12") => "USB 1.1 Full Speed (12 Mbps)".to_owned(),
        Some("480") => "USB 2.0 High Speed (480 Mbps)".to_owned(),
        Some("5000") => "USB 3.2 Gen 1 (5 Gbps)".to_owned(),
        Some("10000") => "USB 3.2 Gen 2 (10 Gbps)".to_owned(),
        Some("20000") => "USB 3.2 Gen 2x2 (20 Gbps)".to_owned(),
        Some(other) => format!("USB ({other} Mbps)"),
        None => "USB".to_owned(),
    }
}

fn build_usb_entry(usb: &RawUsb, usb_db: &IdLookup, kernel: &str) -> DeviceEntry {
    let is_root_hub = usb.sysfs_id.starts_with("usb");
    let vendor_name = usb
        .manufacturer
        .clone()
        .or_else(|| usb_db.vendor(&usb.vendor_hex).map(str::to_owned))
        .unwrap_or_else(|| format!("USB Vendor 0x{}", usb.vendor_hex));
    let name = usb
        .product
        .clone()
        .or_else(|| usb_db.device(&usb.vendor_hex, &usb.product_hex).map(str::to_owned))
        .unwrap_or_else(|| format!("{vendor_name} USB Device ({}:{})", usb.vendor_hex, usb.product_hex));

    let health = if !usb.authorized {
        DeviceHealth::Disabled
    } else if usb.driver.is_some() || usb.dev_class == 0x09 {
        DeviceHealth::Working
    } else {
        DeviceHealth::NoDriver
    };

    let speed_str = format_usb_speed(usb.speed.as_deref());
    let mut capabilities = vec![speed_str.clone()];
    if let Some(p) = &usb.max_power {
        capabilities.push(format!("Max Power {p}"));
    }
    let mut hw_ids =
        vec![format!("USB\\VID_{}&PID_{}", usb.vendor_hex.to_ascii_uppercase(), usb.product_hex.to_ascii_uppercase())];
    if let Some(m) = &usb.modalias {
        hw_ids.push(m.clone());
    }

    let mut resources = Vec::new();
    resources.push(("Link Speed".to_owned(), speed_str.clone()));
    if let Some(p) = &usb.max_power {
        resources.push(("Bus Power Budget".to_owned(), p.clone()));
    }

    let category = match usb.vendor_hex.as_str() {
        "1edb" | "0fd9" => DeviceCategory::CamerasAndImaging, // Blackmagic Design / Elgato studio peripherals
        _ => DeviceCategory::UsbAndThunderbolt,
    };
    let critical_reason = is_root_hub.then(|| "USB root hubs are required to keep USB ports active.".to_owned());
    let details = vec![
        ("USB Port".to_owned(), usb.sysfs_id.clone()),
        ("Authorized".to_owned(), if usb.authorized { "Yes" } else { "No" }.to_owned()),
        ("USB Class".to_owned(), format!("0x{:02x}", usb.dev_class)),
        ("Sysfs Path".to_owned(), usb.sysfs.display().to_string()),
    ];

    DeviceEntry {
        id: format!("usb:{}", usb.sysfs_id),
        name,
        manufacturer: vendor_name,
        category,
        input_kind: None,
        bus: speed_str,
        location: format!("USB Port {}", usb.sysfs_id),
        driver_version: usb.driver.as_ref().map(|_| format!("Linux {kernel}")),
        driver: usb.driver.clone(),
        health,
        hidden: is_root_hub,
        hardware_ids: hw_ids,
        sysfs_path: usb.sysfs.display().to_string(),
        capabilities,
        resources,
        details,
        control: DeviceControl {
            bus: Some("usb".to_owned()),
            sysfs_id: Some(usb.sysfs_id.clone()),
            enabled: usb.authorized,
            critical_reason,
            reloadable_module: usb.driver.as_deref().filter(|m| !is_essential_module(m)).map(str::to_owned),
        },
    }
}

fn collect_network_devices(
    sys_root: &Path,
    pci_db: &IdLookup,
    usb_db: &IdLookup,
    kernel: &str,
    out: &mut Vec<DeviceEntry>,
    seen_pci: &mut HashSet<String>,
) {
    let dir = sys_root.join("class/net");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    for entry in entries.flatten() {
        let Some(iface) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if iface == "lo" || iface.starts_with("veth") || iface.starts_with("docker") || iface.starts_with("virbr") {
            continue;
        }
        let p = entry.path();
        let dev_link = p.join("device");
        if !dev_link.exists() {
            continue;
        }
        let driver = read_driver_name(&dev_link);
        let operstate = read_trim(&p.join("operstate")).unwrap_or_else(|| "unknown".to_owned());
        let mac = read_trim(&p.join("address")).unwrap_or_default();
        let is_wifi = p.join("wireless").exists() || p.join("phy80211").exists();
        let mut vendor = "Network Adapter".to_owned();
        let mut name = format!("{} ({iface})", if is_wifi { "Wi-Fi Adapter" } else { "Ethernet Adapter" });
        let mut hw_ids = Vec::new();
        let mut bus = "PCI Express".to_owned();
        let mut ctrl_bus = None;
        let mut ctrl_id = None;

        if let (Some(v), Some(d)) = (read_hex_4(&dev_link.join("vendor")), read_hex_4(&dev_link.join("device"))) {
            if let Some(vn) = pci_db.vendor(&v) {
                vn.clone_into(&mut vendor);
            }
            if let Some(dn) = pci_db.device(&v, &d) {
                name = format!("{dn} ({iface})");
            }
            hw_ids.push(format!("PCI\\VEN_{}&DEV_{}", v.to_ascii_uppercase(), d.to_ascii_uppercase()));
            if let Ok(canon) = fs::canonicalize(&dev_link)
                && let Some(addr) = canon.file_name().and_then(|s| s.to_str())
            {
                seen_pci.insert(addr.to_owned());
                ctrl_bus = Some("pci".to_owned());
                ctrl_id = Some(addr.to_owned());
            }
        } else if let (Some(v), Some(d)) =
            (read_hex_4(&dev_link.join("../idVendor")), read_hex_4(&dev_link.join("../idProduct")))
        {
            "USB".clone_into(&mut bus);
            if let Some(vn) = usb_db.vendor(&v) {
                vn.clone_into(&mut vendor);
            }
            if let Some(dn) = usb_db.device(&v, &d) {
                name = format!("{dn} ({iface})");
            }
            hw_ids.push(format!("USB\\VID_{}&PID_{}", v.to_ascii_uppercase(), d.to_ascii_uppercase()));
        }

        let mut capabilities = vec![if is_wifi { "Wi-Fi".to_owned() } else { "Ethernet".to_owned() }];
        capabilities.push(format!("Link: {operstate}"));
        if let Some(spd) = read_trim(&p.join("speed")).and_then(|s| s.parse::<i64>().ok()).filter(|&s| s > 0) {
            capabilities.push(format!("{spd} Mbps"));
        }

        let details = vec![
            ("Interface".to_owned(), iface.clone()),
            ("MAC Address".to_owned(), mac),
            ("Link State".to_owned(), operstate.clone()),
        ];

        out.push(DeviceEntry {
            id: format!("net:{iface}"),
            name,
            manufacturer: vendor,
            category: DeviceCategory::NetworkAdapters,
            input_kind: None,
            bus,
            location: iface,
            driver_version: read_driver_version(sys_root, driver.as_deref(), kernel),
            driver: driver.clone(),
            health: DeviceHealth::Working,
            hidden: false,
            hardware_ids: hw_ids,
            sysfs_path: p.display().to_string(),
            capabilities,
            resources: Vec::new(),
            details,
            control: DeviceControl {
                bus: ctrl_bus,
                sysfs_id: ctrl_id,
                enabled: true,
                critical_reason: None,
                reloadable_module: driver.as_deref().filter(|m| !is_essential_module(m)).map(str::to_owned),
            },
        });
    }
}

fn collect_bluetooth_devices(sys_root: &Path, usb_db: &IdLookup, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let dir = sys_root.join("class/bluetooth");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    for entry in entries.flatten() {
        let Some(hci) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if !hci.starts_with("hci") || hci.contains(':') {
            continue;
        }
        let p = entry.path();
        let dev = p.join("device");
        let driver = read_driver_name(&dev);
        let addr = read_trim(&p.join("address")).unwrap_or_default();
        let mut manufacturer = "Bluetooth Controller".to_owned();
        let mut name = format!("Bluetooth Radio ({hci})");
        let mut hw_ids = Vec::new();
        if let (Some(v), Some(d)) = (read_hex_4(&dev.join("../idVendor")), read_hex_4(&dev.join("../idProduct"))) {
            if let Some(vn) = usb_db.vendor(&v) {
                vn.clone_into(&mut manufacturer);
            }
            if let Some(dn) = usb_db.device(&v, &d) {
                name = format!("{dn} ({hci})");
            }
            hw_ids.push(format!("USB\\VID_{}&PID_{}", v.to_ascii_uppercase(), d.to_ascii_uppercase()));
        }
        out.push(DeviceEntry {
            id: format!("bt:{hci}"),
            name,
            manufacturer,
            category: DeviceCategory::Bluetooth,
            input_kind: None,
            bus: "Bluetooth HCI".to_owned(),
            location: hci,
            driver_version: read_driver_version(sys_root, driver.as_deref(), kernel),
            driver: driver.clone(),
            health: DeviceHealth::Working,
            hidden: false,
            hardware_ids: hw_ids,
            sysfs_path: p.display().to_string(),
            capabilities: vec!["Bluetooth LE & Classic".to_owned()],
            resources: Vec::new(),
            details: vec![("Controller Address".to_owned(), addr)],
            control: DeviceControl {
                bus: None,
                sysfs_id: None,
                enabled: true,
                critical_reason: None,
                reloadable_module: driver.as_deref().filter(|m| !is_essential_module(m)).map(str::to_owned),
            },
        });
    }
}

fn collect_audio_devices(sys_root: &Path, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let dir = sys_root.join("class/sound");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    for entry in entries.flatten() {
        let Some(card) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if !card.starts_with("card") || !card[4..].chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let p = entry.path();
        let card_id = read_trim(&p.join("id")).unwrap_or_else(|| card.clone());
        let driver = read_driver_name(&p.join("device")).or_else(|| read_driver_name(&p.join("device/..")));
        out.push(DeviceEntry {
            id: format!("sound:{card}"),
            name: format!("Audio Controller — {card_id}"),
            manufacturer: "ALSA / PipeWire Audio".to_owned(),
            category: DeviceCategory::Audio,
            input_kind: None,
            bus: "Audio Subsystem".to_owned(),
            location: card,
            driver_version: read_driver_version(sys_root, driver.as_deref(), kernel),
            driver: driver.clone(),
            health: DeviceHealth::Working,
            hidden: false,
            hardware_ids: Vec::new(),
            sysfs_path: p.display().to_string(),
            capabilities: vec!["PipeWire Native".to_owned()],
            resources: Vec::new(),
            details: vec![("ALSA Card ID".to_owned(), card_id)],
            control: DeviceControl {
                bus: None,
                sysfs_id: None,
                enabled: true,
                critical_reason: None,
                reloadable_module: driver.as_deref().filter(|m| !is_essential_module(m)).map(str::to_owned),
            },
        });
    }
}

/// Test bit `bit` inside a Linux sysfs space-separated hex bitmask (`capabilities/{ev,key,abs,rel}`, `properties`).
#[must_use]
pub fn sysfs_bit_is_set(mask: &str, bit: usize) -> bool {
    let words: Vec<u128> = mask.split_whitespace().filter_map(|w| u128::from_str_radix(w, 16).ok()).collect();
    if words.is_empty() {
        return false;
    }
    let word_bits = usize::BITS as usize;
    let word_idx = bit / word_bits;
    let bit_in_word = bit % word_bits;
    if word_idx >= words.len() {
        return false;
    }
    let from_right = words.len() - 1 - word_idx;
    (words[from_right] & (1u128 << bit_in_word)) != 0
}

/// Classify a Linux evdev input device strictly from its capability bitmasks (`H236`).
#[must_use]
pub fn classify_evdev_input(
    name: &str,
    ev: &str,
    key: &str,
    abs: &str,
    rel: &str,
    props: &str,
) -> Option<(InputKind, Vec<String>)> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("power button")
        || lower.contains("sleep button")
        || lower.contains("lid switch")
        || lower.contains("video bus")
        || lower.contains("pc speaker")
        || lower.contains("hdmi")
        || lower.contains("headphone")
        || lower.contains("consumer control")
        || lower.contains("system control")
    {
        return None;
    }
    let has_abs = sysfs_bit_is_set(ev, 3); // EV_ABS
    let has_rel = sysfs_bit_is_set(ev, 2); // EV_REL
    let has_key = sysfs_bit_is_set(ev, 1); // EV_KEY

    // Stylus / Smart Pencil / Drawing Tablet: BTN_TOOL_PEN (320), BTN_TOOL_RUBBER (321), BTN_STYLUS (331)
    let has_pen = sysfs_bit_is_set(key, 320) || sysfs_bit_is_set(key, 321) || sysfs_bit_is_set(key, 331);
    if has_abs && has_pen {
        let mut caps = vec!["Stylus / Smart Pencil".to_owned()];
        if sysfs_bit_is_set(abs, 24) {
            caps.push("Pressure".to_owned()); // ABS_PRESSURE
        }
        if sysfs_bit_is_set(abs, 26) || sysfs_bit_is_set(abs, 27) {
            caps.push("Tilt".to_owned()); // ABS_TILT_X / ABS_TILT_Y
        }
        if sysfs_bit_is_set(key, 321) {
            caps.push("Eraser".to_owned());
        }
        return Some((InputKind::Stylus, caps));
    }

    // Touchscreen: INPUT_PROP_DIRECT (bit 1) + BTN_TOUCH (330) or ABS_MT_POSITION_X (53)
    let is_direct = sysfs_bit_is_set(props, 1);
    let has_touch = sysfs_bit_is_set(key, 330);
    let has_mt = sysfs_bit_is_set(abs, 53);
    if has_abs && is_direct && (has_touch || has_mt) {
        let mut caps = vec!["Direct Touch".to_owned()];
        if has_mt {
            caps.push("Multi-touch".to_owned());
        }
        return Some((InputKind::Touchscreen, caps));
    }

    // Precision Trackpad / Touchpad: BTN_TOOL_FINGER (325) or BTN_TOOL_DOUBLETAP (333) + ABS_X (0)
    let is_pointer_pad = sysfs_bit_is_set(key, 325) || sysfs_bit_is_set(key, 333) || sysfs_bit_is_set(props, 0);
    if has_abs && is_pointer_pad && (sysfs_bit_is_set(abs, 0) || has_mt) && !is_direct {
        let mut caps = vec!["Precision Trackpad".to_owned()];
        if has_mt {
            caps.push("Multi-touch".to_owned());
        }
        if sysfs_bit_is_set(props, 2) {
            caps.push("Clickpad".to_owned()); // INPUT_PROP_BUTTONPAD
        }
        return Some((InputKind::Touchpad, caps));
    }

    // Mouse / Trackball: EV_REL (REL_X=0, REL_Y=1) + BTN_LEFT (272)
    if has_rel && sysfs_bit_is_set(rel, 0) && sysfs_bit_is_set(rel, 1) && sysfs_bit_is_set(key, 272) {
        let mut caps = vec!["Pointer".to_owned()];
        if sysfs_bit_is_set(rel, 8) || sysfs_bit_is_set(rel, 11) {
            caps.push("Scroll Wheel".to_owned()); // REL_WHEEL / REL_WHEEL_HI_RES
        }
        return Some((InputKind::Mouse, caps));
    }

    // Game Controller: BTN_GAMEPAD (304) or BTN_JOYSTICK (288)
    if has_key && (sysfs_bit_is_set(key, 304) || sysfs_bit_is_set(key, 288)) {
        return Some((InputKind::GameController, vec!["Gamepad / HID".to_owned()]));
    }

    // Standard Keyboard: KEY_Q (16) + KEY_W (17) + KEY_E (18) + KEY_ENTER (28)
    if has_key
        && sysfs_bit_is_set(key, 16)
        && sysfs_bit_is_set(key, 17)
        && sysfs_bit_is_set(key, 18)
        && sysfs_bit_is_set(key, 28)
    {
        return Some((InputKind::Keyboard, vec!["Full Keyboard".to_owned()]));
    }

    None
}

fn evdev_bus_label(bustype: &str) -> &'static str {
    match bustype.trim().to_ascii_lowercase().as_str() {
        "0003" => "USB HID",
        "0005" => "Bluetooth HID",
        "0011" => "PS/2 / i8042",
        "0018" => "I2C HID",
        "0019" => "Platform / ACPI",
        "001c" => "SPI HID",
        _ => "HID / Input",
    }
}

fn clean_input_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Apple Inc. ")
        && rest.starts_with("Apple ")
    {
        return rest.to_owned();
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() >= 2 && words[0].eq_ignore_ascii_case(words[1]) {
        return words[1..].join(" ");
    }
    trimmed.to_owned()
}

/// A connected game controller's event device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamepadNode {
    /// Its file name in `/dev/input`, such as `event5`.
    pub name: String,
    /// Major and minor device number.
    pub dev: (u32, u32),
    /// Number of the input device (`inputN` in sysfs). Each connection gets a new one, so it tells a controller that
    /// was plugged in again from the one that had this name before.
    pub connection: u32,
}

/// The connected game controllers, by name. Keyboards and mice are never among them, whatever buttons they have.
///
/// Only event devices count: the kernel also makes a `js*` device for a mouse with absolute positions, such as the
/// one of a virtual machine.
#[must_use]
pub fn gamepad_nodes(sys_root: &Path) -> Vec<GamepadNode> {
    let Ok(entries) = fs::read_dir(sys_root.join("class/input")) else { return Vec::new() };
    let mut nodes: Vec<GamepadNode> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_prefix("event")?.parse::<u32>().ok()?;
            let device = entry.path().join("device");
            if !is_gamepad_only_key_bitmap(&read_trim(&device.join("capabilities/key"))?) {
                return None;
            }
            let numbers = read_trim(&entry.path().join("dev"))?;
            let (major, minor) = numbers.split_once(':')?;
            let input = fs::read_link(&device).ok()?;
            let connection = input.file_name()?.to_str()?.strip_prefix("input")?.parse().ok()?;
            Some(GamepadNode { name, dev: (major.parse().ok()?, minor.parse().ok()?), connection })
        })
        .collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    nodes
}

/// Check the kernel's `capabilities/key` bit mask: true only when gamepad or joystick buttons (`BTN_JOYSTICK` 0x120,
/// `BTN_GAMEPAD` 0x130) are present and the letter keys (`KEY_Q`..`KEY_P`, 16..25) are not.
fn is_gamepad_only_key_bitmap(mask: &str) -> bool {
    let has_letters = (16..=25).all(|key| sysfs_bit_is_set(mask, key));
    let has_gamepad_button = [0x120, 0x130, 0x131].into_iter().any(|button| sysfs_bit_is_set(mask, button));
    has_gamepad_button && !has_letters
}

/// Fast check for whether at least one real physical keyboard (built-in, USB, PS/2, I2C, wireless
/// keyboard+mouse combo receiver, or Bluetooth HID) is connected under `sys_root` (`/sys`),
/// suppressing only virtual macro-keyboard sub-interfaces exposed by gaming mice and synthetic
/// virtual keyboards (`H271`).
#[must_use]
pub fn has_physical_keyboard(sys_root: &Path) -> bool {
    let dir = sys_root.join("class/input");
    let Ok(entries) = fs::read_dir(&dir) else { return false };
    let mut mouse_names_by_vid_pid: HashMap<(String, String), Vec<String>> = HashMap::new();
    let mut keyboards: Vec<(String, String, String)> = Vec::new();
    for entry in entries.flatten() {
        let Some(ev_name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if !ev_name.starts_with("event") {
            continue;
        }
        let dev = entry.path().join("device");
        let Some(raw_name) = read_trim(&dev.join("name")) else { continue };
        let lower = raw_name.to_ascii_lowercase();
        if lower.contains("waydroid") || lower.contains("ydotool") || lower.contains("virtual") {
            continue;
        }
        let caps_dir = dev.join("capabilities");
        let ev = read_trim(&caps_dir.join("ev")).unwrap_or_default();
        let key = read_trim(&caps_dir.join("key")).unwrap_or_default();
        let abs = read_trim(&caps_dir.join("abs")).unwrap_or_default();
        let rel = read_trim(&caps_dir.join("rel")).unwrap_or_default();
        let props = read_trim(&dev.join("properties")).unwrap_or_default();
        let Some((kind, _)) = classify_evdev_input(&raw_name, &ev, &key, &abs, &rel, &props) else {
            continue;
        };
        let vid = read_hex_4(&dev.join("id/vendor")).unwrap_or_default();
        let pid = read_hex_4(&dev.join("id/product")).unwrap_or_default();
        let clean = clean_input_name(&raw_name).to_ascii_lowercase();
        match kind {
            InputKind::Mouse => {
                if !vid.is_empty() && vid != "0000" {
                    mouse_names_by_vid_pid.entry((vid, pid)).or_default().push(clean);
                }
                // Combo single-evdev nodes (e.g. unified dongle / KVM) advertising full QWERTY keys
                // alongside pointer axes are real physical keyboards too.
                if sysfs_bit_is_set(&ev, 1)
                    && sysfs_bit_is_set(&key, 16)
                    && sysfs_bit_is_set(&key, 17)
                    && sysfs_bit_is_set(&key, 18)
                    && sysfs_bit_is_set(&key, 28)
                    && !lower.contains("mouse")
                {
                    return true;
                }
            }
            InputKind::Keyboard => {
                keyboards.push((vid, pid, clean));
            }
            _ => {}
        }
    }
    keyboards.into_iter().any(|(vid, pid, kb_name)| {
        let Some(mouse_names) = (!vid.is_empty()).then(|| mouse_names_by_vid_pid.get(&(vid, pid))).flatten() else {
            return true;
        };
        // Suppress only when the keyboard interface shares the gaming mouse's model name or
        // explicitly labels itself as a mouse sub-interface (preserves Logitech Unifying/Bolt
        // combo receivers, TrackPoint keyboards, and QMK/MouseKeys keyboards).
        let is_gaming_mouse_macro =
            kb_name.contains("mouse") || mouse_names.iter().any(|m| !m.is_empty() && kb_name.starts_with(m.as_str()));
        !is_gaming_mouse_macro
    })
}

fn collect_input_devices(sys_root: &Path, usb_db: &IdLookup, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let dir = sys_root.join("class/input");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    // First pass: gather classified evdev entries so secondary macro-keyboard interfaces exposed
    // by gaming mice (same USB VID:PID as a Mouse) don't clutter Keyboards / Connected Devices.
    let mut raw_items = Vec::new();
    let mut mouse_vid_pids: HashSet<(String, String)> = HashSet::new();
    for entry in entries.flatten() {
        let Some(ev_name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if !ev_name.starts_with("event") {
            continue;
        }
        let dev = entry.path().join("device");
        let Some(raw_name) = read_trim(&dev.join("name")) else { continue };
        let caps_dir = dev.join("capabilities");
        let ev = read_trim(&caps_dir.join("ev")).unwrap_or_default();
        let key = read_trim(&caps_dir.join("key")).unwrap_or_default();
        let abs = read_trim(&caps_dir.join("abs")).unwrap_or_default();
        let rel = read_trim(&caps_dir.join("rel")).unwrap_or_default();
        let props = read_trim(&dev.join("properties")).unwrap_or_default();

        let Some((kind, capabilities)) = classify_evdev_input(&raw_name, &ev, &key, &abs, &rel, &props) else {
            continue;
        };
        let vid = read_hex_4(&dev.join("id/vendor")).unwrap_or_default();
        let pid = read_hex_4(&dev.join("id/product")).unwrap_or_default();
        if kind == InputKind::Mouse && !vid.is_empty() && vid != "0000" {
            mouse_vid_pids.insert((vid.clone(), pid.clone()));
        }
        raw_items.push((ev_name, dev, clean_input_name(&raw_name), kind, capabilities, vid, pid));
    }

    let mut seen_names: HashSet<(InputKind, String)> = HashSet::new();
    for (ev_name, dev, name, kind, capabilities, vid, pid) in raw_items {
        // Suppress virtual macro/media keyboard sub-interfaces belonging to a connected gaming mouse.
        if kind == InputKind::Keyboard && !vid.is_empty() && mouse_vid_pids.contains(&(vid.clone(), pid.clone())) {
            continue;
        }
        if !seen_names.insert((kind, name.clone())) {
            continue;
        }
        let bustype = read_trim(&dev.join("id/bustype")).unwrap_or_default();
        let bus = evdev_bus_label(&bustype).to_owned();
        let manufacturer = usb_db.vendor(&vid).map_or_else(
            || {
                if vid.is_empty() || vid == "0000" { "System Input".to_owned() } else { format!("HID Vendor 0x{vid}") }
            },
            str::to_owned,
        );

        let mut hw_ids = Vec::new();
        if !vid.is_empty() && vid != "0000" {
            hw_ids.push(format!("HID\\VID_{}&PID_{}", vid.to_ascii_uppercase(), pid.to_ascii_uppercase()));
        }
        if let Some(m) = read_trim(&dev.join("modalias")) {
            hw_ids.push(m);
        }

        let category = match kind {
            InputKind::Keyboard => DeviceCategory::Keyboards,
            InputKind::Mouse | InputKind::Touchpad | InputKind::GameController => DeviceCategory::MiceAndTrackpads,
            InputKind::Touchscreen | InputKind::Stylus => DeviceCategory::TouchAndStylus,
        };
        let driver = read_driver_name(&dev).or_else(|| Some("evdev".to_owned()));
        out.push(DeviceEntry {
            id: format!("input:{ev_name}"),
            name,
            manufacturer,
            category,
            input_kind: Some(kind),
            bus,
            location: format!("/dev/input/{ev_name}"),
            driver_version: read_driver_version(sys_root, driver.as_deref(), kernel),
            driver,
            health: DeviceHealth::Working,
            hidden: false,
            hardware_ids: hw_ids,
            sysfs_path: dev.display().to_string(),
            capabilities,
            resources: Vec::new(),
            details: vec![
                ("Input Class".to_owned(), kind.label().to_owned()),
                ("Event Node".to_owned(), format!("/dev/input/{ev_name}")),
                ("Bus Code".to_owned(), bustype),
            ],
            control: DeviceControl { enabled: true, ..DeviceControl::default() },
        });
    }
}

fn collect_block_devices(sys_root: &Path, root_disk: Option<&str>, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let dir = sys_root.join("block");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let is_virtual = name.starts_with("loop") || name.starts_with("zram") || name.starts_with("ram");
        let p = entry.path();
        let sectors = read_trim(&p.join("size")).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        if sectors == 0 {
            continue;
        }
        let bytes = sectors.saturating_mul(512);
        let model = read_trim(&p.join("device/model")).unwrap_or_else(|| name.clone());
        let vendor = read_trim(&p.join("device/vendor")).unwrap_or_else(|| {
            if name.starts_with("nvme") { "NVMe Storage".to_owned() } else { "Storage Device".to_owned() }
        });
        let serial = read_trim(&p.join("device/serial")).unwrap_or_default();
        let removable = read_trim(&p.join("removable")).is_some_and(|v| v == "1");
        let rotational = read_trim(&p.join("queue/rotational")).is_some_and(|v| v == "1");
        let is_optical = name.starts_with("sr") || read_trim(&p.join("device/type")).as_deref() == Some("5");
        let driver = read_driver_name(&p.join("device")).or_else(|| read_driver_name(&p.join("device/device")));
        let is_root = root_disk.is_some_and(|r| r == name);
        let mut caps = vec![format_bytes(bytes)];
        caps.push(if is_optical {
            "Optical drive".to_owned()
        } else if name.starts_with("zram") {
            "Compressed RAM".to_owned()
        } else if name.starts_with("loop") {
            "Loop image".to_owned()
        } else if name.starts_with("nvme") {
            "NVMe SSD".to_owned()
        } else if rotational {
            "HDD".to_owned()
        } else {
            "SSD / Flash".to_owned()
        });
        if removable {
            caps.push("Removable".to_owned());
        }
        if is_root {
            caps.push("System Boot Disk".to_owned());
        }

        out.push(DeviceEntry {
            id: format!("block:{name}"),
            name: format!("{model} ({})", format_bytes(bytes)),
            manufacturer: vendor,
            category: DeviceCategory::DiskDrives,
            input_kind: None,
            bus: if name.starts_with("nvme") {
                "NVMe / PCIe"
            } else if removable {
                "USB / Removable"
            } else {
                "SATA / SCSI"
            }
            .to_owned(),
            location: format!("/dev/{name}"),
            driver_version: read_driver_version(sys_root, driver.as_deref(), kernel),
            driver,
            health: DeviceHealth::Working,
            hidden: is_virtual,
            hardware_ids: vec![format!("STORAGE\\DISK_{}", name.to_ascii_uppercase())],
            sysfs_path: p.display().to_string(),
            capabilities: caps,
            resources: vec![("Capacity".to_owned(), format_bytes(bytes))],
            details: vec![
                ("Device Node".to_owned(), format!("/dev/{name}")),
                ("Serial Number".to_owned(), if serial.is_empty() { "—".to_owned() } else { serial }),
                ("Removable".to_owned(), if removable { "Yes" } else { "No" }.to_owned()),
            ],
            control: DeviceControl {
                enabled: true,
                critical_reason: is_root.then(|| "Contains the active NeoDesk OS root filesystem.".to_owned()),
                ..DeviceControl::default()
            },
        });
    }
}

fn collect_camera_devices(sys_root: &Path, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let dir = sys_root.join("class/video4linux");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    let mut nodes: Vec<_> = entries.flatten().collect();
    nodes.sort_by_key(fs::DirEntry::file_name);
    let mut seen_parents: HashSet<String> = HashSet::new();
    for entry in nodes {
        let Some(node) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let p = entry.path();
        let raw_name = read_trim(&p.join("name")).unwrap_or_else(|| node.clone());
        let name = raw_name.trim_end_matches(':').trim().to_owned();
        let parent_key = fs::canonicalize(p.join("device")).map_or_else(|_| name.clone(), |c| c.display().to_string());
        if !seen_parents.insert(parent_key) {
            continue;
        }
        let driver = read_driver_name(&p.join("device"));
        out.push(DeviceEntry {
            id: format!("v4l2:{node}"),
            name,
            manufacturer: "Video4Linux Camera / Capture".to_owned(),
            category: DeviceCategory::CamerasAndImaging,
            input_kind: None,
            bus: "Video4Linux2".to_owned(),
            location: format!("/dev/{node}"),
            driver_version: read_driver_version(sys_root, driver.as_deref(), kernel),
            driver: driver.clone(),
            health: DeviceHealth::Working,
            hidden: false,
            hardware_ids: Vec::new(),
            sysfs_path: p.display().to_string(),
            capabilities: vec!["Video Capture".to_owned()],
            resources: Vec::new(),
            details: vec![("Video Node".to_owned(), format!("/dev/{node}"))],
            control: DeviceControl {
                enabled: true,
                reloadable_module: driver.as_deref().filter(|m| !is_essential_module(m)).map(str::to_owned),
                ..DeviceControl::default()
            },
        });
    }
}

fn collect_thunderbolt_devices(sys_root: &Path, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let dir = sys_root.join("bus/thunderbolt/devices");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    for entry in entries.flatten() {
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let p = entry.path();
        let Some(dev_name) = read_trim(&p.join("device_name")) else { continue };
        let vendor = read_trim(&p.join("vendor_name")).unwrap_or_else(|| "Thunderbolt / USB4".to_owned());
        let authorized = read_trim(&p.join("authorized")).is_none_or(|v| v != "0");
        let generation = read_trim(&p.join("generation")).unwrap_or_default();
        let mut caps = Vec::new();
        if !generation.is_empty() {
            caps.push(format!("Thunderbolt Gen {generation}"));
        }
        caps.push(if authorized { "Authorized".to_owned() } else { "Pending Auth".to_owned() });

        out.push(DeviceEntry {
            id: format!("tb:{id}"),
            name: dev_name,
            manufacturer: vendor,
            category: DeviceCategory::UsbAndThunderbolt,
            input_kind: None,
            bus: "Thunderbolt / USB4".to_owned(),
            location: format!("Thunderbolt {id}"),
            driver: Some("thunderbolt".to_owned()),
            driver_version: Some(format!("Linux {kernel}")),
            health: if authorized {
                DeviceHealth::Working
            } else {
                DeviceHealth::Warning("Awaiting authorization".to_owned())
            },
            hidden: false,
            hardware_ids: vec![format!("THUNDERBOLT\\{id}")],
            sysfs_path: p.display().to_string(),
            capabilities: caps,
            resources: Vec::new(),
            details: vec![("Domain / Route".to_owned(), id)],
            control: DeviceControl { enabled: authorized, ..DeviceControl::default() },
        });
    }
}

fn collect_processors(proc_root: &Path, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let Ok(cpuinfo) = fs::read_to_string(proc_root.join("cpuinfo")) else { return };
    let mut model = String::new();
    let mut vendor = String::new();
    let mut count = 0usize;
    let mut flags = String::new();
    for line in cpuinfo.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "processor" => count += 1,
                "model name" if model.is_empty() => val.clone_into(&mut model),
                "vendor_id" if vendor.is_empty() => val.clone_into(&mut vendor),
                "flags" if flags.is_empty() => val.clone_into(&mut flags),
                _ => {}
            }
        }
    }
    if count == 0 {
        return;
    }
    let mfg = match vendor.as_str() {
        "GenuineIntel" => "Intel Corporation",
        "AuthenticAMD" => "Advanced Micro Devices, Inc.",
        _ => vendor.as_str(),
    };
    let mut caps = vec![format!("{count} Logical Threads")];
    for isa in ["avx512f", "avx2", "aes", "vmx", "svm"] {
        if flags.split_whitespace().any(|f| f == isa) {
            caps.push(isa.to_ascii_uppercase());
        }
    }
    out.push(DeviceEntry {
        id: "cpu:package0".to_owned(),
        name: if model.is_empty() {
            format!("Processor ({count} threads)")
        } else {
            format!("{model} ({count} threads)")
        },
        manufacturer: mfg.to_owned(),
        category: DeviceCategory::Processors,
        input_kind: None,
        bus: "System Processor".to_owned(),
        location: "CPU Package 0".to_owned(),
        driver: Some("acpi-cpufreq / intel_pstate".to_owned()),
        driver_version: Some(format!("Linux {kernel}")),
        health: DeviceHealth::Working,
        hidden: false,
        hardware_ids: vec![format!("ACPI\\PROCESSOR_{}", vendor.to_ascii_uppercase())],
        sysfs_path: "/sys/devices/system/cpu".to_owned(),
        capabilities: caps,
        resources: vec![("Logical Processors".to_owned(), count.to_string())],
        details: vec![("Vendor ID".to_owned(), vendor)],
        control: DeviceControl {
            enabled: true,
            critical_reason: Some("System processor cannot be disabled.".to_owned()),
            ..DeviceControl::default()
        },
    });
}

fn collect_power_devices(sys_root: &Path, kernel: &str, out: &mut Vec<DeviceEntry>) {
    let dir = sys_root.join("class/power_supply");
    let Ok(entries) = fs::read_dir(&dir) else { return };
    for entry in entries.flatten() {
        let Some(ps) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let p = entry.path();
        let kind = read_trim(&p.join("type")).unwrap_or_else(|| "Power".to_owned());
        let status = read_trim(&p.join("status")).unwrap_or_default();
        let cap = read_trim(&p.join("capacity")).map(|c| format!("{c}%"));
        let model = read_trim(&p.join("model_name")).unwrap_or_else(|| format!("{kind} ({ps})"));
        let mfg = read_trim(&p.join("manufacturer")).unwrap_or_else(|| "ACPI Power".to_owned());
        let mut caps = vec![kind.clone()];
        if let Some(c) = cap {
            caps.push(c);
        }
        if !status.is_empty() {
            caps.push(status.clone());
        }
        out.push(DeviceEntry {
            id: format!("power:{ps}"),
            name: model,
            manufacturer: mfg,
            category: DeviceCategory::BatteriesAndPower,
            input_kind: None,
            bus: "ACPI Power Supply".to_owned(),
            location: ps,
            driver: Some("acpi-battery".to_owned()),
            driver_version: Some(format!("Linux {kernel}")),
            health: DeviceHealth::Working,
            hidden: false,
            hardware_ids: Vec::new(),
            sysfs_path: p.display().to_string(),
            capabilities: caps,
            resources: Vec::new(),
            details: vec![("Power Type".to_owned(), kind), ("Status".to_owned(), status)],
            control: DeviceControl { enabled: true, ..DeviceControl::default() },
        });
    }
}

/// Format raw bytes as a clean human-readable GiB/MiB string.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB { format!("{:.1} GiB", b / GIB) } else { format!("{:.0} MiB", b / MIB) }
}

/// Group a slice of device references by [`DeviceCategory`], lifting any device with
/// `health.needs_attention()` into [`DeviceCategory::AttentionRequired`] as well.
#[must_use]
pub fn grouped_by_category<'a>(entries: &[&'a DeviceEntry]) -> BTreeMap<DeviceCategory, Vec<&'a DeviceEntry>> {
    let mut map: BTreeMap<DeviceCategory, Vec<&'a DeviceEntry>> = BTreeMap::new();
    for &dev in entries {
        if dev.health.needs_attention() && dev.category != DeviceCategory::AttentionRequired {
            map.entry(DeviceCategory::AttentionRequired).or_default().push(dev);
        }
        map.entry(dev.category).or_default().push(dev);
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, content).expect("write");
    }

    #[test]
    fn classifies_mouse_trackpad_touchscreen_stylus_and_keyboard_bitmasks() {
        // Mouse: EV_REL (bit 2) + EV_KEY (bit 1), REL_X/Y/WHEEL, BTN_LEFT (272)
        let mouse = classify_evdev_input("Logitech MX Master 3S", "7", "10000 0 0 0 0", "0", "903", "0");
        assert_eq!(mouse.as_ref().map(|(k, _)| *k), Some(InputKind::Mouse));

        // Precision Trackpad: EV_ABS (bit 3), BTN_TOOL_FINGER (325 -> word 5 bit 5 = 0x20), ABS_MT_POSITION_X (53)
        let pad = classify_evdev_input(
            "Apple SPI Trackpad",
            "b",
            "20 0 0 0 0 0",
            "20000000000001",
            "0",
            "5", // POINTER + BUTTONPAD
        );
        assert_eq!(pad.as_ref().map(|(k, _)| *k), Some(InputKind::Touchpad));

        // Touchscreen: INPUT_PROP_DIRECT (bit 1 = 0x2) + BTN_TOUCH (330 -> word 5 bit 10 = 0x400)
        let touch = classify_evdev_input("ELAN Touchscreen", "b", "400 0 0 0 0 0", "20000000000001", "0", "2");
        assert_eq!(touch.as_ref().map(|(k, _)| *k), Some(InputKind::Touchscreen));

        // Smart Pencil / Stylus: BTN_TOOL_PEN (320 -> word 5 bit 0 = 0x1) + ABS_PRESSURE (24) + ABS_TILT_X (26)
        let pen = classify_evdev_input("Wacom Intuos Pro Pen", "b", "3 0 0 0 0 0", "5000003", "0", "0");
        assert_eq!(pen.as_ref().map(|(k, _)| *k), Some(InputKind::Stylus));
        let (_, caps) = pen.expect("pen");
        assert!(caps.iter().any(|c| c == "Pressure"));
        assert!(caps.iter().any(|c| c == "Tilt"));
        assert!(caps.iter().any(|c| c == "Eraser"));

        // Noise buttons filtered out
        assert_eq!(classify_evdev_input("Power Button", "3", "1000000", "0", "0", "0"), None);
    }

    #[test]
    fn scans_synthetic_sysfs_resolving_pci_usb_ids_issues_and_critical_guards() {
        let td = tempfile::tempdir().expect("tempdir");
        let sys = td.path().join("sys");
        let proc = td.path().join("proc");
        let hw = td.path().join("hwdata");

        write(&proc.join("sys/kernel/hostname"), "neodesk-test\n");
        write(&proc.join("sys/kernel/osrelease"), "6.19.0-neodesk\n");
        write(&proc.join("mounts"), "/dev/nvme0n1p2 / btrfs rw 0 0\n");
        write(
            &proc.join("cpuinfo"),
            "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Core i7\nflags\t: avx2 aes\n",
        );

        write(&hw.join("pci.ids"), "8086  Intel Corporation\n\t9a49  TigerLake-LP GT2 [Iris Xe Graphics]\n");
        write(&hw.join("usb.ids"), "0fd9  Elgato Systems GmbH\n\t0080  Stream Deck MK.2\n");

        // GPU (critical, working)
        let gpu = sys.join("bus/pci/devices/0000:00:02.0");
        write(&gpu.join("vendor"), "0x8086\n");
        write(&gpu.join("device"), "0x9a49\n");
        write(&gpu.join("class"), "0x030000\n");
        write(&gpu.join("irq"), "128\n");
        fs::create_dir_all(sys.join("bus/pci/drivers/i915")).expect("drv");
        std::os::unix::fs::symlink(sys.join("bus/pci/drivers/i915"), gpu.join("driver")).expect("sym");

        // Elgato USB device (toggleable)
        let usb = sys.join("bus/usb/devices/1-2");
        write(&usb.join("idVendor"), "0fd9\n");
        write(&usb.join("idProduct"), "0080\n");
        write(&usb.join("speed"), "480\n");
        write(&usb.join("bMaxPower"), "500mA\n");
        write(&usb.join("authorized"), "1\n");
        fs::create_dir_all(sys.join("bus/usb/drivers/usbhid")).expect("usbhid");
        std::os::unix::fs::symlink(sys.join("bus/usb/drivers/usbhid"), usb.join("driver")).expect("sym");

        // Unclaimed PCI device (flagged NoDriver!)
        let mystery = sys.join("bus/pci/devices/0000:00:19.0");
        write(&mystery.join("vendor"), "0x8086\n");
        write(&mystery.join("device"), "0x9999\n");
        write(&mystery.join("class"), "0x078000\n");

        // Root NVMe disk (critical guard)
        let nvme = sys.join("block/nvme0n1");
        write(&nvme.join("size"), "500118192\n");
        write(&nvme.join("device/model"), "Samsung SSD 980\n");
        write(&nvme.join("removable"), "0\n");
        write(&nvme.join("queue/rotational"), "0\n");

        let inv = DeviceInventory::scan_from(&sys, &proc, &hw);
        assert_eq!(inv.hostname, "neodesk-test");
        assert_eq!(inv.issue_count(), 1, "unclaimed PCI device must trigger 1 issue");

        let gpu_entry = inv.devices.iter().find(|d| d.id == "pci:0000:00:02.0").expect("gpu");
        assert_eq!(gpu_entry.category, DeviceCategory::DisplayAdapters);
        assert_eq!(gpu_entry.manufacturer, "Intel Corporation");
        assert!(gpu_entry.name.contains("Iris Xe"));
        assert!(!gpu_entry.control.can_toggle(), "active display adapter must be critical-guarded");

        let elgato = inv.devices.iter().find(|d| d.id == "usb:1-2").expect("elgato");
        assert_eq!(elgato.category, DeviceCategory::CamerasAndImaging);
        assert_eq!(elgato.name, "Stream Deck MK.2");
        assert!(elgato.control.can_toggle(), "USB peripheral should be toggleable");

        let disk = inv.devices.iter().find(|d| d.id == "block:nvme0n1").expect("nvme");
        assert!(disk.control.critical_reason.is_some(), "root OS disk must be critical-guarded");
    }

    #[test]
    #[allow(clippy::too_many_lines)] // synthetic sysfs fixture exercising every hardware collector
    fn scans_all_hardware_subsystems_dedups_gaming_mouse_and_supports_filtering_and_grouping() {
        let td = tempfile::tempdir().expect("tempdir");
        let sys = td.path().join("sys");
        let proc = td.path().join("proc");
        let hw = td.path().join("hwdata");

        write(&proc.join("sys/kernel/hostname"), "workstation\n");
        write(&proc.join("sys/kernel/osrelease"), "6.19.0-neodesk\n");
        write(&proc.join("mounts"), "/dev/sda2 / btrfs rw 0 0\n");
        write(
            &proc.join("cpuinfo"),
            "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: Ryzen 9\nflags\t: avx512f avx2 aes svm\n\
             processor\t: 1\nvendor_id\t: AuthenticAMD\nmodel name\t: Ryzen 9\nflags\t: avx512f avx2 aes svm\n",
        );

        // Firmware DMI summary
        write(&sys.join("class/dmi/id/sys_vendor"), "NeoDesk Labs\n");
        write(&sys.join("class/dmi/id/product_name"), "Workstation Pro\n");
        write(&sys.join("class/dmi/id/bios_version"), "1.42\n");

        // PCI & USB ID databases (including comments, unmatched vendor, and C-class table stop)
        write(
            &hw.join("pci.ids"),
            "# comment\n10ec  Realtek Semiconductor\n\t8168  RTL8111/8168 Gigabit\n8086  Intel Corporation\n\t1234  Audio Controller\n\t5678  XHCI USB\n\t9999  Host Bridge\nC 00  Unclassified\n",
        );
        write(
            &hw.join("usb.ids"),
            "1532  Razer USA, Ltd\n\t0084  DeathAdder V2\n0b95  ASIX Electronics\n\t1790  AX88179 Gigabit\n8087  Intel Corp.\n\t0026  AX201 Bluetooth\n",
        );

        // 1. Network: PCI Wi-Fi + USB Ethernet + ignored lo/docker0
        let pci_wifi = sys.join("bus/pci/devices/0000:02:00.0");
        write(&pci_wifi.join("vendor"), "0x10ec\n");
        write(&pci_wifi.join("device"), "0x8168\n");
        write(&pci_wifi.join("class"), "0x028000\n");
        fs::create_dir_all(sys.join("bus/pci/drivers/r8169")).expect("r8169");
        std::os::unix::fs::symlink(sys.join("bus/pci/drivers/r8169"), pci_wifi.join("driver")).expect("sym");
        let wlan = sys.join("class/net/wlan0");
        fs::create_dir_all(wlan.join("wireless")).expect("wireless");
        write(&wlan.join("operstate"), "up\n");
        write(&wlan.join("address"), "aa:bb:cc:dd:ee:ff\n");
        write(&wlan.join("speed"), "1000\n");
        std::os::unix::fs::symlink(&pci_wifi, wlan.join("device")).expect("net pci link");

        let usb_parent = sys.join("bus/usb/devices/1-6");
        write(&usb_parent.join("idVendor"), "0b95\n");
        write(&usb_parent.join("idProduct"), "1790\n");
        fs::create_dir_all(usb_parent.join("1-6:1.0")).expect("iface");
        let eth = sys.join("class/net/enp0s20u1");
        fs::create_dir_all(&eth).expect("eth");
        write(&eth.join("operstate"), "down\n");
        write(&eth.join("address"), "11:22:33:44:55:66\n");
        std::os::unix::fs::symlink(usb_parent.join("1-6:1.0"), eth.join("device")).expect("net usb link");
        fs::create_dir_all(sys.join("class/net/lo")).expect("lo");
        fs::create_dir_all(sys.join("class/net/docker0")).expect("docker0");

        // 2. Bluetooth HCI controller
        let bt_parent = sys.join("bus/usb/devices/1-5");
        write(&bt_parent.join("idVendor"), "8087\n");
        write(&bt_parent.join("idProduct"), "0026\n");
        fs::create_dir_all(bt_parent.join("1-5:1.0")).expect("bt iface");
        fs::create_dir_all(sys.join("bus/usb/drivers/btusb")).expect("btusb");
        std::os::unix::fs::symlink(sys.join("bus/usb/drivers/btusb"), bt_parent.join("1-5:1.0/driver"))
            .expect("bt drv");
        let hci = sys.join("class/bluetooth/hci0");
        fs::create_dir_all(&hci).expect("hci0");
        write(&hci.join("address"), "00:11:22:33:44:55\n");
        std::os::unix::fs::symlink(bt_parent.join("1-5:1.0"), hci.join("device")).expect("hci dev");
        fs::create_dir_all(sys.join("class/bluetooth/hci0:256")).expect("skip conn");

        // 3. Audio ALSA card
        let card0 = sys.join("class/sound/card0");
        write(&card0.join("id"), "PCH\n");
        fs::create_dir_all(card0.join("device")).expect("card dev");
        fs::create_dir_all(sys.join("bus/pci/drivers/snd_hda_intel")).expect("snd");
        std::os::unix::fs::symlink(sys.join("bus/pci/drivers/snd_hda_intel"), card0.join("device/driver"))
            .expect("snd drv");
        fs::create_dir_all(sys.join("class/sound/controlC0")).expect("skip ctl");

        // 4. Inputs: Gaming Mouse (doubled vendor name) + same VID:PID macro keyboard (must be deduplicated!) +
        //    real Apple keyboard + Trackpad + Touchscreen + Stylus + Gamepad
        let ev0 = sys.join("class/input/event0/device");
        write(&ev0.join("name"), "Razer Razer DeathAdder V2\n");
        write(&ev0.join("id/vendor"), "1532\n");
        write(&ev0.join("id/product"), "0084\n");
        write(&ev0.join("id/bustype"), "0003\n");
        write(&ev0.join("modalias"), "input:b0003v1532p0084\n");
        write(&ev0.join("capabilities/ev"), "7\n");
        write(&ev0.join("capabilities/key"), "10000 0 0 0 0\n");
        write(&ev0.join("capabilities/rel"), "903\n");

        let ev1 = sys.join("class/input/event1/device");
        write(&ev1.join("name"), "Razer DeathAdder V2 Keyboard\n");
        write(&ev1.join("id/vendor"), "1532\n");
        write(&ev1.join("id/product"), "0084\n");
        write(&ev1.join("id/bustype"), "0003\n");
        write(&ev1.join("capabilities/ev"), "3\n");
        write(&ev1.join("capabilities/key"), "10070000\n");

        let ev2 = sys.join("class/input/event2/device");
        write(&ev2.join("name"), "Apple Inc. Apple Internal Keyboard\n");
        write(&ev2.join("id/vendor"), "0000\n");
        write(&ev2.join("id/bustype"), "001c\n");
        write(&ev2.join("capabilities/ev"), "3\n");
        write(&ev2.join("capabilities/key"), "10070000\n");

        let ev3 = sys.join("class/input/event3/device");
        write(&ev3.join("name"), "ELAN Touchscreen\n");
        write(&ev3.join("id/bustype"), "0018\n");
        write(&ev3.join("capabilities/ev"), "b\n");
        write(&ev3.join("capabilities/key"), "400 0 0 0 0 0\n");
        write(&ev3.join("capabilities/abs"), "20000000000001\n");
        write(&ev3.join("properties"), "2\n");

        let ev4 = sys.join("class/input/event4/device");
        write(&ev4.join("name"), "Xbox Wireless Controller\n");
        write(&ev4.join("id/bustype"), "0005\n");
        write(&ev4.join("capabilities/ev"), "3\n");
        write(&ev4.join("capabilities/key"), "1000000000000 0 0 0 0\n");

        // 5. Block devices: root SATA HDD + removable USB flash + virtual loop0 + zero-size skip
        let sda = sys.join("block/sda");
        write(&sda.join("size"), "2000000000\n");
        write(&sda.join("device/model"), "WDC WD10EZEX\n");
        write(&sda.join("device/vendor"), "ATA\n");
        write(&sda.join("device/serial"), "WD-12345\n");
        write(&sda.join("removable"), "0\n");
        write(&sda.join("queue/rotational"), "1\n");

        let sdb = sys.join("block/sdb");
        write(&sdb.join("size"), "62914560\n");
        write(&sdb.join("removable"), "1\n");
        write(&sdb.join("queue/rotational"), "0\n");

        let loop0 = sys.join("block/loop0");
        write(&loop0.join("size"), "4096\n");
        write(&sys.join("block/loop1/size"), "0\n");

        // 6. V4L2 camera deduplication (two nodes pointing at same device + trailing colon trim)
        let cam_dev = sys.join("devices/uvc-cam");
        fs::create_dir_all(&cam_dev).expect("cam_dev");
        fs::create_dir_all(sys.join("bus/usb/drivers/uvcvideo")).expect("uvc");
        std::os::unix::fs::symlink(sys.join("bus/usb/drivers/uvcvideo"), cam_dev.join("driver")).expect("uvc sym");
        for node in ["video0", "video1"] {
            let v = sys.join("class/video4linux").join(node);
            write(&v.join("name"), "HD Pro Webcam C920: \n");
            std::os::unix::fs::symlink(&cam_dev, v.join("device")).expect("v4l2 sym");
        }

        // 7. Thunderbolt authorized + pending-auth devices
        let tb0 = sys.join("bus/thunderbolt/devices/0-0");
        write(&tb0.join("device_name"), "Thunderbolt 4 Host\n");
        write(&tb0.join("vendor_name"), "Intel\n");
        write(&tb0.join("authorized"), "1\n");
        write(&tb0.join("generation"), "4\n");

        let tb1 = sys.join("bus/thunderbolt/devices/0-1");
        write(&tb1.join("device_name"), "External Dock\n");
        write(&tb1.join("authorized"), "0\n");

        // 8. PCI extras: GPU with VRAM + BAR resource + PCIe link, Audio, USB XHCI, Storage, Host bridge (hidden)
        let gpu = sys.join("bus/pci/devices/0000:01:00.0");
        write(&gpu.join("vendor"), "0x8086\n");
        write(&gpu.join("device"), "0x5678\n");
        write(&gpu.join("class"), "0x030000\n");
        write(&gpu.join("irq"), "42\n");
        write(&gpu.join("current_link_speed"), "16.0 GT/s PCIe\n");
        write(&gpu.join("current_link_width"), "16\n");
        write(&gpu.join("mem_info_vram_total"), "8589934592\n");
        write(&gpu.join("power_state"), "D0\n");
        write(&gpu.join("modalias"), "pci:v00008086d00005678\n");
        write(
            &gpu.join("resource"),
            "0x00000000a0000000 0x00000000afffffff 0x0000000000040200\n\
             0x0000000000003000 0x00000000000030ff 0x0000000000040101\n",
        );
        fs::create_dir_all(sys.join("bus/pci/drivers/xe")).expect("xe");
        std::os::unix::fs::symlink(sys.join("bus/pci/drivers/xe"), gpu.join("driver")).expect("xe sym");

        let bridge = sys.join("bus/pci/devices/0000:00:00.0");
        write(&bridge.join("vendor"), "0x8086\n");
        write(&bridge.join("device"), "0x9999\n");
        write(&bridge.join("class"), "0x060000\n");

        let storage = sys.join("bus/pci/devices/0000:00:17.0");
        write(&storage.join("vendor"), "0x8086\n");
        write(&storage.join("device"), "0x1234\n");
        write(&storage.join("class"), "0x010601\n");

        // 9. USB root hub (hidden, critical), disabled USB device, unbound USB device with interface driver
        let hub = sys.join("bus/usb/devices/usb1");
        write(&hub.join("idVendor"), "1d6b\n");
        write(&hub.join("idProduct"), "0003\n");
        write(&hub.join("speed"), "10000\n");
        write(&hub.join("bDeviceClass"), "09\n");
        write(&hub.join("authorized"), "1\n");

        let dis_usb = sys.join("bus/usb/devices/1-3");
        write(&dis_usb.join("idVendor"), "1532\n");
        write(&dis_usb.join("idProduct"), "0084\n");
        write(&dis_usb.join("speed"), "12\n");
        write(&dis_usb.join("bMaxPower"), "100mA\n");
        write(&dis_usb.join("authorized"), "0\n");
        write(&dis_usb.join("modalias"), "usb:v1532p0084\n");

        let iface_usb = sys.join("bus/usb/devices/1-4");
        write(&iface_usb.join("idVendor"), "1edb\n");
        write(&iface_usb.join("idProduct"), "bd3b\n");
        write(&iface_usb.join("speed"), "5000\n");
        write(&iface_usb.join("authorized"), "1\n");
        fs::create_dir_all(iface_usb.join("1-4:1.0")).expect("if0");
        std::os::unix::fs::symlink(sys.join("bus/usb/drivers/uvcvideo"), iface_usb.join("1-4:1.0/driver"))
            .expect("if0 drv");

        // 10. Power supply (battery)
        let bat = sys.join("class/power_supply/BAT0");
        write(&bat.join("type"), "Battery\n");
        write(&bat.join("status"), "Discharging\n");
        write(&bat.join("capacity"), "84\n");
        write(&bat.join("model_name"), "NeoCell 65Wh\n");
        write(&bat.join("manufacturer"), "NeoPower\n");

        let inv = DeviceInventory::scan_from(&sys, &proc, &hw);
        assert_eq!(inv.firmware, "NeoDesk Labs Workstation Pro · UEFI/BIOS 1.42");
        assert!(inv.devices.iter().any(|d| d.id == "net:wlan0" && d.name.contains("RTL8111")));
        assert!(inv.devices.iter().any(|d| d.id == "net:enp0s20u1" && d.bus == "USB"));
        assert!(inv.devices.iter().any(|d| d.id == "bt:hci0" && d.name.contains("AX201")));
        assert!(inv.devices.iter().any(|d| d.id == "sound:card0"));
        assert!(inv.devices.iter().any(|d| d.id == "v4l2:video0" && d.name == "HD Pro Webcam C920"));
        assert!(!inv.devices.iter().any(|d| d.id == "v4l2:video1"), "duplicate V4L2 node must be deduped");
        assert!(inv.devices.iter().any(|d| d.id == "tb:0-0" && d.health == DeviceHealth::Working));
        assert!(inv.devices.iter().any(|d| d.id == "tb:0-1" && d.health.needs_attention()));
        assert!(inv.devices.iter().any(|d| d.id == "power:BAT0"));
        assert!(inv.devices.iter().any(|d| d.id == "cpu:package0" && d.manufacturer.contains("Advanced Micro")));
        assert!(inv.devices.iter().any(|d| d.id == "block:sda" && d.control.critical_reason.is_some()));
        assert!(inv.devices.iter().any(|d| d.id == "block:sdb" && d.bus == "USB / Removable"));
        assert!(inv.devices.iter().any(|d| d.id == "block:loop0" && d.hidden));
        assert!(inv.devices.iter().any(|d| d.id == "usb:1-3" && d.health == DeviceHealth::Disabled));
        assert!(inv.devices.iter().any(|d| d.id == "usb:1-4" && d.category == DeviceCategory::CamerasAndImaging));
        assert!(inv.devices.iter().any(|d| d.id == "usb:usb1" && d.hidden && d.control.critical_reason.is_some()));

        // Input deduplication & name cleanup checks
        let mouse = inv.inputs_of_kind(InputKind::Mouse);
        assert_eq!(mouse.len(), 1);
        assert_eq!(mouse[0].name, "Razer DeathAdder V2");
        assert!(inv.has_input_kind(InputKind::Touchscreen));
        assert!(inv.has_input_kind(InputKind::GameController));
        let kbs = inv.inputs_of_kind(InputKind::Keyboard);
        assert_eq!(kbs.len(), 1, "gaming mouse macro keyboard must be suppressed");
        assert_eq!(kbs[0].name, "Apple Internal Keyboard");
        assert_eq!(inv.connected_inputs().len(), 4);

        // Filtering & grouping
        let all_visible = inv.filtered(false, "");
        let all_including_hidden = inv.filtered(true, "");
        assert!(all_including_hidden.len() > all_visible.len());
        assert!(inv.filtered(false, "razer").len() >= 2);
        assert!(inv.filtered(false, "pci\\ven_8086").len() >= 2);
        let grouped = grouped_by_category(&all_visible);
        assert!(grouped.contains_key(&DeviceCategory::AttentionRequired));
        assert!(grouped.contains_key(&DeviceCategory::DisplayAdapters));
    }

    #[test]
    fn covers_category_health_input_speed_and_formatting_helpers() {
        for cat in DeviceCategory::ALL {
            assert_ne!(cat.label(), "");
            assert_ne!(cat.icon(), "");
        }
        assert!(DeviceCategory::Keyboards.is_input());
        assert!(!DeviceCategory::DisplayAdapters.is_input());

        for kind in [
            InputKind::Mouse,
            InputKind::Touchpad,
            InputKind::Touchscreen,
            InputKind::Stylus,
            InputKind::Keyboard,
            InputKind::GameController,
        ] {
            assert_ne!(kind.label(), "");
            assert_ne!(kind.icon(), "");
        }

        for health in [
            DeviceHealth::Working,
            DeviceHealth::Disabled,
            DeviceHealth::NoDriver,
            DeviceHealth::Warning("Degraded".to_owned()),
        ] {
            assert_ne!(health.short_label(), "");
            assert_ne!(health.summary(), "");
        }

        assert_eq!(format_usb_speed(Some("1.5")), "USB 1.0 Low Speed (1.5 Mbps)");
        assert_eq!(format_usb_speed(Some("12")), "USB 1.1 Full Speed (12 Mbps)");
        assert_eq!(format_usb_speed(Some("480")), "USB 2.0 High Speed (480 Mbps)");
        assert_eq!(format_usb_speed(Some("5000")), "USB 3.2 Gen 1 (5 Gbps)");
        assert_eq!(format_usb_speed(Some("10000")), "USB 3.2 Gen 2 (10 Gbps)");
        assert_eq!(format_usb_speed(Some("20000")), "USB 3.2 Gen 2x2 (20 Gbps)");
        assert_eq!(format_usb_speed(Some("40000")), "USB (40000 Mbps)");
        assert_eq!(format_usb_speed(None), "USB");

        assert_eq!(evdev_bus_label("0011"), "PS/2 / i8042");
        assert_eq!(evdev_bus_label("0019"), "Platform / ACPI");
        assert_eq!(evdev_bus_label("ffff"), "HID / Input");

        assert_eq!(base_disk_name("nvme0n1p3"), "nvme0n1");
        assert_eq!(base_disk_name("mmcblk0p2"), "mmcblk0");
        assert_eq!(base_disk_name("nvme0n1"), "nvme0n1");
        assert_eq!(base_disk_name("sda2"), "sda");

        assert_eq!(format_bytes(512 * 1024 * 1024), "512 MiB");
        assert_eq!(format_bytes(4 * 1024 * 1024 * 1024), "4.0 GiB");

        assert_eq!(pci_class_classification(0x0002_0000, Some("e1000e")), (DeviceCategory::NetworkAdapters, false));
        assert_eq!(pci_class_classification(0x0004_0300, Some("snd_hda")), (DeviceCategory::Audio, false));
        assert_eq!(
            pci_class_classification(0x0004_0000, Some("blackmagic")),
            (DeviceCategory::CamerasAndImaging, false)
        );
        assert_eq!(pci_class_classification(0x000c_0330, Some("xhci_hcd")), (DeviceCategory::UsbAndThunderbolt, false));
        assert_eq!(pci_class_classification(0x000d_1100, Some("btusb")), (DeviceCategory::Bluetooth, false));
        assert_eq!(pci_class_classification(0x0013_0000, Some("misc")), (DeviceCategory::SystemDevices, true));
        assert!(!sysfs_bit_is_set("", 0));
        assert!(!sysfs_bit_is_set("1", 999));
    }

    #[test]
    fn finds_gamepads_and_never_keyboards_or_mice() {
        const PAD_KEYS: &str = "7fdb000000000000 0 0 0 0";
        let tmp = tempfile::tempdir().expect("tempdir");
        let input = tmp.path().join("class/input");
        let connect = |event: &str, number: u32, keys: &str, minor: u32| {
            let device = input.join(format!("input{number}"));
            fs::create_dir_all(device.join("capabilities")).expect("mkdir");
            fs::write(device.join("capabilities/key"), format!("{keys}\n")).expect("write");
            fs::create_dir_all(input.join(event)).expect("mkdir");
            fs::write(input.join(event).join("dev"), format!("13:{minor}\n")).expect("write");
            let link = input.join(event).join("device");
            let _ = fs::remove_file(&link);
            std::os::unix::fs::symlink(&device, link).expect("symlink");
        };
        assert_eq!(gamepad_nodes(tmp.path()), []);

        connect("event0", 1, "402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe", 64); // keyboard
        connect("event1", 2, "1f0000 0 0 0 0", 65); // the mouse of a virtual machine, which also has a js0
        connect("js0", 2, "1f0000 0 0 0 0", 0);
        connect("event2", 3, "7fdb000000000000 0 0 0 3ff0000", 66); // a keyboard with gamepad buttons
        assert_eq!(gamepad_nodes(tmp.path()), []);

        connect("event7", 12, PAD_KEYS, 71);
        connect("js1", 12, PAD_KEYS, 1);
        let pad = |connection| GamepadNode { name: "event7".to_owned(), dev: (13, 71), connection };
        assert_eq!(gamepad_nodes(tmp.path()), [pad(12)]);
        connect("event7", 13, PAD_KEYS, 71);
        assert_eq!(gamepad_nodes(tmp.path()), [pad(13)], "plugged in again");
    }

    #[test]
    fn detects_physical_keyboard_and_ignores_gaming_mouse_macro_or_virtual_keyboards() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sys = tmp.path();
        let write = |rel: &str, text: &str| {
            let p = sys.join(rel);
            fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            fs::write(&p, text).expect("write");
        };

        // Empty / tablet without keyboard → false
        assert!(!has_physical_keyboard(sys));

        // Gaming mouse + its macro keyboard sub-interface with same VID:PID → still false (no real keyboard)
        write("class/input/event0/device/name", "Razer DeathAdder V2\n");
        write("class/input/event0/device/id/vendor", "1532\n");
        write("class/input/event0/device/id/product", "0084\n");
        write("class/input/event0/device/capabilities/ev", "17\n");
        write("class/input/event0/device/capabilities/rel", "903\n");
        write("class/input/event0/device/capabilities/key", "10000 0 0 0 0\n");

        write("class/input/event1/device/name", "Razer DeathAdder V2 Keyboard\n");
        write("class/input/event1/device/id/vendor", "1532\n");
        write("class/input/event1/device/id/product", "0084\n");
        write("class/input/event1/device/capabilities/ev", "120013\n");
        write("class/input/event1/device/capabilities/key", "10070000\n");

        // Synthetic Waydroid virtual keyboard → ignored
        write("class/input/event2/device/name", "waydroid_virtual_keyboard\n");
        write("class/input/event2/device/capabilities/ev", "120013\n");
        write("class/input/event2/device/capabilities/key", "10070000\n");
        assert!(!has_physical_keyboard(sys));

        // Wireless keyboard + mouse combo dongle sharing USB VID:PID (distinct keyboard name) → true!
        let tmp_combo = tempfile::tempdir().expect("combo tempdir");
        let csys = tmp_combo.path();
        let cwrite = |rel: &str, text: &str| {
            let p = csys.join(rel);
            fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            fs::write(&p, text).expect("write");
        };
        cwrite("class/input/event0/device/name", "Logitech M185\n");
        cwrite("class/input/event0/device/id/vendor", "046d\n");
        cwrite("class/input/event0/device/id/product", "c52b\n");
        cwrite("class/input/event0/device/capabilities/ev", "17\n");
        cwrite("class/input/event0/device/capabilities/rel", "903\n");
        cwrite("class/input/event0/device/capabilities/key", "10000 0 0 0 0\n");
        cwrite("class/input/event1/device/name", "Logitech K270\n");
        cwrite("class/input/event1/device/id/vendor", "046d\n");
        cwrite("class/input/event1/device/id/product", "c52b\n");
        cwrite("class/input/event1/device/capabilities/ev", "120013\n");
        cwrite("class/input/event1/device/capabilities/key", "10070000\n");
        assert!(has_physical_keyboard(csys), "wireless combo keyboard sharing VID:PID must be detected");

        // Real built-in / USB / Bluetooth keyboard → true
        write("class/input/event3/device/name", "Apple Internal Keyboard\n");
        write("class/input/event3/device/id/vendor", "05ac\n");
        write("class/input/event3/device/id/product", "027a\n");
        write("class/input/event3/device/capabilities/ev", "120013\n");
        write("class/input/event3/device/capabilities/key", "10070000\n");
        assert!(has_physical_keyboard(sys));
    }
}
