// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! OS-wide drive letters, Windows-style path resolution, hidden-partition filtering, and removable-media classification.
//!
//! Shares the canonical persistent drive-letter ledger (`$XDG_STATE_HOME/neodesk/explorer/drive-letters`) with File
//! Explorer and mirrors live mount points into `$XDG_RUNTIME_DIR/neodesk/drives/` so Terminal shells (`D:`, `cd D:\...`,
//! `ls E:/Photos`), File Explorer address bars, CLI tools, and native apps all resolve the exact same drive letters.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use crate::paths::XdgDirs;

/// Directory under `$XDG_RUNTIME_DIR` holding live `C`..`Z` (and `C:`..`Z:`) symlinks to mounted drives.
const RUNTIME_SUBDIR: [&str; 2] = ["neodesk", "drives"];
/// Persistent drive-letter ledger shared with `neodesk-explorer-core`.
const STATE_FILE: [&str; 3] = ["neodesk", "explorer", "drive-letters"];
const MOUNTINFO: &str = "/proc/self/mountinfo";
const BY_UUID: &str = "/dev/disk/by-uuid";

/// GPT partition type GUIDs that belong to firmware/OS internals and must NEVER be automounted as user drives.
const HIDDEN_GPT_GUIDS: &[&str] = &[
    "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", // EFI System Partition (ESP)
    "21686148-6449-6e6f-744e-656564454649", // BIOS boot partition
    "e3c9e316-0b5c-4db8-817d-f92df00215ae", // Microsoft Reserved Partition (MSR)
    "de94bba4-06d1-4d40-a16a-bfd50179d6ac", // Windows Recovery Environment (WinRE)
    "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f", // Linux swap
    "426f6f74-0000-11aa-aa11-00306543ecac", // Apple Boot / Recovery HD
    "5265636f-7665-11aa-aa11-00306543ecac", // Apple Recovery
    "53746f72-6167-11aa-aa11-00306543ecac", // Apple CoreStorage container
    "69646961-6700-11aa-aa11-00306543ecac", // Apple Diagnostics
];

/// Filesystem/container types that cannot or should not be automounted directly as plain user volumes.
const NON_MOUNTABLE_FS: &[&str] = &[
    "",
    "swap",
    "crypto_luks",
    "lvm2_member",
    "linux_raid_member",
    "bitlocker",
    "filevault",
    "zfs_member",
    "apfs_container",
];

/// Well-known hidden OS/firmware/Apple-APFS internal volume labels skipped by automounting.
const HIDDEN_LABELS: &[&str] = &[
    "efi",
    "esp",
    "system",
    "system reserved",
    "recovery",
    "winre_drv",
    "winre",
    "preboot",
    "vm",
    "update",
    "xart",
    "iscpreboot",
    "hardware",
    "recovery hd",
    "boot",
];

/// System mount points that belong to the running OS rather than additional user drives.
const SYSTEM_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/efi", "/usr", "/var", "/etc", "/opt", "/srv", "/home"];

/// Detected content profile of a newly connected removable drive (used to tailor Windows AutoPlay-style toast actions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCategory {
    /// Contains a `DCIM` directory or prominent photos/videos.
    PhotosAndVideos,
    /// Contains audio tracks / music library.
    Audio,
    /// Contains game ROMs or Windows/Android app installers.
    GamesAndApps,
    /// General removable storage files.
    Files,
}

impl MediaCategory {
    /// Human-readable subtitle hint shown in the removable-media `AutoPlay` toast.
    #[must_use]
    pub const fn summary(self) -> &'static str {
        match self {
            Self::PhotosAndVideos => "Photos & videos detected",
            Self::Audio => "Music & audio files detected",
            Self::GamesAndApps => "Games or installers detected",
            Self::Files => "Removable storage ready",
        }
    }
}

/// Directory holding live drive-letter symlinks (`$XDG_RUNTIME_DIR/neodesk/drives`).
#[must_use]
pub fn drive_links_dir(dirs: &XdgDirs) -> Option<PathBuf> {
    let runtime = dirs.runtime_dir.as_ref()?;
    Some(RUNTIME_SUBDIR.iter().fold(runtime.clone(), |p, seg| p.join(seg)))
}

