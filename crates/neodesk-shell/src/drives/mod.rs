// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Resident OS-wide Drive Automounter, Persistent Drive-Letter Synchronizer & Windows `AutoPlay` Removable Media Toast.
//!
//! Runs event-driven on GTK's main loop inside `neodesk-shell` (`0%` idle CPU):
//! - Automatically mounts every non-hidden internal and external filesystem partition (skipping EFI/ESP, MSR,
//!   Recovery, swap, LUKS containers, APFS Preboot/VM/Recovery, and `UDISKS_IGNORE` volumes).
//! - Assigns persistent Windows-style drive letters (`C:`..`Z:`) in the canonical shared ledger
//!   (`$XDG_STATE_HOME/neodesk/explorer/drive-letters`) and mirrors live symlinks into
//!   `$XDG_RUNTIME_DIR/neodesk/drives/` so Terminal (`D:`, `cd D:\...`, `ls E:/...`), File Explorer, and all apps
//!   agree 100%.
//! - Pops an interactive frosted-glass Windows `AutoPlay`-style toast whenever removable media is plugged in, offering
//!   1-click actions (`Open folder`, `Import Photos & Videos`, `Play Media`, `Open in Terminal`, `Safely Eject`).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gio::prelude::*;
use neodesk_core::drives::{
    MediaCategory, classify_removable_media, drive_letters_file, is_hidden_partition, load_network_drives,
    resolve_drive_path, smb_uris_match, sync_drive_links,
};
use neodesk_core::paths::{self, XdgDirs};
use neodesk_services::notifications::{Action, IncomingNotification, Urgency};
use serde_json::{Map, Value, json};

use crate::notifications::NotificationDaemon;

const LEDGER_COMMENT: &str = "# File Explorer's drive letters (LETTER<TAB>ID<TAB>LAST-SEEN); written by File Explorer.";
const MOUNTINFO: &str = "/proc/self/mountinfo";
const BY_UUID: &str = "/dev/disk/by-uuid";
const UNIX_DEVICE: &str = "unix-device";
const BOOT_GRACE: Duration = Duration::from_secs(4);
const AUTOPLAY_TIMEOUT_MS: i32 = 15_000;
const SYSTEM_LETTER: char = 'C';

/// Snapshot of one mounted drive tracked by [`DriveManager`].
#[derive(Debug, Clone)]
pub struct MountedDrive {
    /// Assigned drive letter (`C`..`Z`).
    pub letter: char,
    /// Human-readable label (volume label or `"Local Disk"`).
    pub label: String,
    /// Local filesystem mount point (e.g. `/`, `/run/media/user/USB`).
    pub mount_point: PathBuf,
    /// Block device path when backed by a block partition (`/dev/sda1`).
    pub device: Option<PathBuf>,
    /// Filesystem type if known (`ext4`, `exfat`, `ntfs3`, `apfs`, ...).
    pub fstype: Option<String>,
    /// Whether this mount belongs to external/removable media.
    pub removable: bool,
    /// Total capacity in bytes, when reported by `statvfs`.
    pub total_bytes: Option<u64>,
    /// Free space available to user in bytes, when reported by `statvfs`.
    pub free_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct Ledger {
    held: BTreeMap<char, (String, u64)>,
}

impl Ledger {
    fn load(path: &Path) -> Self {
        let mut ledger = Self::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return ledger;
        };
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() != 3 {
                continue;
            }
            let mut chars = parts[0].chars();
            let Some(letter) = chars.next().filter(|c| ('C'..='Z').contains(c) && chars.next().is_none()) else {
                continue;
            };
            let id = parts[1].to_owned();
            if !(id.starts_with("uuid:") || id.starts_with("uri:")) {
                continue;
            }
            let Ok(seen) = parts[2].parse::<u64>() else {
                continue;
            };
            ledger.held.insert(letter, (id, seen));
        }
        ledger
    }

    fn save(&self, path: &Path) {
        let mut out = String::from(LEDGER_COMMENT);
        out.push('\n');
        for (letter, (id, seen)) in &self.held {
            let _ = writeln!(out, "{letter}\t{id}\t{seen}");
        }
        let _ = paths::write_atomic(path, &out);
    }

    fn pin_letter(&mut self, letter: char, id: String) {
        let up = letter.to_ascii_uppercase();
        if !('D'..='Z').contains(&up) {
            return;
        }
        let now = self.held.values().map(|(_, s)| *s).max().map_or(1, |s| s + 1);
        self.held.retain(|l, (hid, _)| *l == SYSTEM_LETTER || hid != &id);
        self.held.insert(up, (id, now));
    }

    fn assign(&mut self, present: &[(String, bool)]) -> Vec<Option<char>> {
        let now = self.held.values().map(|(_, s)| *s).max().map_or(0, |s| s + 1);
        if let Some((sys_id, _)) = present.iter().find(|(_, sys)| *sys) {
            self.held.retain(|l, (id, _)| *l == SYSTEM_LETTER || id != sys_id);
            self.held.insert(SYSTEM_LETTER, (sys_id.clone(), now));
        }
        for (id, sys) in present {
            if *sys {
                continue;
            }
            if let Some(existing) =
                self.held.iter().find(|(l, (hid, _))| **l != SYSTEM_LETTER && hid == id).map(|(l, _)| *l)
            {
                self.held.insert(existing, (id.clone(), now));
            } else if let Some(free) = ('D'..='Z').find(|l| !self.held.contains_key(l)).or_else(|| {
                self.held
                    .iter()
                    .filter(|(l, (hid, _))| ('D'..='Z').contains(*l) && !present.iter().any(|(pid, _)| pid == hid))
                    .min_by_key(|(_, (_, seen))| *seen)
                    .map(|(l, _)| *l)
            }) {
                self.held.insert(free, (id.clone(), now));
            }
        }
        present.iter().map(|(id, _)| self.held.iter().find(|(_, (hid, _))| hid == id).map(|(l, _)| *l)).collect()
    }
}

