// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native `UDisks2` removable media monitor, auto-mounter, and safe-eject service.
//!
//! Talks to `org.freedesktop.UDisks2` over the system D-Bus to discover removable USB/SD filesystems,
//! auto-mount newly inserted volumes, and cleanly unmount + power off drives on safe eject.

use std::collections::HashMap;

use glib::variant::Variant;

/// Well-known `UDisks2` D-Bus service name.
pub const UDISKS_BUS: &str = "org.freedesktop.UDisks2";
/// Root `ObjectManager` path.
pub const UDISKS_ROOT: &str = "/org/freedesktop/UDisks2";
const IFACE_OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const IFACE_BLOCK: &str = "org.freedesktop.UDisks2.Block";
const IFACE_FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const IFACE_DRIVE: &str = "org.freedesktop.UDisks2.Drive";

const DBUS_TIMEOUT_MS: i32 = 10_000;

/// A removable filesystem volume exposed by `UDisks2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovableVolume {
    /// `UDisks2` block object path (e.g. `"/org/freedesktop/UDisks2/block_devices/sda1"`).
    pub object_path: String,
    /// Backing `UDisks2` drive object path (e.g. `"/org/freedesktop/UDisks2/drives/SanDisk_Ultra"`).
    pub drive_path: String,
    /// Linux block device path (e.g. `"/dev/sda1"`).
    pub device: String,
    /// Display label (filesystem label, or drive vendor+model fallback).
    pub label: String,
    /// Filesystem type (`vfat`, `exfat`, `ext4`, `ntfs`, ...).
    pub fs_type: String,
    /// Total partition size in bytes.
    pub size_bytes: u64,
    /// Current mount points (empty when unmounted).
    pub mount_points: Vec<String>,
    /// Whether the backing drive supports `Eject` / `PowerOff`.
    pub can_power_off: bool,
}

/// Raw snapshot of one `UDisks2` drive object (used by pure parser and unit tests).
#[derive(Debug, Clone, Default)]
pub struct DriveInfo {
    /// Drive vendor string.
    pub vendor: String,
    /// Drive model string.
    pub model: String,
    /// Whether `UDisks2` marks the drive as removable.
    pub removable: bool,
    /// Connection bus (`"usb"`, `"sdio"`, `"sata"`, `"nvme"`, ...).
    pub connection_bus: String,
    /// Whether `CanPowerOff` is true.
    pub can_power_off: bool,
}

/// Raw snapshot of one `UDisks2` block/filesystem object (used by pure parser and unit tests).
#[derive(Debug, Clone, Default)]
pub struct BlockInfo {
    /// `UDisks2` object path.
    pub object_path: String,
    /// Backing drive object path.
    pub drive_path: String,
    /// Device path (`/dev/sdX1`).
    pub device: String,
    /// Filesystem label.
    pub label: String,
    /// Filesystem type.
    pub fs_type: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Whether `HintSystem` is true (internal OS disk).
    pub hint_system: bool,
    /// Whether `HintIgnore` is true (EFI/recovery/hidden partition).
    pub hint_ignore: bool,
    /// Whether the object implements `org.freedesktop.UDisks2.Filesystem`.
    pub has_filesystem: bool,
    /// Decoded UTF-8 mount point paths.
    pub mount_points: Vec<String>,
}

