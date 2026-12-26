// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged hardware management actions for **NeoDesk Device Manager** (`H237`):
//! - `device-rescan`: triggers PCI bus rescan and `udevadm trigger --action=change`.
//! - `device-set-enabled <pci|usb> <sysfs_id> <enable|disable>`: safely enables/disables non-critical
//!   USB devices (`authorized`) or PCI drivers (`unbind`/`drivers_probe`), refusing critical system
//!   hardware (display GPUs, storage controllers, USB root hubs, host bridges).
//! - `device-reload-driver <module>`: validates kernel module name, refuses essential root/display
//!   modules, and cleanly runs `modprobe -r` + `modprobe`.

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path};

use crate::{EXIT_OK, Environment, HelperError};

const UDEVADM: &str = "/usr/bin/udevadm";
const MODPROBE: &str = "/usr/bin/modprobe";
/// Upper bound on sysfs HID `report_descriptor` reads (Linux kernel `HID_MAX_DESCRIPTOR_SIZE` is 4096 B).
const MAX_HID_DESCRIPTOR_BYTES: usize = 65_536;
const MAX_HID_GLOBAL_STACK: usize = 32;
const MAX_HID_LOCAL_USAGES: usize = 1024;
/// Kernel HID drivers whose receiver-level vendor `hidraw` multiplexes raw keyboard traffic from paired devices.
const PROTECTED_HID_RECEIVER_DRIVERS: &[&str] = &["logitech-djreceiver"];

const PROTECTED_MODULES: &[&str] = &[
    "nvme",
    "nvme_core",
    "ahci",
    "sd_mod",
    "ext4",
    "btrfs",
    "dm_mod",
    "i915",
    "xe",
    "amdgpu",
    "nvidia",
    "nvidia_modeset",
    "nvidia_uvm",
    "nvidia_drm",
    "nouveau",
    "xhci_pci",
    "xhci_hcd",
    "ehci_pci",
    "ohci_pci",
    "uhci_hcd",
    "usb_storage",
    "uas",
    "usbhid",
    "hid_generic",
    "atkbd",
    "pcieport",
];

fn valid_pci_address(id: &str) -> bool {
    let bytes = id.as_bytes();
    // Canonical `DDDD:BB:DD.F` (12 chars, e.g. `0000:00:14.3`).
    bytes.len() == 12
        && bytes[4] == b':'
        && bytes[7] == b':'
        && bytes[10] == b'.'
        && bytes.iter().enumerate().all(|(i, &b)| matches!(i, 4 | 7 | 10) || b.is_ascii_hexdigit())
}

fn valid_usb_sysfs_id(id: &str) -> bool {
    // Reject root hubs (`usb1`) and path traversal; allow bus-port paths like `1-2`, `1-2.4`.
    !id.is_empty()
        && id.len() <= 32
        && !id.starts_with("usb")
        && !id.contains("..")
        && id.contains('-')
        && id.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.'))
}

fn valid_module_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn is_protected_pci_class(class_hex: &str) -> bool {
    let clean = class_hex.trim().trim_start_matches("0x").trim_start_matches("0X");
    let Ok(class_code) = u32::from_str_radix(clean, 16) else {
        return true; // fail closed on unreadable/malformed PCI class (`M12`)
    };
    let base = (class_code >> 16) & 0xff;
    let sub = (class_code >> 8) & 0xff;
    // Protect storage (0x01), display GPUs (0x03), memory (0x05), host/PCI bridges (0x06),
    // system base (0x08), and USB host controllers (0x0c03) so root disk/input cannot be severed (`M12`).
    matches!(base, 0x01 | 0x03 | 0x05 | 0x06 | 0x08) || (base == 0x0c && sub == 0x03)
}

/// Trigger a live PCI/udev hardware rescan (`Scan for hardware changes`).
pub(crate) fn device_rescan(env: &mut Environment<'_>) -> Result<u8, HelperError> {
    let pci_rescan = Path::new("/sys/bus/pci/rescan");
    if pci_rescan.exists() {
        let _ = fs::write(pci_rescan, b"1\n");
    }
    let code = (env.run)(&[UDEVADM, "trigger", "--action=change"]);
    if code != 0 {
        return Err(HelperError::Failed(format!("udevadm trigger exited with status {code}")));
    }
    let _ = (env.run)(&[UDEVADM, "settle", "--timeout=5"]);
    Ok(EXIT_OK)
}