struct Inner {
    dirs: XdgDirs,
    monitor: gio::VolumeMonitor,
    notifications: Option<NotificationDaemon>,
    started_at: Instant,
    drives: RefCell<Vec<MountedDrive>>,
    mounting: RefCell<HashSet<String>>,
    ejected: RefCell<HashSet<String>>,
    unmountable: RefCell<HashSet<String>>,
    retries: RefCell<HashMap<String, u8>>,
    usage_cache: RefCell<HashMap<PathBuf, (u64, u64)>>,
    usage_in_flight: Arc<Mutex<HashSet<PathBuf>>>,
    toasted_mounts: RefCell<HashSet<PathBuf>>,
}

/// Resident OS-wide drive automounter, drive-letter sync daemon, and removable-media `AutoPlay` controller.
#[derive(Clone)]
pub struct DriveManager {
    inner: Rc<Inner>,
}

struct DriveCandidate {
    id: String,
    system: bool,
    label: String,
    mount_point: PathBuf,
    device: Option<PathBuf>,
    fstype: Option<String>,
    removable: bool,
}

impl DriveManager {
    /// Start monitoring volumes and mounts on the GTK main loop, automounting non-hidden partitions and syncing
    /// OS-wide drive letters immediately.
    #[must_use]
    pub fn start(dirs: &XdgDirs, notifications: Option<NotificationDaemon>) -> Self {
        let monitor = gio::VolumeMonitor::get();
        let manager = Self {
            inner: Rc::new(Inner {
                dirs: dirs.clone(),
                monitor,
                notifications,
                started_at: Instant::now(),
                drives: RefCell::new(Vec::new()),
                mounting: RefCell::new(HashSet::new()),
                ejected: RefCell::new(HashSet::new()),
                unmountable: RefCell::new(HashSet::new()),
                retries: RefCell::new(HashMap::new()),
                usage_cache: RefCell::new(HashMap::new()),
                usage_in_flight: Arc::new(Mutex::new(HashSet::new())),
                toasted_mounts: RefCell::new(HashSet::new()),
            }),
        };
        manager.connect_signals();

        // Sync existing mounts immediately so `$XDG_RUNTIME_DIR/neodesk/drives/` exists before the first Terminal opens,
        // then automount any attached unmounted non-hidden internal/external partitions on idle.
        manager.sync_drives();
        let weak = Rc::downgrade(&manager.inner);
        glib::idle_add_local_once(move || {
            if let Some(inner) = weak.upgrade() {
                let mgr = Self { inner };
                mgr.automount_all_volumes();
                mgr.automount_network_drives();
            }
        });
        manager
    }