/// Path to the canonical persistent drive-letter state file (`$XDG_STATE_HOME/neodesk/explorer/drive-letters`).
#[must_use]
pub fn drive_letters_file(dirs: &XdgDirs) -> PathBuf {
    STATE_FILE.iter().fold(dirs.state_home.clone(), |p, seg| p.join(seg))
}

/// Atomically mirror currently mounted `(letter, mount_point)` pairs into `$XDG_RUNTIME_DIR/neodesk/drives/`
/// (creating both `D` and `D:` symlinks so shell helpers and apps resolve drives in O(1) without spawning subprocesses).
///
/// # Errors
/// Returns an I/O error if the runtime directory cannot be created or updated.
pub fn sync_drive_links(dirs: &XdgDirs, mappings: &[(char, PathBuf)]) -> io::Result<()> {
    let Some(dir) = drive_links_dir(dirs) else {
        return Ok(());
    };
    sync_drive_links_at(&dir, mappings)
}

/// Same as [`sync_drive_links`], targeting an explicit directory (used by unit tests).
///
/// # Errors
/// Returns an I/O error if the directory or symlinks cannot be written.
pub fn sync_drive_links_at(dir: &Path, mappings: &[(char, PathBuf)]) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));

    let mut desired: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (letter, target) in mappings {
        let up = letter.to_ascii_uppercase();
        if !up.is_ascii_uppercase() {
            continue;
        }
        desired.insert(up.to_string(), target.clone());
        desired.insert(format!("{up}:"), target.clone());
    }

    let existing: BTreeSet<String> =
        std::fs::read_dir(dir)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();

    for name in &existing {
        if !desired.contains_key(name) {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }

    for (name, target) in &desired {
        let link_path = dir.join(name);
        if std::fs::read_link(&link_path).ok().as_ref() == Some(target) {
            continue;
        }
        let _ = std::fs::remove_file(&link_path);
        symlink(target, &link_path)?;
    }
    Ok(())
}

/// Read all active `(letter, mount_point)` mappings from `$XDG_RUNTIME_DIR/neodesk/drives/`,
/// falling back to the persistent ledger + `/proc/self/mountinfo` when the runtime symlink cache is absent.
#[must_use]
pub fn active_drive_map(dirs: &XdgDirs) -> BTreeMap<char, PathBuf> {
    let mut map = BTreeMap::new();
    if let Some(dir) = drive_links_dir(dirs)
        && let Ok(entries) = std::fs::read_dir(&dir)
    {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let mut chars = name.chars();
            if let (Some(letter), None) = (chars.next(), chars.next())
                && letter.is_ascii_uppercase()
                && let Ok(target) = std::fs::read_link(entry.path())
            {
                map.insert(letter, target);
            }
        }
    }
    if !map.is_empty() {
        return map;
    }

    // Fallback when called before neodesk-shell syncs runtime symlinks: C: is always `/`, plus any UUID-mounted drives
    // listed in the shared drive-letters ledger.
    map.insert('C', PathBuf::from("/"));
    if let Ok(ledger) = std::fs::read_to_string(drive_letters_file(dirs)) {
        let uuid_mounts = mounted_uuids();
        for line in ledger.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let Some(letter_str) = parts.next() else { continue };
            let Some(id_str) = parts.next() else { continue };
            let mut chars = letter_str.chars();
            let Some(letter) = chars.next().filter(|c| c.is_ascii_uppercase() && chars.next().is_none()) else {
                continue;
            };
            if let Some(uuid) = id_str.strip_prefix("uuid:")
                && let Some(mp) = uuid_mounts.get(uuid)
            {
                map.insert(letter, mp.clone());
            }
        }
    }
    map
}

