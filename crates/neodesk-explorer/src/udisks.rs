// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! udisks2 on the system bus (PROP-04, OPS-38): a drive's label and its format. Every call lets polkit ask for the
//! password (`ALLOW_INTERACTIVE_AUTHORIZATION`); nothing runs as root in this process, and what polkit refuses comes
//! back as udisks2's own message.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::format::{
    self, BLOCK_INTERFACE, Choices, FILESYSTEM_INTERFACE, FORMAT_METHOD, MANAGER_INTERFACE, MANAGER_PATH, UDISKS_NAME,
};

/// A format writes the whole drive when it is not quick: it takes as long as it takes (`G_MAXINT`: no timeout).
const NO_TIMEOUT: i32 = i32::MAX;
/// The other calls answer at once, or once polkit has had its answer: D-Bus' own default.
const DEFAULT_TIMEOUT: i32 = -1;
const NOT_MOUNTED: &str = "org.freedesktop.UDisks2.Error.NotMounted";

/// A failure, in udisks2's or D-Bus' words (the remote error's name taken off).
fn message(mut error: glib::Error) -> String {
    gio::DBusError::strip_remote_error(&mut error);
    error.message().to_owned()
}

async fn call(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    arguments: &glib::Variant,
    timeout: i32,
) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(UDISKS_NAME),
        path,
        interface,
        method,
        Some(arguments),
        None,
        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
        timeout,
    )
    .await
}

/// udisks2's object for the block device at `device`.
async fn object_of(bus: &gio::DBusConnection, device: &Path) -> Result<String, String> {
    let found = call(
        bus,
        MANAGER_PATH,
        MANAGER_INTERFACE,
        "ResolveDevice",
        &format::resolve_arguments(device),
        DEFAULT_TIMEOUT,
    )
    .await
    .map_err(message)?;
    let (objects,): (Vec<glib::variant::ObjectPath>,) =
        found.get().ok_or_else(|| "udisks2 answered ResolveDevice with something else".to_owned())?;
    objects
        .first()
        .map(|path| path.as_str().to_owned())
        .ok_or_else(|| format!("udisks2 does not know {}", device.display()))
}

async fn system_bus() -> Result<gio::DBusConnection, String> {
    gio::bus_get_future(gio::BusType::System).await.map_err(message)
}

/// Give the filesystem on `device` the label `label` (`Filesystem.SetLabel`).
///
/// # Errors
/// The system bus or udisks2 is not there, polkit refused, or the filesystem took no such label.
pub async fn set_label(device: PathBuf, label: String, home: PathBuf) -> Result<(), String> {
    beside_the_system(&device, &home, crate::strings::LABEL_SYSTEM_DISK)?;
    let bus = system_bus().await?;
    let object = object_of(&bus, &device).await?;
    let no_options: std::collections::BTreeMap<String, glib::Variant> = std::collections::BTreeMap::new();
    call(&bus, &object, FILESYSTEM_INTERFACE, "SetLabel", &(label, no_options).to_variant(), DEFAULT_TIMEOUT)
        .await
        .map(|_| ())
        .map_err(message)
}

/// Nothing is asked of udisks2 for a device on the disk the running system is on (`refused` says so), nor for one
/// that cannot be read as a device (nothing is known of its disk): the owner's rule (2026-11-30), kept here, where
/// every change to a drive goes, whatever the page did before.
fn beside_the_system(device: &Path, home: &Path, refused: &str) -> Result<(), String> {
    match neodesk_explorer_core::drives::on_system_disk(device, home) {
        Ok(false) => Ok(()),
        Ok(true) => Err(refused.to_owned()),
        Err(why) => Err(format!("{}: {why}", device.display())),
    }
}

/// What a format came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Formatted {
    /// It was formatted.
    Done,
    /// The file system needs a program that is not installed (its name).
    Needs(String),
    /// It failed (why).
    Failed(String),
}

/// Format `device` as `choices` say: the file system's program checked (`Manager.CanFormat`), the filesystem
/// unmounted (`Filesystem.Unmount`; one that is not mounted is fine), then `Block.Format`.
pub async fn format(device: PathBuf, choices: Choices, home: PathBuf) -> Formatted {
    if let Err(why) = beside_the_system(&device, &home, crate::strings::FORMAT_SYSTEM_DISK) {
        return Formatted::Failed(why);
    }
    match format_steps(&device, &choices).await {
        Ok(None) => Formatted::Done,
        Ok(Some(program)) => Formatted::Needs(program),
        Err(why) => Formatted::Failed(why),
    }
}