    fn connect_signals(&self) {
        let weak = Rc::downgrade(&self.inner);
        self.inner.monitor.connect_volume_added(move |_, volume| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.maybe_automount_volume(volume);
            }
        });

        // udev frequently populates ID_FS_TYPE / ID_FS_LABEL milliseconds after `volume_added`, firing
        // `volume_changed`; listening here ensures hotplugged disks never miss automounting (`H210`).
        let weak = Rc::downgrade(&self.inner);
        self.inner.monitor.connect_volume_changed(move |_, volume| {
            if let Some(inner) = weak.upgrade() {
                Self { inner }.maybe_automount_volume(volume);
            }
        });

        let weak = Rc::downgrade(&self.inner);
        self.inner.monitor.connect_drive_connected(move |_, _| {
            let deferred = weak.clone();
            glib::timeout_add_local_once(Duration::from_millis(250), move || {
                if let Some(inner) = deferred.upgrade() {
                    Self { inner }.automount_all_volumes();
                }
            });
        });

        let weak = Rc::downgrade(&self.inner);
        self.inner.monitor.connect_mount_added(move |_, mount| {
            if let Some(inner) = weak.upgrade() {
                if let Some(dev) = mount.volume().and_then(|v| v.identifier(UNIX_DEVICE)) {
                    inner.retries.borrow_mut().remove(dev.as_str());
                    inner.unmountable.borrow_mut().remove(dev.as_str());
                    inner.ejected.borrow_mut().remove(dev.as_str());
                }
                let this = Self { inner };
                this.sync_drives();
                this.maybe_notify_removable(mount);
            }
        });

        let weak = Rc::downgrade(&self.inner);
        self.inner.monitor.connect_mount_removed(move |_, mount| {
            if let Some(inner) = weak.upgrade() {
                if let Some(dev) = mount.volume().and_then(|v| v.identifier(UNIX_DEVICE)) {
                    // Remember intentional unmounts/ejects (or pre-format unmounts) while the device remains
                    // physically attached; `volume_removed` clears this on unplug so replugging always automounts.
                    inner.ejected.borrow_mut().insert(dev.to_string());
                }
                let this = Self { inner };
                if let Some(path) = mount.root().path() {
                    this.inner.toasted_mounts.borrow_mut().remove(&path);
                    this.inner.usage_cache.borrow_mut().remove(&path);
                }
                this.sync_drives();
            }
        });

        let weak = Rc::downgrade(&self.inner);
        self.inner.monitor.connect_volume_removed(move |_, volume| {
            if let Some(inner) = weak.upgrade() {
                let this = Self { inner };
                if let Some(dev) = volume.identifier(UNIX_DEVICE) {
                    this.inner.mounting.borrow_mut().remove(dev.as_str());
                    this.inner.ejected.borrow_mut().remove(dev.as_str());
                    this.inner.unmountable.borrow_mut().remove(dev.as_str());
                    this.inner.retries.borrow_mut().remove(dev.as_str());
                }
                this.sync_drives();
            }
        });
    }

    /// Automount every currently attached unmounted non-hidden internal or external volume.
    pub fn automount_all_volumes(&self) {
        for volume in self.inner.monitor.volumes() {
            self.maybe_automount_volume(&volume);
        }
    }

    /// Reconnect persistent mapped network drives (`~/.config/neodesk/network-drives.toml`) configured with
    /// `auto_mount = true` using credentials stored securely in `libsecret` (`H88`).
    pub fn automount_network_drives(&self) {
        let mapped = load_network_drives(&self.inner.dirs);
        for drive in mapped.into_iter().filter(|d| d.auto_mount) {
            let weak = Rc::downgrade(&self.inner);
            let uri = drive.uri.clone();
            neodesk_services::network_shares::mount_smb_async(&drive.host, &drive.share, None, true, move |res| {
                match res {
                    Ok(_) => {
                        if let Some(inner) = weak.upgrade() {
                            Self { inner }.sync_drives();
                        }
                    }
                    Err(err) => {
                        glib::g_debug!("neodesk-shell", "deferred auto-mount for {uri}: {err}");
                    }
                }
            });
        }
    }

    fn maybe_automount_volume(&self, volume: &gio::Volume) {
        if volume.get_mount().is_some() || !volume.can_mount() {
            return;
        }
        let dev_str = volume.identifier(UNIX_DEVICE).map(|s| s.to_string());
        let label = volume.name().to_string();
        let mut fs_type = String::new();
        if let Some(ref dev) = dev_str {
            if self.inner.ejected.borrow().contains(dev) || self.inner.unmountable.borrow().contains(dev) {
                return;
            }
            let dev_path = Path::new(dev);
            let props = udev_props(dev_path);
            let hint_ignore = props.get("UDISKS_IGNORE").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            fs_type = props.get("ID_FS_TYPE").cloned().unwrap_or_default();
            if is_hidden_partition(
                if fs_type.is_empty() { None } else { Some(fs_type.as_str()) },
                props.get("ID_PART_ENTRY_TYPE").map(String::as_str),
                props.get("ID_FS_LABEL").map(String::as_str).or(Some(label.as_str())),
                None,
                hint_ignore,
            ) {
                return;
            }
            if !self.inner.mounting.borrow_mut().insert(dev.clone()) {
                return;
            }
        } else {
            let key = format!("vol:{label}");
            if self.inner.ejected.borrow().contains(&key)
                || self.inner.unmountable.borrow().contains(&key)
                || !self.inner.mounting.borrow_mut().insert(key)
            {
                return;
            }
        }

        let weak = Rc::downgrade(&self.inner);
        let dev_key = dev_str.clone();
        let non_block_key = (dev_str.is_none()).then(|| format!("vol:{label}"));
        volume.mount(gio::MountMountFlags::NONE, None::<&gio::MountOperation>, gio::Cancellable::NONE, move |res| {
            let Some(inner) = weak.upgrade() else { return };
            let mgr = Self { inner };
            if let Some(ref k) = non_block_key {
                mgr.inner.mounting.borrow_mut().remove(k);
            }
            match res {
                Ok(()) => {
                    if let Some(ref k) = dev_key {
                        mgr.inner.mounting.borrow_mut().remove(k);
                        mgr.inner.retries.borrow_mut().remove(k);
                    }
                    mgr.sync_drives();
                }
                Err(err) => {
                    let msg = err.message().to_string();
                    if let Some(dev) = dev_key {
                        mgr.handle_mount_failure(&dev, &fs_type, &msg);
                    } else {
                        if let Some(k) = non_block_key {
                            mgr.inner.unmountable.borrow_mut().insert(k);
                        }
                        glib::g_message!("neodesk-shell", "automount skipped/failed for {label}: {msg}");
                    }
                }
            }
        });
    }

    fn handle_mount_failure(&self, dev: &str, fs_type: &str, msg: &str) {
        let lower = msg.to_ascii_lowercase();
        let fs_lower = fs_type.to_ascii_lowercase();

        if lower.contains("already mounted") {
            self.inner.mounting.borrow_mut().remove(dev);
            self.inner.retries.borrow_mut().remove(dev);
            self.sync_drives();
            return;
        }

        // Transient / concurrent mount errors (`An operation is already pending`, spin-up, busy): never launch a
        // competing `force`/`ro` UDisks2 mount or blacklist the drive — wait briefly and re-check (`H211`).
        let transient = lower.contains("already pending")
            || lower.contains("busy")
            || lower.contains("already mounting")
            || lower.contains("not ready")
            || lower.contains("temporarily");
        if transient {
            self.inner.mounting.borrow_mut().remove(dev);
            let attempt = {
                let mut map = self.inner.retries.borrow_mut();
                let entry = map.entry(dev.to_owned()).or_insert(0);
                *entry += 1;
                *entry
            };
            if attempt <= 3 {
                let weak = Rc::downgrade(&self.inner);
                glib::timeout_add_local_once(Duration::from_millis(2000), move || {
                    if let Some(inner) = weak.upgrade() {
                        Self { inner }.automount_all_volumes();
                    }
                });
            }
            return;
        }

        // Dirty Windows NTFS (Fast Startup / unclean eject) or journaled macOS HFS+: retry via UDisks2 with `force`,
        // then `ro`, off the GTK main thread so valid user disks always mount cleanly on connect (`H210`).
        let supports_force_fallback = matches!(fs_lower.as_str(), "ntfs" | "ntfs3" | "hfsplus");
        if supports_force_fallback && let Some(obj_path) = neodesk_services::udisks::block_object_path(Path::new(dev)) {
            let weak = Rc::downgrade(&self.inner);
            let dev_clone = dev.to_owned();
            let first_err = msg.to_owned();
            let task = gio::spawn_blocking(move || {
                let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
                    .map_err(|e| format!("system bus unavailable: {}", e.message()))?;
                if let Ok(mp) = neodesk_services::udisks::mount_volume_with_options(&bus, &obj_path, Some("force")) {
                    return Ok(mp);
                }
                neodesk_services::udisks::mount_volume_with_options(&bus, &obj_path, Some("ro"))
            });
            glib::spawn_future_local(async move {
                let Some(inner) = weak.upgrade() else { return };
                inner.mounting.borrow_mut().remove(&dev_clone);
                if let Ok(Ok(_mp)) = task.await {
                    inner.retries.borrow_mut().remove(&dev_clone);
                    Self { inner }.sync_drives();
                } else {
                    inner.unmountable.borrow_mut().insert(dev_clone.clone());
                    glib::g_message!(
                        "neodesk-shell",
                        "automount skipped/failed for {dev_clone} (even after force/ro fallback): {first_err}"
                    );
                }
            });
            return;
        }

        self.inner.mounting.borrow_mut().remove(dev);
        self.inner.unmountable.borrow_mut().insert(dev.to_owned());
        glib::g_message!("neodesk-shell", "automount skipped/failed for {dev}: {msg}");
    }

    /// Reconcile mounted drives against the canonical drive-letter ledger and mirror live symlinks into
    /// `$XDG_RUNTIME_DIR/neodesk/drives/`.
    #[allow(clippy::too_many_lines)] // enumerates root, GIO mounts, and /proc/self/mountinfo media mounts in one pass
    pub fn sync_drives(&self) -> Vec<MountedDrive> {
        let table = read_mount_table();
        let by_dev_uuid = read_uuids_by_dev();

        let mut candidates: Vec<DriveCandidate> = Vec::new();
        let root_dev = table.iter().rev().find(|m| m.point == Path::new("/"));
        let root_uuid = root_dev.and_then(|m| by_dev_uuid.get(&m.device).cloned()).unwrap_or_else(|| "root".to_owned());
        candidates.push(DriveCandidate {
            id: format!("uuid:{root_uuid}"),
            system: true,
            label: "Local Disk".to_owned(),
            mount_point: PathBuf::from("/"),
            device: root_dev.and_then(|m| dev_path_from_numbers(m.device)),
            fstype: root_dev.map(|m| m.fstype.clone()),
            removable: false,
        });

        let mut seen_points: HashSet<PathBuf> = HashSet::new();
        seen_points.insert(PathBuf::from("/"));

        for mount in self.inner.monitor.mounts() {
            if mount.is_shadowed() {
                continue;
            }
            let root = mount.root();
            let Some(mp) = root.path() else {
                continue;
            };
            if !seen_points.insert(mp.clone()) {
                continue;
            }
            let dev_path = mount.volume().and_then(|v| v.identifier(UNIX_DEVICE)).map(|s| PathBuf::from(s.as_str()));
            let props = dev_path.as_deref().map_or_default(udev_props);
            let hint_ignore = props.get("UDISKS_IGNORE").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let table_entry = table.iter().rev().find(|m| m.point == mp);
            let fstype = table_entry.map(|m| m.fstype.clone()).or_else(|| props.get("ID_FS_TYPE").cloned());
            let label = {
                let raw = mount.name().to_string();
                if raw.trim().is_empty() {
                    props.get("ID_FS_LABEL").cloned().unwrap_or_else(|| "Local Disk".to_owned())
                } else {
                    raw
                }
            };
            if is_hidden_partition(
                fstype.as_deref(),
                props.get("ID_PART_ENTRY_TYPE").map(String::as_str),
                Some(label.as_str()),
                Some(mp.as_path()),
                hint_ignore,
            ) {
                continue;
            }
            let id = props
                .get("ID_FS_UUID")
                .filter(|u| !u.is_empty())
                .map(|u| format!("uuid:{u}"))
                .or_else(|| table_entry.and_then(|m| by_dev_uuid.get(&m.device)).map(|u| format!("uuid:{u}")))
                .unwrap_or_else(|| format!("uri:{}", root.uri()));
            let removable = is_removable_mount(&mount, dev_path.as_deref());
            candidates.push(DriveCandidate {
                id,
                system: false,
                label,
                mount_point: mp,
                device: dev_path,
                fstype,
                removable,
            });
        }

        // Also catch any mounted user block partitions under `/run/media/` or `/media/` not reported by GIO yet.
        for entry in &table {
            let p_str = entry.point.to_string_lossy();
            if !(p_str.starts_with("/run/media/") || p_str.starts_with("/media/") || p_str.starts_with("/mnt/")) {
                continue;
            }
            if !seen_points.insert(entry.point.clone()) {
                continue;
            }
            let dev_path = dev_path_from_numbers(entry.device);
            let props = dev_path.as_deref().map_or_default(udev_props);
            let hint_ignore = props.get("UDISKS_IGNORE").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let label = props
                .get("ID_FS_LABEL")
                .cloned()
                .or_else(|| entry.point.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "Local Disk".to_owned());
            if is_hidden_partition(
                Some(entry.fstype.as_str()),
                props.get("ID_PART_ENTRY_TYPE").map(String::as_str),
                Some(label.as_str()),
                Some(entry.point.as_path()),
                hint_ignore,
            ) {
                continue;
            }
            let id = props
                .get("ID_FS_UUID")
                .filter(|u| !u.is_empty())
                .map(|u| format!("uuid:{u}"))
                .or_else(|| by_dev_uuid.get(&entry.device).map(|u| format!("uuid:{u}")))
                .unwrap_or_else(|| format!("uri:file://{}", entry.point.to_string_lossy()));
            let removable = dev_path.as_deref().is_some_and(is_removable_block_device);
            candidates.push(DriveCandidate {
                id,
                system: false,
                label,
                mount_point: entry.point.clone(),
                device: dev_path,
                fstype: Some(entry.fstype.clone()),
                removable,
            });
        }

        let ledger_path = drive_letters_file(&self.inner.dirs);
        let mut ledger = Ledger::load(&ledger_path);
        // Honor persistent user-mapped network drive letters (`network-drives.toml`, e.g. `Z:` -> `smb://host/share`).
        let mapped_network = load_network_drives(&self.inner.dirs);
        for cand in &mut candidates {
            if let Some(uri) = cand.id.strip_prefix("uri:")
                && let Some(mapped) = mapped_network.iter().find(|m| smb_uris_match(uri, &m.uri))
            {
                cand.label.clone_from(&mapped.label);
                ledger.pin_letter(mapped.letter, cand.id.clone());
            }
        }
        let present_ids: Vec<(String, bool)> = candidates.iter().map(|c| (c.id.clone(), c.system)).collect();
        let assigned = ledger.assign(&present_ids);
        ledger.save(&ledger_path);

        let mut mounted = Vec::new();
        let mut links = Vec::new();
        let mut async_stat_targets = Vec::new();
        for (cand, letter_opt) in candidates.into_iter().zip(assigned) {
            let Some(letter) = letter_opt else { continue };
            // Never block `neodesk-shell`'s GTK main thread on external/USB `statvfs(2)` (`H209`): query `/` inline
            // and probe all other mount points off-thread with in-flight deduplication.
            let (total_bytes, free_bytes) = if cand.mount_point == Path::new("/") {
                statvfs_bytes(&cand.mount_point)
            } else {
                async_stat_targets.push(cand.mount_point.clone());
                self.inner
                    .usage_cache
                    .borrow()
                    .get(&cand.mount_point)
                    .map_or((None, None), |&(t, f)| (Some(t), Some(f)))
            };
            links.push((letter, cand.mount_point.clone()));
            mounted.push(MountedDrive {
                letter,
                label: cand.label,
                mount_point: cand.mount_point,
                device: cand.device,
                fstype: cand.fstype,
                removable: cand.removable,
                total_bytes,
                free_bytes,
            });
        }

        if let Err(err) = sync_drive_links(&self.inner.dirs, &links) {
            glib::g_warning!("neodesk-shell", "could not sync runtime drive links: {err}");
        }
        (*self.inner.drives.borrow_mut()).clone_from(&mounted);
        self.refresh_usage_async(async_stat_targets);
        mounted
    }

    fn refresh_usage_async(&self, targets: Vec<PathBuf>) {
        for mp in targets {
            let Ok(mut busy) = self.inner.usage_in_flight.lock() else { continue };
            if !busy.insert(mp.clone()) {
                continue;
            }
            drop(busy);
            let weak = Rc::downgrade(&self.inner);
            let in_flight = Arc::clone(&self.inner.usage_in_flight);
            let task = gio::spawn_blocking(move || {
                let res = statvfs_bytes(&mp);
                if let Ok(mut busy) = in_flight.lock() {
                    busy.remove(&mp);
                }
                (mp, res)
            });
            glib::spawn_future_local(async move {
                if let Ok((mp, (Some(total), Some(free)))) = task.await
                    && let Some(inner) = weak.upgrade()
                {
                    inner.usage_cache.borrow_mut().insert(mp.clone(), (total, free));
                    for drive in inner.drives.borrow_mut().iter_mut() {
                        if drive.mount_point == mp {
                            drive.total_bytes = Some(total);
                            drive.free_bytes = Some(free);
                        }
                    }
                }
            });
        }
    }

    fn maybe_notify_removable(&self, mount: &gio::Mount) {
        if self.inner.started_at.elapsed() < BOOT_GRACE {
            return;
        }
        let Some(mp) = mount.root().path() else { return };
        let dev_path = mount.volume().and_then(|v| v.identifier(UNIX_DEVICE)).map(|s| PathBuf::from(s.as_str()));
        if !is_removable_mount(mount, dev_path.as_deref()) {
            return;
        }
        if !self.inner.toasted_mounts.borrow_mut().insert(mp.clone()) {
            return;
        }
        let drive = self.inner.drives.borrow().iter().find(|d| d.mount_point == mp).cloned();
        if let Some(drive) = drive {
            self.show_autoplay_toast(&drive, Some(mount.clone()));
        }
    }

    /// Display the interactive Windows `AutoPlay`-style frosted-glass toast asking the user what to do with `drive`.
    /// Inspects removable media contents and `statvfs` off the GTK main thread so slow USB drives never stall shell UI.
    pub fn show_autoplay_toast(&self, drive: &MountedDrive, gio_mount: Option<gio::Mount>) {
        let Some(notifications) = self.inner.notifications.clone() else { return };
        let weak = Rc::downgrade(&self.inner);
        let mut drive_owned = drive.clone();
        let mp_probe = drive.mount_point.clone();
        let home = self.inner.dirs.home.clone();
        let task = gio::spawn_blocking(move || {
            let category = classify_removable_media(&mp_probe);
            let usage = statvfs_bytes(&mp_probe);
            (category, usage)
        });
        glib::spawn_future_local(async move {
            let Ok((category, (total_bytes, free_bytes))) = task.await else { return };
            if total_bytes.is_some() {
                drive_owned.total_bytes = total_bytes;
                drive_owned.free_bytes = free_bytes;
            }
            post_autoplay_toast(&notifications, &drive_owned, category, gio_mount, home, weak);
        });
    }

    /// Dispatch a warm-socket `drives` IPC request (`list`, `sync`, `path`, `autoplay`).
    ///
    /// # Errors
    /// Returns an error if the action is unknown or arguments are invalid.
    pub fn handle_request(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "" | "list" => {
                let drives = self.sync_drives();
                Ok(json!({ "drives": drives.iter().map(drive_to_json).collect::<Vec<_>>() }))
            }
            "sync" => {
                self.inner.ejected.borrow_mut().clear();
                self.inner.unmountable.borrow_mut().clear();
                self.inner.retries.borrow_mut().clear();
                self.automount_all_volumes();
                let drives = self.sync_drives();
                Ok(json!({ "synced": true, "drives": drives.iter().map(drive_to_json).collect::<Vec<_>>() }))
            }
            "path" => {
                let raw = args.get("path").and_then(Value::as_str).unwrap_or_default();
                if raw.is_empty() {
                    return Err("drives path: expected a Windows-style path such as D:\\folder".to_owned());
                }
                let _ = self.sync_drives();
                let resolved = resolve_drive_path(raw, &self.inner.dirs)
                    .ok_or_else(|| format!("drive path '{raw}' is not currently mounted"))?;
                Ok(json!({ "path": resolved.to_string_lossy() }))
            }
            "autoplay" => {
                let drives = self.sync_drives();
                let letter_arg = args.get("letter").and_then(Value::as_str).unwrap_or_default();
                let target = if let Some(ch) = letter_arg.chars().next().map(|c| c.to_ascii_uppercase()) {
                    drives.into_iter().find(|d| d.letter == ch)
                } else {
                    drives.iter().find(|d| d.removable).cloned().or_else(|| drives.into_iter().last())
                };
                let Some(drive) = target else {
                    return Err("drives autoplay: no matching mounted drive found".to_owned());
                };
                let gio_mount = self
                    .inner
                    .monitor
                    .mounts()
                    .into_iter()
                    .find(|m| m.root().path().as_deref() == Some(drive.mount_point.as_path()));
                self.show_autoplay_toast(&drive, gio_mount);
                Ok(json!({ "notified": true, "letter": drive.letter.to_string(), "label": drive.label }))
            }
            other => Err(format!("drives: unknown action '{other}' (list, sync, path, autoplay)")),
        }
    }
}

