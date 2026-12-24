// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged hardware management actions for **NeoDesk Device Manager** (`H237`):
//! - `device-rescan`: triggers PCI bus rescan and `udevadm trigger --action=change`.
//! - `device-set-enabled <pci|usb> <sysfs_id> <enable|disable>`: safely enables/disables non-critical
//!   USB devices (`authorized`) or PCI drivers (`unbind`/`drivers_probe`), refusing critical system
//!   hardware (display GPUs, storage controllers, USB root hubs, host bridges).
//! - `device-reload-driver <module>`: validates kernel module name, refuses essential root/display
//!   modules, and cleanly runs `modprobe -r` + `modprobe`.

use std::fs;
use std::path::Path;

use crate::{EXIT_OK, Environment, HelperError};

const UDEVADM: &str = "/usr/bin/udevadm";
const MODPROBE: &str = "/usr/bin/modprobe";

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
    "nvidia_drm",
    "nouveau",
    "xhci_pci",
    "xhci_hcd",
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
    let class_code = u32::from_str_radix(clean, 16).unwrap_or(0);
    let base = (class_code >> 16) & 0xff;
    // Protect storage (0x01), display GPUs (0x03), memory (0x05), host/PCI bridges (0x06), system base (0x08).
    matches!(base, 0x01 | 0x03 | 0x05 | 0x06 | 0x08)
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
            if let Ok(class_txt) = fs::read_to_string(dev_dir.join("class"))
                && is_protected_pci_class(&class_txt)
            {
                return Err(HelperError::Refused(format!(
                    "PCI device '{sysfs_id}' is a critical display, storage, or bridge device"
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
    if PROTECTED_MODULES.contains(&module) {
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
}