async fn format_steps(device: &Path, choices: &Choices) -> Result<Option<String>, String> {
    let bus = system_bus().await?;
    let kind = choices.file_system.udisks_type();
    let can = call(&bus, MANAGER_PATH, MANAGER_INTERFACE, "CanFormat", &(kind,).to_variant(), DEFAULT_TIMEOUT)
        .await
        .map_err(message)?;
    let ((available, program),): ((bool, String),) =
        can.get().ok_or_else(|| "udisks2 answered CanFormat with something else".to_owned())?;
    if !available {
        return Ok(Some(program));
    }
    let object = object_of(&bus, device).await?;
    let no_options: std::collections::BTreeMap<String, glib::Variant> = std::collections::BTreeMap::new();
    if let Err(error) =
        call(&bus, &object, FILESYSTEM_INTERFACE, "Unmount", &(no_options,).to_variant(), DEFAULT_TIMEOUT).await
        && gio::DBusError::remote_error(&error).as_deref() != Some(NOT_MOUNTED)
        && !error.matches(gio::DBusError::UnknownMethod)
        && !error.matches(gio::DBusError::UnknownInterface)
    {
        return Err(message(error)); // a filesystem in use stays as it is (no filesystem at all: nothing to unmount)
    }
    let arguments = format::format_arguments(choices, format::sector_size(device));
    call(&bus, &object, BLOCK_INTERFACE, FORMAT_METHOD, &arguments, NO_TIMEOUT).await.map_err(message)?;
    Ok(None)
}

/// Mount a disk image (`.iso`, `.img`, `.udf`, `.dmg`, `.raw`) read-only via `UDisks2` loop device and return its
/// mounted filesystem path. Reuses an already-attached loop device if the same image is already mounted.
///
/// # Errors
/// Returns a user-facing error message if the image cannot be attached or contains no mountable filesystem.
pub async fn mount_disk_image(image_path: PathBuf) -> Result<PathBuf, String> {
    gio::spawn_blocking(move || mount_disk_image_blocking(&image_path))
        .await
        .map_err(|err| format!("disk image mount worker failed: {err:?}"))?
}

fn mount_disk_image_blocking(image_path: &Path) -> Result<PathBuf, String> {
    let canon =
        std::fs::canonicalize(image_path).map_err(|err| format!("Cannot read {}: {err}", image_path.display()))?;
    if !canon.is_file() {
        return Err(format!("{} is not a regular disk image file.", canon.display()));
    }

    // 1. Reuse existing loop device if already attached; otherwise attach read-only via UDisks2.
    let (loop_dev, newly_attached) = if let Some(existing) = neodesk_core::drives::find_loop_backing_image(&canon) {
        (existing, false)
    } else {
        let out = std::process::Command::new("/usr/bin/udisksctl")
            .args(["loop-setup", "--no-user-interaction", "-r", "-f"])
            .arg(&canon)
            .output()
            .map_err(|err| format!("Could not run udisksctl: {err}"))?;
        if !out.status.success() {
            let err_text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(if err_text.is_empty() {
                format!("Could not attach disk image {}", canon.display())
            } else {
                err_text
            });
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let dev = parse_loop_dev_from_output(&stdout)
            .or_else(|| neodesk_core::drives::find_loop_backing_image(&canon))
            .ok_or_else(|| format!("Attached image but could not determine loop device: {stdout}"))?;
        // Give udev a moment to probe filesystems & partition tables on the new loop device.
        let _ = std::process::Command::new("/usr/bin/udevadm").args(["settle", "--timeout=3"]).status();
        (dev, true)
    };

    // 2. Discover candidate mount targets: child partitions (/dev/loopNp1, ...) first, then the base loop device.
    let candidates = loop_mount_candidates(&loop_dev);
    // Check if any candidate is already mounted (e.g. reused loop or automounted by DriveManager).
    for cand in &candidates {
        if let Some(mp) = find_mount_point_for_dev(cand) {
            sync_drive_letters_best_effort();
            return Ok(mp);
        }
    }

    // 3. Mount the first mountable candidate via UDisks2.
    let mut last_err = String::new();
    for cand in &candidates {
        // Skip hidden/ESP/swap partitions inside multi-partition raw images when other candidates exist.
        if candidates.len() > 1 && is_loop_partition_hidden(cand) {
            continue;
        }
        let out = std::process::Command::new("/usr/bin/udisksctl")
            .args(["mount", "--no-user-interaction", "-o", "ro", "-b"])
            .arg(cand)
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let stdout = String::from_utf8_lossy(&o.stdout);
                let mp = parse_mount_point_from_output(&stdout)
                    .or_else(|| find_mount_point_for_dev(cand))
                    .ok_or_else(|| format!("Mounted {} but could not locate mount folder", cand.display()))?;
                sync_drive_letters_best_effort();
                return Ok(mp);
            }
            Ok(o) => {
                // Race condition: DriveManager may have automounted the loop volume while udisksctl ran.
                if let Some(mp) = find_mount_point_for_dev(cand) {
                    sync_drive_letters_best_effort();
                    return Ok(mp);
                }
                let stderr = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                if !stderr.is_empty() {
                    last_err = stderr;
                }
            }
            Err(err) => last_err = err.to_string(),
        }
    }

    // Wait briefly in case resident DriveManager just finished automounting the loop device.
    std::thread::sleep(std::time::Duration::from_millis(250));
    for cand in &candidates {
        if let Some(mp) = find_mount_point_for_dev(cand) {
            sync_drive_letters_best_effort();
            return Ok(mp);
        }
    }

    // Clean up newly attached loop if nothing could be mounted so we never leak dangling loop devices.
    if newly_attached {
        let _ = std::process::Command::new("/usr/bin/udisksctl")
            .args(["loop-delete", "--no-user-interaction", "-b"])
            .arg(&loop_dev)
            .status();
    }
    Err(if last_err.is_empty() {
        format!("{} does not contain a recognized mountable filesystem.", canon.display())
    } else {
        last_err
    })
}