fn post_autoplay_toast(
    notifications: &NotificationDaemon,
    drive: &MountedDrive,
    category: MediaCategory,
    gio_mount: Option<gio::Mount>,
    home: PathBuf,
    weak: Weak<Inner>,
) {
    let size_text = match (drive.free_bytes, drive.total_bytes) {
        (Some(free), Some(total)) => format!("{} free of {}", format_bytes(free), format_bytes(total)),
        (None, Some(total)) => format_bytes(total),
        _ => "Ready to use".to_owned(),
    };

    let mut actions = vec![
        Action { key: "default".to_owned(), label: String::new() },
        Action { key: "open".to_owned(), label: format!("Open folder ({}:)", drive.letter) },
    ];
    match category {
        MediaCategory::PhotosAndVideos => {
            actions.push(Action { key: "import".to_owned(), label: "Import Photos & Videos".to_owned() });
        }
        MediaCategory::Audio => {
            actions.push(Action { key: "play".to_owned(), label: "Play Media".to_owned() });
        }
        MediaCategory::GamesAndApps | MediaCategory::Files => {}
    }
    actions.push(Action { key: "terminal".to_owned(), label: "Open in Terminal".to_owned() });
    actions.push(Action { key: "eject".to_owned(), label: "Safely Eject".to_owned() });

    let incoming = IncomingNotification {
        app_name: "Removable Media".to_owned(),
        replaces_id: 0,
        app_icon: "drive-removable-media-usb".to_owned(),
        summary: format!("{} ({}:) connected", drive.label, drive.letter),
        body: format!("{size_text} · {}\nChoose what happens with this removable drive.", category.summary()),
        actions,
        urgency: Urgency::Normal,
        progress: None,
        transient: false,
        resident: false,
        desktop_entry: Some("org.neodesk.FileExplorer".to_owned()),
        image_path: None,
        image_data: None,
        synchronous_tag: Some(format!("neodesk-autoplay-{}", drive.letter)),
        expire_timeout: AUTOPLAY_TIMEOUT_MS,
    };

    let mp = drive.mount_point.clone();
    let label = drive.label.clone();
    let letter = drive.letter;
    let notif_for_cb = notifications.clone();

    notifications.post_local(
        incoming,
        Some(Rc::new(move |action_key| match action_key {
            "default" | "open" => {
                spawn_detached("neodesk", &["explorer", &mp.to_string_lossy()]);
            }
            "terminal" => {
                spawn_detached("neodesk", &["terminal", "--cwd", &mp.to_string_lossy()]);
            }
            "play" => {
                spawn_detached("neodesk", &["play", &mp.to_string_lossy()]);
            }
            "import" => {
                import_media_async(mp.clone(), home.clone(), label.clone(), notif_for_cb.clone());
            }
            "eject" => {
                eject_drive(gio_mount.clone(), mp.clone(), label.clone(), letter, notif_for_cb.clone(), weak.clone());
            }
            _ => {}
        })),
    );
}