/// Resolve a Windows-style drive-letter path (`D:`, `D:\`, `D:\Projects\foo`, `d:/Photos`) against `map`.
///
/// Returns `None` if `text` does not begin with a valid drive prefix (`X:`, `X:\...`, `X:/...`) or if `X:` is not
/// currently mounted in `map`.
#[must_use]
pub fn resolve_drive_path_with_map(text: &str, map: &BTreeMap<char, PathBuf>) -> Option<PathBuf> {
    let mut chars = text.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?.to_ascii_uppercase();
    let rest = chars.as_str().strip_prefix(':')?;
    if !(rest.is_empty() || rest.starts_with(['\\', '/'])) {
        return None;
    }
    let mount_root = map.get(&letter)?;
    let mut out = mount_root.clone();
    for seg in rest.split(['\\', '/']).filter(|s| !s.is_empty()) {
        if seg == ".." {
            if out != *mount_root {
                out.pop();
            }
        } else if seg != "." {
            out.push(seg);
        }
    }
    Some(out)
}

/// Resolve a Windows-style drive path (`D:`, `D:\...`, `E:/...`) using the live NeoDesk OS drive registry.
#[must_use]
pub fn resolve_drive_path(text: &str, dirs: &XdgDirs) -> Option<PathBuf> {
    let mut chars = text.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?.to_ascii_uppercase();
    let rest = chars.as_str().strip_prefix(':')?;
    if !(rest.is_empty() || rest.starts_with(['\\', '/'])) {
        return None;
    }
    // Fast O(1) runtime symlink read without scanning mountinfo.
    if let Some(dir) = drive_links_dir(dirs)
        && let Ok(mount_root) = std::fs::read_link(dir.join(letter.to_string()))
    {
        let mut map = BTreeMap::new();
        map.insert(letter, mount_root);
        return resolve_drive_path_with_map(text, &map);
    }
    resolve_drive_path_with_map(text, &active_drive_map(dirs))
}

/// Resolve `text` as a drive-letter path if applicable, otherwise return `PathBuf::from(text)` unchanged.
#[must_use]
pub fn resolve_path_or_original(text: &str, dirs: &XdgDirs) -> PathBuf {
    resolve_drive_path(text, dirs).unwrap_or_else(|| PathBuf::from(text))
}

/// Return `true` if a partition/volume is hidden, firmware/OS-internal, or non-mountable and must be skipped by
/// NeoDesk's automatic mounter.
#[must_use]
pub fn is_hidden_partition(
    fstype: Option<&str>,
    part_type_guid: Option<&str>,
    label: Option<&str>,
    mount_point: Option<&Path>,
    hint_ignore: bool,
) -> bool {
    if hint_ignore {
        return true;
    }
    if let Some(mp) = mount_point
        && SYSTEM_MOUNTS.iter().any(|s| mp == Path::new(s))
    {
        return true;
    }
    let fs_lower = fstype.unwrap_or_default().trim().to_ascii_lowercase();
    if NON_MOUNTABLE_FS.contains(&fs_lower.as_str()) {
        return true;
    }
    if let Some(guid) = part_type_guid {
        let norm = guid.trim().trim_matches(|c| c == '{' || c == '}').to_ascii_lowercase();
        if HIDDEN_GPT_GUIDS.contains(&norm.as_str()) {
            return true;
        }
    }
    if let Some(lbl) = label {
        let norm = lbl.trim().to_ascii_lowercase();
        if !norm.is_empty() && HIDDEN_LABELS.contains(&norm.as_str()) {
            return true;
        }
    }
    false
}

/// File extensions NeoDesk File Explorer can natively mount as virtual drives via `UDisks2` loop devices.
pub const MOUNTABLE_IMAGE_EXTENSIONS: &[&str] = &["iso", "img", "udf", "dmg", "raw", "vhd", "vhdx"];

/// File extensions NeoDesk can flash/clone directly onto a target disk or partition.
pub const WRITABLE_IMAGE_EXTENSIONS: &[&str] = &["iso", "img", "raw", "udf", "dmg"];