/// Safely enable or disable a non-critical `usb` or `pci` hardware device.
pub(crate) fn device_set_enabled(bus: &str, sysfs_id: &str, state: &str, sys_root: &Path) -> Result<u8, HelperError> {
    let enable = match state {
        "enable" => true,
        "disable" => false,
        _ => return Err(HelperError::Refused(format!("invalid device state '{state}' (expected enable|disable)"))),
    };
    match bus {
        "usb" => {
            if !valid_usb_sysfs_id(sysfs_id) {
                return Err(HelperError::Refused(format!("invalid USB device identifier '{sysfs_id}'")));
            }
            let auth_path = sys_root.join("bus/usb/devices").join(sysfs_id).join("authorized");
            if !auth_path.exists() {
                return Err(HelperError::Failed(format!(
                    "USB device '{sysfs_id}' does not expose authorization control"
                )));
            }
            fs::write(&auth_path, if enable { b"1\n" } else { b"0\n" })
                .map_err(|err| HelperError::Failed(format!("could not update {}: {err}", auth_path.display())))?;
            Ok(EXIT_OK)
        }
        "pci" => {
            if !valid_pci_address(sysfs_id) {
                return Err(HelperError::Refused(format!("invalid PCI address '{sysfs_id}'")));
            }
            let dev_dir = sys_root.join("bus/pci/devices").join(sysfs_id);
            if !dev_dir.exists() {
                return Err(HelperError::Failed(format!("PCI device '{sysfs_id}' not found")));
            }
            let class_txt = fs::read_to_string(dev_dir.join("class")).map_err(|err| {
                HelperError::Refused(format!("cannot read PCI class for '{sysfs_id}' (failing closed): {err}"))
            })?;
            if is_protected_pci_class(&class_txt) {
                return Err(HelperError::Refused(format!(
                    "PCI device '{sysfs_id}' is a critical display, storage, USB controller, or bridge device"
                )));
            }
            if enable {
                let probe = sys_root.join("bus/pci/drivers_probe");
                fs::write(&probe, format!("{sysfs_id}\n"))
                    .map_err(|err| HelperError::Failed(format!("drivers_probe failed for '{sysfs_id}': {err}")))?;
            } else {
                let unbind = dev_dir.join("driver/unbind");
                if !unbind.exists() {
                    return Ok(EXIT_OK);
                }
                fs::write(&unbind, format!("{sysfs_id}\n"))
                    .map_err(|err| HelperError::Failed(format!("unbind failed for '{sysfs_id}': {err}")))?;
            }
            Ok(EXIT_OK)
        }
        _ => Err(HelperError::Refused(format!("unsupported device bus '{bus}' (expected pci|usb)"))),
    }
}

/// Safely unload and reload a non-essential kernel driver module.
pub(crate) fn device_reload_driver(module: &str, env: &mut Environment<'_>) -> Result<u8, HelperError> {
    if !valid_module_name(module) {
        return Err(HelperError::Refused(format!("invalid kernel module name '{module}'")));
    }
    // Normalize `-` to `_` since Linux modprobe treats them identically (`L6`).
    let normalized = module.replace('-', "_");
    if PROTECTED_MODULES.contains(&normalized.as_str()) {
        return Err(HelperError::Refused(format!("module '{module}' is protected to keep the OS session alive")));
    }
    let rm = (env.run)(&[MODPROBE, "-r", "--", module]);
    if rm != 0 {
        return Err(HelperError::Failed(format!("modprobe -r {module} exited with status {rm} (module may be busy)")));
    }
    let ins = (env.run)(&[MODPROBE, "--", module]);
    if ins != 0 {
        return Err(HelperError::Failed(format!("modprobe {module} exited with status {ins}")));
    }
    Ok(EXIT_OK)
}

fn hid_main_item_is_keyboard(
    tag: u8,
    val: u32,
    usage_page: u32,
    local_usages: &[(u32, u32)],
    local_usage_min: Option<(u32, u32)>,
    local_usage_max: Option<(u32, u32)>,
) -> bool {
    match tag {
        // Collection: Generic Desktop (0x01) Keyboard (0x06) or Keypad (0x07).
        0xA => {
            local_usages.iter().any(|&(p, u)| p == 0x01 && matches!(u, 0x06 | 0x07))
                || matches!(
                    (local_usage_min, local_usage_max),
                    (Some((0x01, min_u)), Some((0x01, max_u))) if min_u <= 0x07 && max_u >= 0x06
                )
        }
        // Input (bit 0 == 0 means Data, not Constant padding) on Keyboard/Keypad page (0x07).
        0x8 if (val & 0x01) == 0 => {
            usage_page == 0x07
                || local_usages.iter().any(|&(p, _)| p == 0x07)
                || local_usage_min.is_some_and(|(p, _)| p == 0x07)
                || local_usage_max.is_some_and(|(p, _)| p == 0x07)
        }
        _ => false,
    }
}