fn drive_to_json(d: &MountedDrive) -> Value {
    json!({
        "letter": d.letter.to_string(),
        "label": d.label,
        "mount_point": d.mount_point.to_string_lossy(),
        "device": d.device.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "fstype": d.fstype,
        "removable": d.removable,
        "total_bytes": d.total_bytes,
        "free_bytes": d.free_bytes,
    })
}

fn spawn_detached(program: &str, args: &[&str]) {
    let _ = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

fn import_media_async(mount_point: PathBuf, home: PathBuf, label: String, notifications: NotificationDaemon) {
    let safe_label: String = label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' })
        .collect::<String>()
        .trim()
        .to_owned();
    let folder_name = if safe_label.is_empty() { "Removable Drive".to_owned() } else { safe_label };
    let task = gio::spawn_blocking(move || {
        let mut photos = 0_usize;
        let mut videos = 0_usize;
        let mut stack = vec![mount_point];
        let pics_dest = home.join("Pictures").join("Imports").join(&folder_name);
        let vids_dest = home.join("Videos").join("Imports").join(&folder_name);
        let mut visited = 0_usize;
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                visited += 1;
                if visited > 5000 {
                    break;
                }
                let path = entry.path();
                if path.is_dir() {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str())
                        && !name.starts_with('.')
                    {
                        stack.push(path);
                    }
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str()).map_or_default(str::to_ascii_lowercase);
                let target_dir = match ext.as_str() {
                    "jpg" | "jpeg" | "png" | "heic" | "heif" | "webp" | "raw" | "cr2" | "cr3" | "nef" | "arw"
                    | "dng" => {
                        photos += 1;
                        &pics_dest
                    }
                    "mp4" | "mov" | "mkv" | "webm" | "avi" | "mts" => {
                        videos += 1;
                        &vids_dest
                    }
                    _ => continue,
                };
                let _ = std::fs::create_dir_all(target_dir);
                if let Some(fname) = path.file_name() {
                    let dst = target_dir.join(fname);
                    if !dst.exists() {
                        let _ = std::fs::copy(&path, &dst);
                    }
                }
            }
        }
        (photos, videos, pics_dest)
    });
    glib::spawn_future_local(async move {
        if let Ok((photos, videos, dest)) = task.await {
            let summary = format!("Imported {photos} photos & {videos} videos");
            let body = format!("Saved from {label} into Pictures & Videos → Imports.");
            let dest_str = dest.to_string_lossy().into_owned();
            notifications.post_local(
                IncomingNotification {
                    app_name: "Removable Media".to_owned(),
                    app_icon: "folder-pictures".to_owned(),
                    summary,
                    body,
                    actions: vec![Action { key: "open".to_owned(), label: "Open Imports".to_owned() }],
                    urgency: Urgency::Normal,
                    expire_timeout: 8_000,
                    ..IncomingNotification::default()
                },
                Some(Rc::new(move |k| {
                    if k == "open" {
                        spawn_detached("neodesk", &["explorer", &dest_str]);
                    }
                })),
            );
        }
    });
}