/// Return `true` if `path` has a mountable disk-image extension (`.iso`, `.img`, `.udf`, `.dmg`, `.raw`, `.vhd`, `.vhdx`).
#[must_use]
pub fn is_mountable_disk_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| MOUNTABLE_IMAGE_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// Return `true` if `path` has a raw/optical disk-image extension suitable for 1-click writing to a disk.
#[must_use]
pub fn is_writable_disk_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| WRITABLE_IMAGE_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// Return `true` if `device` names a Linux loop block device (`/dev/loop0`, `/dev/loop0p1`, ...).
#[must_use]
pub fn is_loop_device(device: &Path) -> bool {
    device.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
        name.strip_prefix("loop").is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
    })
}

/// Strip any partition suffix from a loop device path (`/dev/loop3p1` → `/dev/loop3`, `/dev/loop3` → `/dev/loop3`).
#[must_use]
pub fn base_loop_device(device: &Path) -> Option<PathBuf> {
    let name = device.file_name()?.to_str()?;
    let rest = name.strip_prefix("loop")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    Some(PathBuf::from(format!("/dev/loop{digits}")))
}

/// If `image_path` is already attached to a `/dev/loopN` device in sysfs, return that base loop device path.
#[must_use]
pub fn find_loop_backing_image(image_path: &Path) -> Option<PathBuf> {
    let target = std::fs::canonicalize(image_path).unwrap_or_else(|_| image_path.to_path_buf());
    for entry in std::fs::read_dir("/sys/block").into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if !name_str.starts_with("loop") {
            continue;
        }
        let Ok(backing) = std::fs::read_to_string(entry.path().join("loop/backing_file")) else {
            continue;
        };
        let backing_trimmed = backing.trim();
        if backing_trimmed.is_empty() {
            continue;
        }
        let backing_path = PathBuf::from(backing_trimmed);
        let backing_canon = std::fs::canonicalize(&backing_path).unwrap_or(backing_path);
        if backing_canon == target {
            return Some(PathBuf::from(format!("/dev/{name_str}")));
        }
    }
    None
}

/// Fast non-recursive top-level scan (bounded to 128 entries) to classify newly plugged removable media for `AutoPlay`.
#[must_use]
pub fn classify_removable_media(mount_point: &Path) -> MediaCategory {
    let Ok(entries) = std::fs::read_dir(mount_point) else {
        return MediaCategory::Files;
    };
    let mut media_count = 0_usize;
    let mut audio_count = 0_usize;
    let mut game_app_count = 0_usize;

    for entry in entries.flatten().take(128) {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name == "dcim" || name == "avchd" || name == "private" {
            return MediaCategory::PhotosAndVideos;
        }
        let ext = Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or_default();
        match ext {
            "jpg" | "jpeg" | "png" | "heic" | "heif" | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "mp4"
            | "mov" | "mkv" | "webm" | "avi" | "mts" => media_count += 1,
            "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" => audio_count += 1,
            "exe" | "msi" | "apk" | "xapk" | "apkm" | "nes" | "sfc" | "smc" | "gba" | "gbc" | "gb" | "nds" | "n64"
            | "z64" | "iso" | "chd" | "rvz" | "nsp" | "xci" => game_app_count += 1,
            _ => {}
        }
    }

    if media_count > 0 && media_count >= audio_count && media_count >= game_app_count {
        MediaCategory::PhotosAndVideos
    } else if audio_count > 0 && audio_count >= game_app_count {
        MediaCategory::Audio
    } else if game_app_count > 0 {
        MediaCategory::GamesAndApps
    } else {
        MediaCategory::Files
    }
}

fn split_dev(rdev: u64) -> (u64, u64) {
    let major = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    (major, minor)
}

