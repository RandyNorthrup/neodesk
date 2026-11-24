// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Phase 0 spike: which drives this machine has, what identifies each, and the letters
//! `neodesk_explorer_core::drive_letters` gives them (reports/files-spike-drive-letters.md). Read-only: it reads
//! the mount table, `/dev/disk/by-uuid` and GIO's volume monitor, and keeps its letters in the file named first
//! (a scratch file, never the real state). The owner's UUIDs are replaced by `uuid-1`, `uuid-2` … in the output.
//!
//! ```text
//! spike_drives STATE_FILE OUT
//! ```

use std::collections::BTreeMap;
use std::error::Error;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gio::prelude::*;
use neodesk_explorer_core::drive_letters::{Drive, DriveId, Letters};
use serde_json::{Value, json};

type Outcome = Result<(), Box<dyn Error>>;

const MOUNTINFO: &str = "/proc/self/mountinfo";
const BY_UUID: &str = "/dev/disk/by-uuid";
const MINOR_BITS: u64 = 8; // Linux dev_t: major in bits 8-19 (and above 32), minor in 0-7 (and 20-31)

/// One line of the mount table: device numbers, mount point, filesystem type and source.
struct Mounted {
    device: (u64, u64),
    point: PathBuf,
    kind: String,
    source: String,
}

fn unescape(field: &str) -> String {
    field.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn mount_table() -> Result<Vec<Mounted>, Box<dyn Error>> {
    let mut found = Vec::new();
    for line in std::fs::read_to_string(MOUNTINFO)?.lines() {
        let (before, after) = line.split_once(" - ").ok_or("a mountinfo line without its separator")?;
        let fields: Vec<&str> = before.split(' ').collect();
        let tail: Vec<&str> = after.split(' ').collect();
        let (major, minor) = fields.get(2).and_then(|d| d.split_once(':')).ok_or("no device numbers")?;
        found.push(Mounted {
            device: (major.parse()?, minor.parse()?),
            point: PathBuf::from(unescape(fields.get(4).ok_or("no mount point")?)),
            kind: (*tail.first().ok_or("no type")?).to_owned(),
            source: unescape(tail.get(1).ok_or("no source")?),
        });
    }
    Ok(found)
}

fn split(rdev: u64) -> (u64, u64) {
    let major = ((rdev >> MINOR_BITS) & 0xfff) | ((rdev >> 32) & !0xfff);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    (major, minor)
}

/// Each block device's filesystem UUID, by device numbers.
fn uuids() -> BTreeMap<(u64, u64), String> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(BY_UUID).into_iter().flatten().flatten() {
        if let Ok(meta) = std::fs::metadata(entry.path()) {
            found.insert(split(meta.rdev()), entry.file_name().to_string_lossy().into_owned());
        }
    }
    found
}

fn main() -> Outcome {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (state, out) = match args.as_slice() {
        [state, out] => (PathBuf::from(state), PathBuf::from(out)),
        _ => return Err("usage: spike_drives STATE_FILE OUT".into()),
    };
    let table = mount_table()?;
    let by_device = uuids();
    let mut redacted: BTreeMap<String, String> = BTreeMap::new();
    let mut redact = |uuid: &str| {
        let next = format!("uuid-{}", redacted.len() + 1);
        redacted.entry(uuid.to_owned()).or_insert(next).clone()
    };
    // What GIO shows as a mount (its unix monitor here: the test session has no GVfs or udisks2).
    let monitor = gio::VolumeMonitor::get();
    let shown: Vec<(PathBuf, String)> = monitor
        .mounts()
        .iter()
        .filter_map(|mount| mount.root().path().map(|path| (path, mount.name().to_string())))
        .collect();
    let mut drives = Vec::new();
    let mut rows = Vec::new();
    for mounted in &table {
        let uuid = by_device.get(&mounted.device);
        let system = mounted.point == Path::new("/");
        let gio_name = shown.iter().find(|(path, _)| *path == mounted.point).map(|(_, name)| name.clone());
        let is_drive = system || gio_name.is_some();
        let id = uuid.and_then(|u| DriveId::filesystem(u));
        if is_drive && let Some(id) = &id {
            drives.push(Drive { id: id.clone(), system });
        }
        if uuid.is_some() || is_drive {
            rows.push(json!({
                "mount_point": if mounted.point.starts_with("/home") { "(below home)".into() } else { mounted.point.display().to_string() },
                "type": mounted.kind, "source": if mounted.source.starts_with("/dev/") { "a block device" } else { mounted.source.as_str() },
                "uuid": uuid.map(|u| redact(u)), "gio_mount": gio_name, "drive": is_drive, "system": system,
            }));
        }
    }
    let mut letters = Letters::parse(&std::fs::read_to_string(&state).unwrap_or_default())?;
    let given = letters.assign(&drives);
    std::fs::write(&state, letters.render())?;
    let assigned: Vec<Value> = drives
        .iter()
        .zip(given)
        .map(|(drive, letter)| {
            let uuid = drive.id.as_str().trim_start_matches("uuid:");
            json!({"id": redact(uuid), "system": drive.system, "letter": letter.map(String::from)})
        })
        .collect();
    let volumes: Vec<Value> = monitor
        .volumes()
        .iter()
        .map(|v| json!({"name": v.name().to_string(), "uuid": v.uuid().map(|u| redact(&u))}))
        .collect();
    let value = json!({
        "mounts": rows, "drives": assigned, "gio_volumes": volumes, "gio_drives": monitor.connected_drives().len(),
    });
    std::fs::write(&out, serde_json::to_string_pretty(&value)? + "\n")?;
    Ok(())
}