fn eject_drive(
    gio_mount: Option<gio::Mount>,
    mp: PathBuf,
    label: String,
    letter: char,
    notifications: NotificationDaemon,
    weak: Weak<Inner>,
) {
    let ejected_dev =
        gio_mount.as_ref().and_then(MountExt::volume).and_then(|v| v.identifier(UNIX_DEVICE)).map(|s| s.to_string());
    if let (Some(dev), Some(inner)) = (&ejected_dev, weak.upgrade()) {
        inner.ejected.borrow_mut().insert(dev.clone());
    }
    let loop_dev = gio_mount
        .as_ref()
        .and_then(MountExt::volume)
        .and_then(|v| v.identifier(UNIX_DEVICE))
        .map(|s| PathBuf::from(s.as_str()))
        .and_then(|d| neodesk_core::drives::base_loop_device(&d));

    let finish = move |ok: Result<(), String>| {
        if ok.is_ok()
            && let Some(ref loop_path) = loop_dev
        {
            let _ = Command::new("/usr/bin/udisksctl")
                .args(["loop-delete", "--no-user-interaction", "-b"])
                .arg(loop_path)
                .status();
        }
        if let Some(inner) = weak.upgrade() {
            DriveManager { inner }.sync_drives();
        }
        let (summary, body, icon) = match ok {
            Ok(()) => (
                format!("Safe to remove {label} ({letter}:)"),
                "The drive has been safely unmounted and ejected.".to_owned(),
                "media-eject-symbolic".to_owned(),
            ),
            Err(err) => (format!("Could not eject {label} ({letter}:)"), err, "dialog-warning-symbolic".to_owned()),
        };
        notifications.post_local(
            IncomingNotification {
                app_name: "Removable Media".to_owned(),
                app_icon: icon,
                summary,
                body,
                urgency: Urgency::Normal,
                expire_timeout: 6_000,
                ..IncomingNotification::default()
            },
            None,
        );
    };

    if let Some(mount) = gio_mount {
        if mount.can_eject() {
            mount.eject_with_operation(
                gio::MountUnmountFlags::NONE,
                None::<&gio::MountOperation>,
                gio::Cancellable::NONE,
                move |res| finish(res.map_err(|e| e.message().to_string())),
            );
            return;
        }
        if mount.can_unmount() {
            mount.unmount_with_operation(
                gio::MountUnmountFlags::NONE,
                None::<&gio::MountOperation>,
                gio::Cancellable::NONE,
                move |res| finish(res.map_err(|e| e.message().to_string())),
            );
            return;
        }
    }

    // Fallback via `udisksctl unmount` when mount has no GIO handle.
    let task = gio::spawn_blocking(move || {
        let status = Command::new("umount").arg(&mp).status();
        match status {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("Drive is busy (exit {})", s.code().unwrap_or(1))),
            Err(err) => Err(err.to_string()),
        }
    });
    glib::spawn_future_local(async move {
        if let Ok(res) = task.await {
            finish(res);
        }
    });
}