/// Inspect a raw USB HID 1.11 report descriptor and return `true` if it exposes any Keyboard or
/// Keypad collection (`Usage Page 0x01`, `Usage 0x06`/`0x07`) or any Keyboard/Keypad data Input
/// item (`Usage Page 0x07`), failing closed (`true`) on empty, truncated, or malformed input.
pub(crate) fn hid_descriptor_has_keyboard(desc: &[u8]) -> bool {
    if desc.is_empty() || desc.len() > MAX_HID_DESCRIPTOR_BYTES {
        return true;
    }

    let mut i = 0usize;
    let mut usage_page = 0u32;
    let mut global_stack: Vec<u32> = Vec::new();
    let mut local_usages: Vec<(u32, u32)> = Vec::new();
    let mut local_usage_min: Option<(u32, u32)> = None;
    let mut local_usage_max: Option<(u32, u32)> = None;

    while i < desc.len() {
        let prefix = desc[i];
        i += 1;

        // Long item (USB HID 1.11 §6.2.2.3): 0xFE, bDataSize, bLongItemTag, data...
        if prefix == 0xFE {
            if i + 2 > desc.len() {
                return true;
            }
            let data_size = usize::from(desc[i]);
            let Some(next) = i.checked_add(2).and_then(|n| n.checked_add(data_size)) else {
                return true;
            };
            if next > desc.len() {
                return true;
            }
            i = next;
            continue;
        }

        // Short item (USB HID 1.11 §6.2.2.2): size in bits 0..1 (3 => 4 bytes), type in 2..3, tag in 4..7.
        let size = match prefix & 0x03 {
            0 => 0usize,
            1 => 1usize,
            2 => 2usize,
            _ => 4usize,
        };
        let item_type = (prefix >> 2) & 0x03;
        let tag = (prefix >> 4) & 0x0F;

        if i + size > desc.len() {
            return true;
        }
        let mut val = 0u32;
        for shift in 0..size {
            val |= u32::from(desc[i + shift]) << (shift * 8);
        }
        i += size;

        match item_type {
            // Global items
            1 => match tag {
                0x0 => usage_page = val,
                0xA => {
                    if global_stack.len() >= MAX_HID_GLOBAL_STACK {
                        return true;
                    }
                    global_stack.push(usage_page);
                }
                0xB => {
                    let Some(prev) = global_stack.pop() else {
                        return true;
                    };
                    usage_page = prev;
                }
                _ => {}
            },
            // Local items
            2 => {
                let pair = if size == 4 { (val >> 16, val & 0xFFFF) } else { (usage_page, val) };
                match tag {
                    0x0 => {
                        if local_usages.len() >= MAX_HID_LOCAL_USAGES {
                            return true;
                        }
                        local_usages.push(pair);
                    }
                    0x1 => local_usage_min = Some(pair),
                    0x2 => local_usage_max = Some(pair),
                    _ => {}
                }
            }
            // Main items (USB HID 1.11 §6.2.2.8: Local items reset after every Main item).
            0 => {
                if hid_main_item_is_keyboard(tag, val, usage_page, &local_usages, local_usage_min, local_usage_max) {
                    return true;
                }
                local_usages.clear();
                local_usage_min = None;
                local_usage_max = None;
            }
            // Reserved item type -> fail closed.
            _ => return true,
        }
    }

    false
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    let limit = u64::try_from(max_bytes).ok()?.saturating_add(1);
    file.take(limit).read_to_end(&mut buf).ok()?;
    if buf.is_empty() || buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

fn usb_interface_is_hid_keyboard(iface_dir: &Path) -> bool {
    let class = fs::read_to_string(iface_dir.join("bInterfaceClass")).ok();
    let proto = fs::read_to_string(iface_dir.join("bInterfaceProtocol")).ok();
    matches!((class.as_deref().map(str::trim), proto.as_deref().map(str::trim)), (Some("03"), Some("01")))
}

fn is_protected_hid_device_dir(hid_dir: &Path, canon_sys_root: &Path) -> bool {
    let Ok(canon_hid) = fs::canonicalize(hid_dir) else {
        return true;
    };
    if !canon_hid.starts_with(canon_sys_root) {
        return true;
    }
    if let Ok(driver_target) = fs::read_link(canon_hid.join("driver"))
        && let Some(driver_name) = driver_target.file_name().and_then(|n| n.to_str())
        && PROTECTED_HID_RECEIVER_DRIVERS.contains(&driver_name)
    {
        return true;
    }
    if let Some(parent_iface) = canon_hid.parent()
        && usb_interface_is_hid_keyboard(parent_iface)
    {
        return true;
    }
    let rd_path = canon_hid.join("report_descriptor");
    let Ok(canon_rd) = fs::canonicalize(&rd_path) else {
        return true;
    };
    if !canon_rd.starts_with(canon_sys_root) {
        return true;
    }
    let Some(bytes) = read_bounded_file(&canon_rd, MAX_HID_DESCRIPTOR_BYTES) else {
        return true;
    };
    hid_descriptor_has_keyboard(&bytes)
}

/// Classify a sysfs `hidraw*` or `hiddev*` path across all buses (USB, Bluetooth/BLE, wireless
/// receivers, uhid, I2C-HID) directly from kernel HID report descriptors and driver bindings.
/// Returns `true` if the device exposes keyboard input (or cannot be verified safely; fail-closed).
pub(crate) fn classify_hid_sysfs(syspath: &Path, sys_root: &Path) -> bool {
    if syspath.components().any(|c| matches!(c, Component::ParentDir)) {
        return true;
    }
    let Ok(canon_root) = fs::canonicalize(sys_root) else {
        return true;
    };
    let Ok(canon_path) = fs::canonicalize(syspath) else {
        return true;
    };
    if !canon_path.starts_with(&canon_root) || !canon_path.is_dir() {
        return true;
    }
    let Ok(dev_dir) = fs::canonicalize(canon_path.join("device")) else {
        return true;
    };
    if !dev_dir.starts_with(&canon_root) || !dev_dir.is_dir() {
        return true;
    }

    // Case 1 (`hidraw*`): `device` points directly to the HID bus device containing `report_descriptor`.
    if dev_dir.join("report_descriptor").is_file() {
        return is_protected_hid_device_dir(&dev_dir, &canon_root);
    }

    // Case 2 (`hiddev*`): `device` points to the USB interface directory (`*:1.N`) containing child
    // HID bus directories (`0003:VVVV:PPPP.NNNN/report_descriptor`). Protect if the interface itself
    // declares HID keyboard protocol or ANY child HID descriptor exposes a keyboard.
    if usb_interface_is_hid_keyboard(&dev_dir) {
        return true;
    }
    let Ok(entries) = fs::read_dir(&dev_dir) else {
        return true;
    };
    let mut found_hid_child = false;
    for entry in entries.flatten() {
        let child = entry.path();
        if child.is_dir() && child.join("report_descriptor").is_file() {
            found_hid_child = true;
            if is_protected_hid_device_dir(&child, &canon_root) {
                return true;
            }
        }
    }
    !found_hid_child
}

/// Read-only `udev` `IMPORT{program}` action: emits `NEODESK_HID_KEYBOARD=0` only when the target
/// sysfs `hidraw`/`hiddev` node is verified to contain no keyboard/keypad HID descriptor or
/// keyboard-multiplexing receiver driver; otherwise emits `NEODESK_HID_KEYBOARD=1`.
pub(crate) fn hid_classify(syspath: &str, sys_root: &Path) -> u8 {
    let is_keyboard = classify_hid_sysfs(Path::new(syspath), sys_root);
    let value = u8::from(is_keyboard);
    let _ = writeln!(std::io::stdout(), "NEODESK_HID_KEYBOARD={value}");
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_usb_pci_and_module_arguments_and_protects_critical_hardware() {
        let td = tempfile::tempdir().expect("tempdir");
        let sys = td.path();

        // Reject traversal, root hubs, bad states
        assert!(matches!(device_set_enabled("usb", "../etc", "disable", sys), Err(HelperError::Refused(_))));
        assert!(matches!(device_set_enabled("usb", "usb1", "disable", sys), Err(HelperError::Refused(_))));
        assert!(matches!(device_set_enabled("pci", "not-a-pci", "disable", sys), Err(HelperError::Refused(_))));
        assert!(matches!(device_set_enabled("scsi", "0:0:0:0", "disable", sys), Err(HelperError::Refused(_))));

        // Protected PCI GPU class (0x030000) is refused
        let gpu = sys.join("bus/pci/devices/0000:00:02.0");
        fs::create_dir_all(&gpu).expect("gpu");
        fs::write(gpu.join("class"), "0x030000\n").expect("class");
        assert!(matches!(device_set_enabled("pci", "0000:00:02.0", "disable", sys), Err(HelperError::Refused(_))));

        // Valid USB device toggles authorized cleanly 1 -> 0 -> 1
        let usb = sys.join("bus/usb/devices/1-2");
        fs::create_dir_all(&usb).expect("usb");
        fs::write(usb.join("authorized"), "1\n").expect("auth");
        assert_eq!(device_set_enabled("usb", "1-2", "disable", sys).expect("disable"), EXIT_OK);
        assert_eq!(fs::read_to_string(usb.join("authorized")).expect("read"), "0\n");
        assert_eq!(device_set_enabled("usb", "1-2", "enable", sys).expect("enable"), EXIT_OK);
        assert_eq!(fs::read_to_string(usb.join("authorized")).expect("read"), "1\n");

        // Protected modules refused
        assert!(valid_module_name("uvcvideo"));
        assert!(!valid_module_name("-rf"));
        assert!(PROTECTED_MODULES.contains(&"nvme"));
        assert!(PROTECTED_MODULES.contains(&"i915"));
    }

    #[test]
    fn hid_descriptor_parser_blocks_all_keyboard_variants_and_allows_non_keyboard_hid() {
        // Standard USB/Bluetooth boot keyboard: Usage Page (Generic Desktop 0x01), Usage (Keyboard 0x06),
        // Collection (Application), Usage Page (Keyboard/Keypad 0x07), Input (Data, Array).
        let boot_kbd: &[u8] = &[0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x81, 0x00, 0xC0];
        assert!(hid_descriptor_has_keyboard(boot_kbd));

        // NKRO keyboard on non-boot vendor collection smuggling Keyboard/Keypad (0x07) Data Input.
        let nkro_vendor: &[u8] =
            &[0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x05, 0x07, 0x19, 0x00, 0x29, 0xFF, 0x81, 0x02, 0xC0];
        assert!(hid_descriptor_has_keyboard(nkro_vendor));

        // Keypad collection via Global Push/Pop + Usage Minimum/Maximum (0x06..=0x07).
        let keypad_push_pop: &[u8] = &[0x05, 0x01, 0xA4, 0x05, 0x09, 0xB4, 0x19, 0x06, 0x29, 0x07, 0xA1, 0x01, 0xC0];
        assert!(hid_descriptor_has_keyboard(keypad_push_pop));

        // Extended 32-bit Usage (0x0001_0006) without setting Global Usage Page.
        let extended_kbd: &[u8] = &[0x0B, 0x06, 0x00, 0x01, 0x00, 0xA1, 0x01, 0xC0];
        assert!(hid_descriptor_has_keyboard(extended_kbd));

        // Empty or truncated descriptors fail closed.
        assert!(hid_descriptor_has_keyboard(&[]));
        assert!(hid_descriptor_has_keyboard(&[0x05]));
        assert!(hid_descriptor_has_keyboard(&[0xFE, 0x10, 0x01, 0x00]));
        assert!(hid_descriptor_has_keyboard(&[0xB4])); // stack underflow

        // Pure mouse + vendor RGB (0xFF00) is allowed.
        let mouse_rgb: &[u8] = &[
            0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x05, 0x09, 0x81, 0x02, 0xC0, 0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01,
            0xB1, 0x02, 0xC0,
        ];
        assert!(!hid_descriptor_has_keyboard(mouse_rgb));

        // VIA/VIAL raw HID (0xFF60:0x61), Consumer Control (0x0C), Telephony (0x0B), Gamepad (0x01:0x05).
        let vial_raw: &[u8] = &[0x06, 0x60, 0xFF, 0x09, 0x61, 0xA1, 0x01, 0x81, 0x02, 0x91, 0x02, 0xC0];
        let gamepad: &[u8] = &[0x05, 0x01, 0x09, 0x05, 0xA1, 0x01, 0x05, 0x09, 0x81, 0x02, 0xC0];
        let headset: &[u8] = &[0x05, 0x0B, 0x09, 0x05, 0xA1, 0x01, 0x81, 0x02, 0xC0];
        assert!(!hid_descriptor_has_keyboard(vial_raw));
        assert!(!hid_descriptor_has_keyboard(gamepad));
        assert!(!hid_descriptor_has_keyboard(headset));
    }

    #[test]
    fn classify_hid_sysfs_handles_bluetooth_logitech_receiver_hiddev_and_traversal() {
        use std::os::unix::fs::symlink;

        let td = tempfile::tempdir().expect("tempdir");
        let sys = td.path().join("sys");
        let mouse_rd: &[u8] = &[0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x81, 0x02, 0xC0];
        let kbd_rd: &[u8] = &[0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x81, 0x00, 0xC0];
        let vendor_rd: &[u8] = &[0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x81, 0x02, 0xC0];

        // 1. Bluetooth keyboard hidraw (no USB ancestor at all) -> blocked.
        let bt_dev = sys.join("devices/virtual/misc/uhid/0005:046D:B35B.0001");
        let bt_hidraw = bt_dev.join("hidraw/hidraw1");
        fs::create_dir_all(&bt_hidraw).expect("bt");
        fs::write(bt_dev.join("report_descriptor"), kbd_rd).expect("bt rd");
        symlink(&bt_dev, bt_hidraw.join("device")).expect("bt symlink");
        assert!(classify_hid_sysfs(&bt_hidraw, &sys));

        // 2. Logitech Unifying receiver (vendor 0xFF00 descriptor + logitech-djreceiver driver) -> blocked.
        let dj_driver = sys.join("bus/hid/drivers/logitech-djreceiver");
        fs::create_dir_all(&dj_driver).expect("dj driver");
        let dj_dev = sys.join("devices/usb/1-1:1.2/0003:046D:C52B.0002");
        let dj_hidraw = dj_dev.join("hidraw/hidraw2");
        fs::create_dir_all(&dj_hidraw).expect("dj");
        fs::write(dj_dev.join("report_descriptor"), vendor_rd).expect("dj rd");
        symlink(&dj_driver, dj_dev.join("driver")).expect("dj drv link");
        symlink(&dj_dev, dj_hidraw.join("device")).expect("dj symlink");
        assert!(classify_hid_sysfs(&dj_hidraw, &sys));

        // 3. USB mouse/RGB hidraw -> allowed.
        let mouse_iface = sys.join("devices/usb/1-2:1.0");
        let mouse_dev = mouse_iface.join("0003:1532:0084.0003");
        let mouse_hidraw = mouse_dev.join("hidraw/hidraw3");
        fs::create_dir_all(&mouse_hidraw).expect("mouse");
        fs::write(mouse_iface.join("bInterfaceClass"), "03\n").expect("cls");
        fs::write(mouse_iface.join("bInterfaceProtocol"), "02\n").expect("proto");
        fs::write(mouse_dev.join("report_descriptor"), mouse_rd).expect("mouse rd");
        symlink(&mouse_dev, mouse_hidraw.join("device")).expect("mouse symlink");
        assert!(!classify_hid_sysfs(&mouse_hidraw, &sys));

        // 4. hiddev pointing to USB interface with non-keyboard child -> allowed; with keyboard child -> blocked.
        let mouse_hiddev = mouse_iface.join("usbmisc/hiddev0");
        fs::create_dir_all(&mouse_hiddev).expect("hiddev0");
        symlink(&mouse_iface, mouse_hiddev.join("device")).expect("hiddev0 link");
        assert!(!classify_hid_sysfs(&mouse_hiddev, &sys));

        let kbd_iface = sys.join("devices/usb/1-3:1.1");
        let kbd_child = kbd_iface.join("0003:1532:0200.0004");
        let kbd_hiddev = kbd_iface.join("usbmisc/hiddev1");
        fs::create_dir_all(&kbd_child).expect("kbd child");
        fs::create_dir_all(&kbd_hiddev).expect("hiddev1");
        fs::write(kbd_iface.join("bInterfaceClass"), "03\n").expect("cls");
        fs::write(kbd_iface.join("bInterfaceProtocol"), "00\n").expect("proto00 nkro");
        fs::write(kbd_child.join("report_descriptor"), kbd_rd).expect("kbd rd");
        symlink(&kbd_iface, kbd_hiddev.join("device")).expect("hiddev1 link");
        assert!(classify_hid_sysfs(&kbd_hiddev, &sys));

        // 5. Path traversal / outside /sys -> fails closed.
        let outside = td.path().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        assert!(classify_hid_sysfs(&outside, &sys));
        assert!(classify_hid_sysfs(&sys.join("../outside"), &sys));
    }
}