/// Filter and join `blocks` against `drives` to return user-facing removable USB/SD volumes.
///
/// Strictly skips internal/system disks (`hint_system`), ignored partitions (`hint_ignore`), non-filesystems,
/// and drives that are neither removable nor on a USB/SD bus.
#[must_use]
pub fn filter_removable_volumes<S: std::hash::BuildHasher>(
    blocks: &[BlockInfo],
    drives: &HashMap<String, DriveInfo, S>,
) -> Vec<RemovableVolume> {
    let mut out = Vec::new();
    for blk in blocks {
        if !blk.has_filesystem || blk.hint_system || blk.hint_ignore {
            continue;
        }
        let Some(drive) = drives.get(&blk.drive_path) else {
            continue;
        };
        let is_removable = drive.removable || matches!(drive.connection_bus.as_str(), "usb" | "sdio");
        if !is_removable {
            continue;
        }
        let label = pick_label(&blk.label, &drive.vendor, &drive.model, &blk.device);
        out.push(RemovableVolume {
            object_path: blk.object_path.clone(),
            drive_path: blk.drive_path.clone(),
            device: blk.device.clone(),
            label,
            fs_type: blk.fs_type.clone(),
            size_bytes: blk.size_bytes,
            mount_points: blk.mount_points.clone(),
            can_power_off: drive.can_power_off,
        });
    }
    out.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()).then_with(|| a.device.cmp(&b.device)));
    out
}

/// Decode a `UDisks2` NUL-terminated byte array (`ay`) into a clean UTF-8 string without trailing NULs.
#[must_use]
pub fn decode_nul_bytes(raw: &[u8]) -> String {
    let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
    String::from_utf8_lossy(trimmed).trim().to_owned()
}

/// Format a byte count into a concise human-readable storage size (`"32.0 GB"`, `"512 MB"`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    const TB: f64 = 1_000_000_000_000.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.1} TB", b / TB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn pick_label(fs_label: &str, vendor: &str, model: &str, device: &str) -> String {
    if !fs_label.trim().is_empty() {
        return fs_label.trim().to_owned();
    }
    let combined = format!("{} {}", vendor.trim(), model.trim()).trim().to_owned();
    if !combined.is_empty() {
        return neodesk_core::text::format_device_name(&combined);
    }
    device.rsplit('/').next().unwrap_or("Removable Drive").to_owned()
}