fn is_removable_mount(mount: &gio::Mount, dev_path: Option<&Path>) -> bool {
    if dev_path.is_some_and(neodesk_core::drives::is_loop_device) {
        return false; // Mounted disk images open directly in File Explorer instead of popping an AutoPlay toast.
    }
    let uri = mount.root().uri();
    if uri.starts_with("mtp://") || uri.starts_with("gphoto2://") || uri.starts_with("afc://") {
        return true;
    }
    if mount.can_eject() {
        return true;
    }
    if let Some(drive) = mount.drive()
        && (drive.is_removable() || drive.can_eject())
    {
        return true;
    }
    dev_path.is_some_and(is_removable_block_device)
}

fn is_removable_block_device(dev_path: &Path) -> bool {
    let props = udev_props(dev_path);
    if props.get("ID_BUS").is_some_and(|b| b == "usb" || b == "ieee1394")
        || props.get("ID_DRIVE_FLASH_SD").is_some_and(|v| v == "1")
        || props.get("ID_DRIVE_THUMB").is_some_and(|v| v == "1")
        || props.get("ID_CDROM").is_some_and(|v| v == "1")
    {
        return true;
    }
    let Ok(meta) = std::fs::metadata(dev_path) else {
        return false;
    };
    let (maj, min) = split_dev(meta.rdev());
    let Ok(node) = PathBuf::from(format!("/sys/dev/block/{maj}:{min}")).canonicalize() else {
        return false;
    };
    let disk = if node.join("partition").is_file() {
        node.parent().map_or_else(|| node.clone(), Path::to_path_buf)
    } else {
        node
    };
    std::fs::read_to_string(disk.join("removable")).is_ok_and(|s| s.trim() == "1")
}