fn unescape_mount_field(field: &str) -> String {
    field.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn mounted_uuids() -> BTreeMap<String, PathBuf> {
    let mut by_dev: BTreeMap<(u64, u64), String> = BTreeMap::new();
    for entry in std::fs::read_dir(BY_UUID).into_iter().flatten().flatten() {
        if let Ok(meta) = std::fs::metadata(entry.path()) {
            by_dev.insert(split_dev(meta.rdev()), entry.file_name().to_string_lossy().into_owned());
        }
    }
    let mut out = BTreeMap::new();
    if let Ok(text) = std::fs::read_to_string(MOUNTINFO) {
        for line in text.lines() {
            let Some((before, _)) = line.split_once(" - ") else { continue };
            let fields: Vec<&str> = before.split(' ').collect();
            let Some((maj, min)) = fields.get(2).and_then(|s| s.split_once(':')) else { continue };
            let (Ok(maj), Ok(min)) = (maj.parse::<u64>(), min.parse::<u64>()) else { continue };
            let Some(point) = fields.get(4).map(|s| PathBuf::from(unescape_mount_field(s))) else { continue };
            if let Some(uuid) = by_dev.get(&(maj, min)) {
                out.insert(uuid.clone(), point);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use super::{
        MediaCategory, base_loop_device, classify_removable_media, is_hidden_partition, is_loop_device,
        is_mountable_disk_image, is_writable_disk_image, resolve_drive_path_with_map, sync_drive_links_at,
    };

    #[test]
    fn resolves_windows_drive_paths_case_insensitively_with_both_slashes() {
        let mut map = BTreeMap::new();
        map.insert('C', PathBuf::from("/"));
        map.insert('D', PathBuf::from("/run/media/user/Games"));
        map.insert('E', PathBuf::from("/run/media/user/USB Stick"));

        assert_eq!(resolve_drive_path_with_map("C:", &map), Some(PathBuf::from("/")));
        assert_eq!(resolve_drive_path_with_map("c:\\home\\user", &map), Some(PathBuf::from("/home/user")));
        assert_eq!(resolve_drive_path_with_map("D:", &map), Some(PathBuf::from("/run/media/user/Games")));
        assert_eq!(
            resolve_drive_path_with_map("d:\\Steam\\..\\Saves\\slot1.sav", &map),
            Some(PathBuf::from("/run/media/user/Games/Saves/slot1.sav"))
        );
        assert_eq!(
            resolve_drive_path_with_map("E:/Photos/2026", &map),
            Some(PathBuf::from("/run/media/user/USB Stick/Photos/2026"))
        );
        // Does not escape above mount root on excessive `..`
        assert_eq!(
            resolve_drive_path_with_map("D:\\..\\..\\etc", &map),
            Some(PathBuf::from("/run/media/user/Games/etc"))
        );
        // Rejects unmounted letter and drive-relative form
        assert_eq!(resolve_drive_path_with_map("Z:\\foo", &map), None);
        assert_eq!(resolve_drive_path_with_map("D:relative", &map), None);
        assert_eq!(resolve_drive_path_with_map("/normal/linux/path", &map), None);
    }

    #[test]
    fn filters_hidden_system_partitions_but_keeps_user_data_partitions() {
        // Hidden partitions must be skipped
        assert!(is_hidden_partition(
            Some("vfat"),
            Some("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"),
            Some("EFI"),
            None,
            false
        ));
        assert!(is_hidden_partition(
            Some("ntfs"),
            Some("DE94BBA4-06D1-4D40-A16A-BFD50179D6AC"),
            Some("Recovery"),
            None,
            false
        ));
        assert!(is_hidden_partition(None, Some("E3C9E316-0B5C-4DB8-817D-F92DF00215AE"), None, None, false));
        assert!(is_hidden_partition(Some("swap"), None, None, None, false));
        assert!(is_hidden_partition(Some("apfs"), None, Some("Preboot"), None, false));
        assert!(is_hidden_partition(Some("apfs"), None, Some("VM"), None, false));
        assert!(is_hidden_partition(Some("ext4"), None, Some("Data"), None, true));
        assert!(is_hidden_partition(Some("ext4"), None, Some("Root"), Some(Path::new("/")), false));

        // Normal user data partitions (internal & external) must be automounted
        assert!(!is_hidden_partition(Some("exfat"), None, Some("USB_DRIVE"), None, false));
        assert!(!is_hidden_partition(
            Some("ntfs"),
            Some("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"),
            Some("Windows"),
            None,
            false
        ));
        assert!(!is_hidden_partition(
            Some("ext4"),
            Some("0FC63DAF-8483-4772-8E79-3D69D8477DE4"),
            Some("Games"),
            None,
            false
        ));
        assert!(!is_hidden_partition(Some("apfs"), None, Some("Macintosh HD"), None, false));
        assert!(!is_hidden_partition(Some("btrfs"), None, None, None, false));
    }

    #[test]
    fn sync_drive_links_creates_updates_and_prunes_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        sync_drive_links_at(dir.path(), &[('C', PathBuf::from("/")), ('D', PathBuf::from("/mnt/d1"))]).expect("sync 1");
        assert_eq!(std::fs::read_link(dir.path().join("C")).unwrap(), PathBuf::from("/"));
        assert_eq!(std::fs::read_link(dir.path().join("C:")).unwrap(), PathBuf::from("/"));
        assert_eq!(std::fs::read_link(dir.path().join("D")).unwrap(), PathBuf::from("/mnt/d1"));
        assert_eq!(std::fs::read_link(dir.path().join("D:")).unwrap(), PathBuf::from("/mnt/d1"));

        // Re-sync removing D: and updating E:
        sync_drive_links_at(dir.path(), &[('C', PathBuf::from("/")), ('E', PathBuf::from("/mnt/usb"))])
            .expect("sync 2");
        assert!(!dir.path().join("D").exists());
        assert!(!dir.path().join("D:").exists());
        assert_eq!(std::fs::read_link(dir.path().join("E")).unwrap(), PathBuf::from("/mnt/usb"));
    }

    #[test]
    fn classifies_removable_media_contents_accurately() {
        let cam = tempfile::tempdir().expect("cam");
        std::fs::create_dir(cam.path().join("DCIM")).unwrap();
        assert_eq!(classify_removable_media(cam.path()), MediaCategory::PhotosAndVideos);

        let music = tempfile::tempdir().expect("music");
        std::fs::write(music.path().join("track01.flac"), b"").unwrap();
        assert_eq!(classify_removable_media(music.path()), MediaCategory::Audio);

        let games = tempfile::tempdir().expect("games");
        std::fs::write(games.path().join("setup.exe"), b"").unwrap();
        assert_eq!(classify_removable_media(games.path()), MediaCategory::GamesAndApps);

        let plain = tempfile::tempdir().expect("plain");
        std::fs::write(plain.path().join("notes.txt"), b"hello").unwrap();
        assert_eq!(classify_removable_media(plain.path()), MediaCategory::Files);
    }

    #[test]
    fn recognizes_disk_images_and_loop_devices() {
        assert!(is_mountable_disk_image(Path::new("/tmp/ProPlus2019Retail.img")));
        assert!(is_mountable_disk_image(Path::new("/tmp/neodesk.ISO")));
        assert!(is_mountable_disk_image(Path::new("/tmp/backup.udf")));
        assert!(is_mountable_disk_image(Path::new("/tmp/app.dmg")));
        assert!(is_mountable_disk_image(Path::new("/tmp/disk.vhdx")));
        assert!(!is_mountable_disk_image(Path::new("/tmp/archive.zip")));
        assert!(!is_mountable_disk_image(Path::new("/tmp/setup.exe")));

        assert!(is_writable_disk_image(Path::new("/tmp/neodesk.iso")));
        assert!(is_writable_disk_image(Path::new("/tmp/drive.IMG")));
        assert!(!is_writable_disk_image(Path::new("/tmp/virtual.vhdx")));

        assert!(is_loop_device(Path::new("/dev/loop0")));
        assert!(is_loop_device(Path::new("/dev/loop12p1")));
        assert!(!is_loop_device(Path::new("/dev/loop-control")));
        assert!(!is_loop_device(Path::new("/dev/sda1")));

        assert_eq!(base_loop_device(Path::new("/dev/loop0")), Some(PathBuf::from("/dev/loop0")));
        assert_eq!(base_loop_device(Path::new("/dev/loop14p2")), Some(PathBuf::from("/dev/loop14")));
        assert_eq!(base_loop_device(Path::new("/dev/nvme0n1p1")), None);
    }
}