/// Query all currently attached removable volumes from `UDisks2` on `system_bus`.
///
/// # Errors
/// Returns an error if `UDisks2` is unavailable or returns an unexpected D-Bus payload.
pub fn list_removable(system_bus: &gio::DBusConnection) -> Result<Vec<RemovableVolume>, String> {
    let reply = system_bus
        .call_sync(
            Some(UDISKS_BUS),
            UDISKS_ROOT,
            IFACE_OBJECT_MANAGER,
            "GetManagedObjects",
            None,
            None,
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
        .map_err(|err| format!("UDisks2 GetManagedObjects failed: {}", err.message()))?;

    let objects = reply.child_value(0);
    let mut drives = HashMap::new();
    let mut blocks = Vec::new();

    for idx in 0..objects.n_children() {
        let entry = objects.child_value(idx);
        let Some(path) = entry.child_value(0).str().map(str::to_owned) else { continue };
        let ifaces = entry.child_value(1);
        let mut drive_props = None;
        let mut block_props = None;
        let mut fs_props = None;

        for j in 0..ifaces.n_children() {
            let pair = ifaces.child_value(j);
            let iface_val = pair.child_value(0);
            let Some(iface) = iface_val.str() else { continue };
            let props = pair.child_value(1);
            match iface {
                IFACE_DRIVE => drive_props = Some(props),
                IFACE_BLOCK => block_props = Some(props),
                IFACE_FILESYSTEM => fs_props = Some(props),
                _ => {}
            }
        }
        if let Some(props) = drive_props {
            let dict = glib::VariantDict::new(Some(&props));
            drives.insert(
                path.clone(),
                DriveInfo {
                    vendor: dict.lookup::<String>("Vendor").ok().flatten().unwrap_or_default(),
                    model: dict.lookup::<String>("Model").ok().flatten().unwrap_or_default(),
                    removable: dict.lookup::<bool>("Removable").ok().flatten().unwrap_or(false),
                    connection_bus: dict.lookup::<String>("ConnectionBus").ok().flatten().unwrap_or_default(),
                    can_power_off: dict.lookup::<bool>("CanPowerOff").ok().flatten().unwrap_or(false),
                },
            );
        }
        if let Some(props) = block_props {
            let dict = glib::VariantDict::new(Some(&props));
            let drive_path =
                dict.lookup_value("Drive", None).and_then(|v| v.str().map(str::to_owned)).unwrap_or_default();
            let device =
                dict.lookup_value("Device", None).map_or_default(|v| decode_nul_bytes(v.data_as_bytes().as_ref()));
            let mount_points = fs_props.as_ref().map_or_default(extract_mount_points);
            blocks.push(BlockInfo {
                object_path: path,
                drive_path,
                device,
                label: dict.lookup::<String>("IdLabel").ok().flatten().unwrap_or_default(),
                fs_type: dict.lookup::<String>("IdType").ok().flatten().unwrap_or_default(),
                size_bytes: dict.lookup::<u64>("Size").ok().flatten().unwrap_or(0),
                hint_system: dict.lookup::<bool>("HintSystem").ok().flatten().unwrap_or(false),
                hint_ignore: dict.lookup::<bool>("HintIgnore").ok().flatten().unwrap_or(false),
                has_filesystem: fs_props.is_some(),
                mount_points,
            });
        }
    }

    Ok(filter_removable_volumes(&blocks, &drives))
}

fn extract_mount_points(fs_props: &Variant) -> Vec<String> {
    let dict = glib::VariantDict::new(Some(fs_props));
    let Some(list) = dict.lookup_value("MountPoints", None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..list.n_children() {
        let item = list.child_value(i);
        let decoded = decode_nul_bytes(item.data_as_bytes().as_ref());
        if !decoded.is_empty() {
            out.push(decoded);
        }
    }
    out
}

/// Mount `UDisks2` filesystem `object_path` with optional comma-separated mount `options` (e.g. `"force"`, `"ro"`)
/// and return its mount point path.
///
/// # Errors
/// Returns an error if `UDisks2` refuses or fails to mount the filesystem.
pub fn mount_volume_with_options(
    system_bus: &gio::DBusConnection,
    object_path: &str,
    options: Option<&str>,
) -> Result<String, String> {
    let opts = glib::VariantDict::new(None);
    if let Some(opt_str) = options.filter(|s| !s.is_empty()) {
        opts.insert("options", opt_str);
    }
    let params = Variant::tuple_from_iter([opts.end()]);
    let reply = system_bus
        .call_sync(
            Some(UDISKS_BUS),
            object_path,
            IFACE_FILESYSTEM,
            "Mount",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
        .map_err(|err| format!("mount {object_path} failed: {}", err.message()))?;
    reply.child_value(0).str().map(str::to_owned).ok_or_else(|| "UDisks2 Mount returned unexpected reply".to_owned())
}

/// Mount `UDisks2` filesystem `object_path` and return its mount point path.
///
/// # Errors
/// Returns an error if `UDisks2` refuses or fails to mount the filesystem.
pub fn mount_volume(system_bus: &gio::DBusConnection, object_path: &str) -> Result<String, String> {
    mount_volume_with_options(system_bus, object_path, None)
}

/// Build the canonical `UDisks2` block object path for a Linux block device (`/dev/sda1` →
/// `"/org/freedesktop/UDisks2/block_devices/sda1"`).
#[must_use]
pub fn block_object_path(device: &std::path::Path) -> Option<String> {
    let name = device.strip_prefix("/dev").ok()?.to_str()?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    Some(format!("{UDISKS_ROOT}/block_devices/{name}"))
}

/// Unmount `volume` (if mounted) and power off its removable drive (if supported).
///
/// # Errors
/// Returns an error if unmounting fails (e.g. device busy).
pub fn safe_eject(system_bus: &gio::DBusConnection, volume: &RemovableVolume) -> Result<(), String> {
    let opts = glib::VariantDict::new(None);
    let params = Variant::tuple_from_iter([opts.end()]);
    if !volume.mount_points.is_empty() {
        system_bus
            .call_sync(
                Some(UDISKS_BUS),
                &volume.object_path,
                IFACE_FILESYSTEM,
                "Unmount",
                Some(&params),
                None,
                gio::DBusCallFlags::NONE,
                DBUS_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
            .map_err(|err| format!("unmount {} failed: {}", volume.label, err.message()))?;
    }
    if volume.can_power_off && !volume.drive_path.is_empty() {
        let _ = system_bus.call_sync(
            Some(UDISKS_BUS),
            &volume.drive_path,
            IFACE_DRIVE,
            "PowerOff",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_finds_removable_usb_and_skips_internal_system_disks() {
        let drives = HashMap::from([
            (
                "/drive/usb".to_owned(),
                DriveInfo {
                    vendor: "SanDisk".to_owned(),
                    model: "Ultra".to_owned(),
                    removable: true,
                    connection_bus: "usb".to_owned(),
                    can_power_off: true,
                },
            ),
            (
                "/drive/nvme".to_owned(),
                DriveInfo {
                    vendor: "Apple".to_owned(),
                    model: "SSD".to_owned(),
                    removable: false,
                    connection_bus: "pci".to_owned(),
                    can_power_off: false,
                },
            ),
        ]);
        let blocks = vec![
            BlockInfo {
                object_path: "/block/sda1".to_owned(),
                drive_path: "/drive/usb".to_owned(),
                device: "/dev/sda1".to_owned(),
                label: "BACKUP".to_owned(),
                fs_type: "exfat".to_owned(),
                size_bytes: 32_000_000_000,
                hint_system: false,
                hint_ignore: false,
                has_filesystem: true,
                mount_points: vec!["/run/media/randy/BACKUP".to_owned()],
            },
            BlockInfo {
                object_path: "/block/nvme0n1p2".to_owned(),
                drive_path: "/drive/nvme".to_owned(),
                device: "/dev/nvme0n1p2".to_owned(),
                label: "ArchRoot".to_owned(),
                fs_type: "ext4".to_owned(),
                size_bytes: 250_000_000_000,
                hint_system: true,
                hint_ignore: false,
                has_filesystem: true,
                mount_points: vec!["/".to_owned()],
            },
            BlockInfo {
                object_path: "/block/sda2".to_owned(),
                drive_path: "/drive/usb".to_owned(),
                device: "/dev/sda2".to_owned(),
                label: "EFI".to_owned(),
                fs_type: "vfat".to_owned(),
                size_bytes: 100_000_000,
                hint_system: false,
                hint_ignore: true,
                has_filesystem: true,
                mount_points: Vec::new(),
            },
        ];

        let vols = filter_removable_volumes(&blocks, &drives);
        assert_eq!(vols.len(), 1);
        assert_eq!(vols[0].label, "BACKUP");
        assert_eq!(vols[0].device, "/dev/sda1");
        assert!(vols[0].can_power_off);
    }

    #[test]
    fn nul_bytes_and_sizes_format_cleanly() {
        assert_eq!(decode_nul_bytes(b"/run/media/randy/USB\0"), "/run/media/randy/USB");
        assert_eq!(decode_nul_bytes(b"/dev/sda1"), "/dev/sda1");
        assert_eq!(format_size(32_000_000_000), "32.0 GB");
        assert_eq!(format_size(512_000_000), "512 MB");
        assert_eq!(format_size(2_000_000_000_000), "2.0 TB");
        assert_eq!(
            block_object_path(std::path::Path::new("/dev/sda3")).as_deref(),
            Some("/org/freedesktop/UDisks2/block_devices/sda3")
        );
        assert_eq!(block_object_path(std::path::Path::new("/dev/mapper/crypt")), None);
        assert_eq!(block_object_path(std::path::Path::new("/tmp/foo")), None);
    }
}