fn udev_props(dev_path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(meta) = std::fs::metadata(dev_path) else {
        return map;
    };
    if meta.rdev() == 0 {
        return map;
    }
    let (maj, min) = split_dev(meta.rdev());
    let Ok(text) = std::fs::read_to_string(format!("/run/udev/data/b{maj}:{min}")) else {
        return map;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("E:")
            && let Some((k, v)) = rest.split_once('=')
        {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    map
}

struct MountRow {
    device: (u64, u64),
    point: PathBuf,
    fstype: String,
}

fn read_mount_table() -> Vec<MountRow> {
    let Ok(text) = std::fs::read_to_string(MOUNTINFO) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let fields: Vec<&str> = before.split(' ').collect();
            let (maj, min) = fields.get(2)?.split_once(':')?;
            let fstype = after.split(' ').next().unwrap_or_default().to_owned();
            let point = PathBuf::from(
                fields
                    .get(4)?
                    .replace("\\040", " ")
                    .replace("\\011", "\t")
                    .replace("\\012", "\n")
                    .replace("\\134", "\\"),
            );
            Some(MountRow { device: (maj.parse().ok()?, min.parse().ok()?), point, fstype })
        })
        .collect()
}

fn read_uuids_by_dev() -> BTreeMap<(u64, u64), String> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(BY_UUID).into_iter().flatten().flatten() {
        if let Ok(meta) = std::fs::metadata(entry.path()) {
            out.insert(split_dev(meta.rdev()), entry.file_name().to_string_lossy().into_owned());
        }
    }
    out
}

fn dev_path_from_numbers(dev: (u64, u64)) -> Option<PathBuf> {
    let uevent = std::fs::read_to_string(format!("/sys/dev/block/{}:{}/uevent", dev.0, dev.1)).ok()?;
    let name = uevent.lines().find_map(|l| l.strip_prefix("DEVNAME="))?;
    Some(Path::new("/dev").join(name))
}

fn split_dev(rdev: u64) -> (u64, u64) {
    let major = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    (major, minor)
}

fn statvfs_bytes(path: &Path) -> (Option<u64>, Option<u64>) {
    let Ok(st) = nix::sys::statvfs::statvfs(path) else {
        return (None, None);
    };
    let unit = if st.fragment_size() > 0 { st.fragment_size() } else { st.block_size() };
    let total = st.blocks().saturating_mul(unit);
    if total == 0 {
        return (None, None);
    }
    let free = st.blocks_available().saturating_mul(unit).min(total);
    (Some(total), Some(free))
}

fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}