/// Unmount and detach a loop-backed disk image (`/dev/loopN` or `/dev/loopNp1`) cleanly.
///
/// # Errors
/// Returns a user-facing error if the virtual drive is busy and cannot be detached.
pub async fn eject_loop_device(device: PathBuf) -> Result<(), String> {
    gio::spawn_blocking(move || eject_loop_device_blocking(&device))
        .await
        .map_err(|err| format!("loop eject worker failed: {err:?}"))?
}

fn eject_loop_device_blocking(device: &Path) -> Result<(), String> {
    let base = neodesk_core::drives::base_loop_device(device)
        .ok_or_else(|| format!("{} is not a loop device", device.display()))?;
    for cand in loop_mount_candidates(&base) {
        if find_mount_point_for_dev(&cand).is_some() {
            let out = std::process::Command::new("/usr/bin/udisksctl")
                .args(["unmount", "--no-user-interaction", "-b"])
                .arg(&cand)
                .output()
                .map_err(|err| format!("Could not run udisksctl unmount: {err}"))?;
            if !out.status.success() && find_mount_point_for_dev(&cand).is_some() {
                let err_text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                return Err(if err_text.is_empty() {
                    format!("Could not unmount {} (drive may be in use).", cand.display())
                } else {
                    err_text
                });
            }
        }
    }
    let out = std::process::Command::new("/usr/bin/udisksctl")
        .args(["loop-delete", "--no-user-interaction", "-b"])
        .arg(&base)
        .output()
        .map_err(|err| format!("Could not run udisksctl loop-delete: {err}"))?;
    if !out.status.success() && base.exists() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if !stderr.is_empty() && !stderr.contains("No such device") {
            return Err(stderr);
        }
    }
    sync_drive_letters_best_effort();
    Ok(())
}

fn parse_loop_dev_from_output(stdout: &str) -> Option<PathBuf> {
    stdout.split_whitespace().find_map(|tok| {
        let cleaned = tok.trim_matches(|c: char| matches!(c, '.' | ',' | '\'' | '"' | '(' | ')'));
        cleaned.starts_with("/dev/loop").then(|| PathBuf::from(cleaned))
    })
}

fn parse_mount_point_from_output(stdout: &str) -> Option<PathBuf> {
    let (_, after) = stdout.split_once(" at ")?;
    let trimmed = after.trim().trim_end_matches('.');
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn loop_mount_candidates(base_loop: &Path) -> Vec<PathBuf> {
    let mut parts = Vec::new();
    if let Some(base_name) = base_loop.file_name().and_then(|n| n.to_str()) {
        let sys_dir = Path::new("/sys/block").join(base_name);
        let prefix = format!("{base_name}p");
        if let Ok(entries) = std::fs::read_dir(sys_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if let Some(s) = name.to_str()
                    && s.starts_with(&prefix)
                {
                    let dev = Path::new("/dev").join(s);
                    if dev.exists() {
                        parts.push(dev);
                    }
                }
            }
        }
    }
    parts.sort();
    parts.push(base_loop.to_path_buf());
    parts
}

fn find_mount_point_for_dev(dev: &Path) -> Option<PathBuf> {
    let out = std::process::Command::new("/usr/bin/findmnt").args(["-rn", "-o", "TARGET"]).arg(dev).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().next().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn is_loop_partition_hidden(dev: &Path) -> bool {
    let Ok(out) = std::process::Command::new("/usr/bin/udevadm").args(["info", "--query=property"]).arg(dev).output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut fstype = None;
    let mut part_type = None;
    let mut label = None;
    let mut ignore = false;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k {
                "ID_FS_TYPE" => fstype = Some(v),
                "ID_PART_ENTRY_TYPE" => part_type = Some(v),
                "ID_FS_LABEL" => label = Some(v),
                "UDISKS_IGNORE" => ignore = v == "1" || v.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    neodesk_core::drives::is_hidden_partition(fstype, part_type, label, None, ignore)
}

fn sync_drive_letters_best_effort() {
    let _ = std::process::Command::new("neodesk").args(["drives", "sync"]).status();
}
