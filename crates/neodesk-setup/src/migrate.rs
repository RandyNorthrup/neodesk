// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Cross-OS Migration & Restore Engine for `neodesk-setup`.
//!
//! Discovers Windows OS drives, Windows backups / File History, macOS OS drives, macOS Time
//! Machine backups (HFS+ `Backups.backupdb` & APFS `*.backup`), Linux drives, and encrypted
//! volumes (`BitLocker`, `FileVault` 2, LUKS/LUKS2). Reuses:
//! - [`neodesk_services::disks`] for block-device enumeration (zero duplicate `lsblk` parsing)
//! - [`neodesk_compat_core::recipes`] for Windows app recognition
//! - [`neodesk_compat_core::rom::firmware_dir`] for routing imported console firmware
//! - [`neodesk_core::helper`] for read-only unlock/mount, user creation, and home ownership handoff.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use neodesk_compat_core::ops::inspect_file;
use neodesk_compat_core::pe::{self, Subsystem};
use neodesk_compat_core::prefix::{
    AppManifest, Win32Palette, ensure_isolated_library_link, prefix_dir, render_desktop_entry,
    render_registry_patch_with_dpi, sanitize_app_id, save_manifest, sync_user_folder_links, write_registry_patch,
};
use neodesk_compat_core::recipes;
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::model as theme_model;
use neodesk_core::{config, helper};
use neodesk_services::disks::{self, BlockDevice};

/// Maximum single Windows `Program Files` folder size copied automatically during onboarding (512 MiB).
const MAX_AUTO_IMPORT_WIN_APP_BYTES: u64 = 512 * 1024 * 1024;
/// Windows OS/runtime folders inside `Program Files` that are never user applications.
const IGNORED_WINDOWS_PROGRAM_DIRS: &[&str] = &[
    "common files",
    "internet explorer",
    "microsoft",
    "microsoft.net",
    "microsoft visual studio",
    "modifiablewindowsapps",
    "msbuild",
    "package cache",
    "reference assemblies",
    "uninstall information",
    "windows defender",
    "windows mail",
    "windows media player",
    "windows multimedia platform",
    "windows nt",
    "windows photo viewer",
    "windows portable devices",
    "windows security",
    "windows sidebar",
    "windowsapps",
    "windowspowershell",
];

/// Minimum partition size (256 MiB) considered as a possible OS or backup source.
const MIN_SOURCE_BYTES: u64 = 256 * 1024 * 1024;
/// Bounded traversal cap when estimating profile sizes so huge external drives feel instant.
const MAX_ESTIMATE_FILES: usize = 6_000;
/// Browser cache / crash directories skipped during profile migration (recreated automatically).
const SKIPPED_BROWSER_DIRS: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "DawnCache",
    "ShaderCache",
    "Crashpad",
    "BrowserMetrics",
    "Safe Browsing",
    "cache2",
    "startupCache",
    "thumbnails",
    "minidumps",
];

const WINDOWS_SYSTEM_PROFILES: &[&str] = &[
    "default",
    "default user",
    "default.migrated",
    "public",
    "all users",
    "defaultapppool",
    "wdagutilityaccount",
    "desktop.ini",
];

const MACOS_SYSTEM_PROFILES: &[&str] = &["shared", "guest", ".localized", "deleted users"];

/// What kind of operating system or backup layout was detected on a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Native Windows installation (`Windows/` + `Users/`).
    WindowsOs,
    /// Windows File History or Windows backup archive.
    WindowsBackup,
    /// Native macOS volume (`System/Library/CoreServices` + `Users/`).
    MacOs,
    /// macOS Time Machine backup (`Backups.backupdb` or APFS `*.backup`).
    MacTimeMachine,
    /// Linux or NeoDesk installation (`home/`).
    LinuxOs,
    /// User-chosen folder containing personal data or an OS backup tree.
    CustomFolder,
}

impl SourceKind {
    /// Short human-friendly label for UI display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::WindowsOs => "Windows Drive",
            Self::WindowsBackup => "Windows Backup",
            Self::MacOs => "macOS Drive",
            Self::MacTimeMachine => "macOS Time Machine",
            Self::LinuxOs => "Linux / NeoDesk Drive",
            Self::CustomFolder => "Backup Folder",
        }
    }
}

/// Encryption protection detected on a source partition before it is unlocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionKind {
    /// Unencrypted filesystem.
    None,
    /// Windows `BitLocker` volume (unlockable with 48-digit recovery key or password).
    BitLocker,
    /// macOS APFS encrypted / `FileVault` 2 volume.
    FileVaultApfs,
    /// Legacy macOS HFS+ `CoreStorage` `FileVault` 2 volume.
    FileVaultCoreStorage,
    /// Linux LUKS / LUKS2 encrypted volume.
    Luks,
}

impl EncryptionKind {
    /// Helper argument string passed to `neodesk-helper migrate-unlock`.
    #[must_use]
    pub const fn helper_arg(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::BitLocker => Some("bitlocker"),
            Self::FileVaultApfs => Some("filevault-apfs"),
            Self::FileVaultCoreStorage => Some("filevault-cs"),
            Self::Luks => Some("luks"),
        }
    }

    /// Plain-English hint for the inline unlock field.
    #[must_use]
    pub const fn prompt_hint(self) -> &'static str {
        match self {
            Self::None => "",
            Self::BitLocker => "Enter your 48-digit BitLocker recovery key or BitLocker password",
            Self::FileVaultApfs | Self::FileVaultCoreStorage => {
                "Enter your Mac login password or FileVault recovery key"
            }
            Self::Luks => "Enter your drive encryption passphrase",
        }
    }
}

/// A discovered attached drive, partition, or user-selected backup folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationSource {
    /// Friendly display name shown in the wizard list.
    pub title: String,
    /// Secondary subtitle (device path, capacity, filesystem / lock status).
    pub subtitle: String,
    /// Backing block device path (`/dev/nvme0n1p3`) when discovered via `lsblk`.
    pub device: Option<String>,
    /// Filesystem type reported by `lsblk` (`ntfs`, `apfs`, `BitLocker`, `crypto_LUKS`, ...).
    pub fstype: String,
    /// Existing mount point or user-chosen directory path, if already accessible.
    pub mount_point: Option<PathBuf>,
    /// Whether this source was temporarily mounted by `neodesk-helper` and should be cleaned up.
    pub helper_mount_id: Option<String>,
    /// Detected encryption mechanism.
    pub encryption: EncryptionKind,
    /// Best-guess OS/backup kind before or after inspection.
    pub kind_hint: SourceKind,
    /// Partition capacity in bytes (0 for custom folders).
    pub size_bytes: u64,
}

/// One discovered human user profile inside a mounted OS drive or Time Machine snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredUser {
    /// Original profile folder name on Windows/macOS/Linux (e.g. `"Sarah Smith"`).
    pub source_name: String,
    /// Absolute path to the profile root inside the read-only mount.
    pub source_home: PathBuf,
    /// Suggested sanitized POSIX username if creating a new NeoDesk account.
    pub suggested_username: String,
    /// Detected personal folders present (`Desktop`, `Documents`, `Pictures`, ...).
    pub folders: Vec<String>,
    /// Detected browsers present (`Google Chrome`, `Firefox`, `Safari`, ...).
    pub browsers: Vec<String>,
    /// Detected developer / app settings present (`VS Code`, `SSH Keys`, `OBS Studio`, ...).
    pub app_configs: Vec<String>,
    /// Estimated total bytes of personal files (bounded fast scan).
    pub estimated_bytes: u64,
}

/// A discovered application on the source Windows or macOS drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedApp {
    /// Original application name found on Windows/macOS.
    pub source_name: String,
    /// Verified official Arch package name when a direct native Linux build exists.
    pub native_package: Option<String>,
    /// Human-friendly status note (`"Native NeoDesk app"`, `"Imported directly into NeoDesk Apps"`, etc.).
    pub note: String,
    /// Source application directory on a Windows drive (e.g. `Program Files/Notepad++`) when directly importable.
    pub source_dir: Option<PathBuf>,
    /// Primary Windows GUI executable inside `source_dir` when directly importable into `neodesk-compat`.
    pub primary_exe: Option<PathBuf>,
}

/// Complete inspection snapshot of an unlocked & mounted Windows, macOS, or backup volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedSource {
    /// Detected OS or backup type.
    pub kind: SourceKind,
    /// Effective root directory containing `Users/` (or `home/`) after resolving Time Machine snapshots.
    pub effective_root: PathBuf,
    /// Human-readable description (e.g., `"macOS 15.2 · Time Machine (2026-12-10)"`, `"Windows OS Drive"`).
    pub summary: String,
    /// All discovered human user profiles.
    pub users: Vec<DiscoveredUser>,
    /// Discovered installed applications mapped to native packages or NeoDesk Windows compatibility.
    pub apps: Vec<MatchedApp>,
}

/// Where a discovered backup user's data should be restored on NeoDesk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserDestination {
    /// Restore directly into the currently logged-in NeoDesk account.
    CurrentUser {
        /// Active Linux username.
        username: String,
        /// Active user home directory.
        home: PathBuf,
    },
    /// Create a brand-new local NeoDesk user account and restore into `/home/<username>`.
    CreateNewUser {
        /// Validated lowercase POSIX username.
        username: String,
        /// Display name (`GECOS`).
        full_name: String,
        /// Whether to grant administrator (`wheel`) privileges.
        is_admin: bool,
        /// Optional initial login password (piped strictly over stdin to `neodesk-helper`).
        password: String,
    },
    /// Do not transfer this user profile.
    Skip,
}

/// Per-user transfer plan built from the wizard controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserTransferPlan {
    /// Profile discovered on the source drive.
    pub source: DiscoveredUser,
    /// Chosen destination on NeoDesk.
    pub destination: UserDestination,
}

/// What categories of data to transfer from the selected source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct TransferCategories {
    /// Desktop, Documents, Downloads, Pictures, Music, Videos/Movies, Fonts, Wallpapers.
    pub user_data: bool,
    /// Chrome, Brave, Edge, Vivaldi, Chromium, Firefox, Safari bookmarks.
    pub browser_data: bool,
    /// VS Code, Cursor, SSH, Git, `GnuPG`, Thunderbird, OBS, Blender, GIMP, VLC, Obsidian, `RetroArch`, Game Saves.
    pub app_settings: bool,
    /// Install matched native NeoDesk packages via `neodesk-helper`.
    pub install_native_apps: bool,
}

impl Default for TransferCategories {
    fn default() -> Self {
        Self { user_data: true, browser_data: true, app_settings: true, install_native_apps: true }
    }
}

/// Full migration plan executed when finalizing onboarding (or running `neodesk setup --restore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationPlan {
    /// Selected source metadata.
    pub source: MigrationSource,
    /// Inspected layout and discovered apps.
    pub inspected: InspectedSource,
    /// Per-user destination mappings.
    pub users: Vec<UserTransferPlan>,
    /// Selected categories to restore.
    pub categories: TransferCategories,
}

/// Live progress tick emitted from the background migration thread.
#[derive(Debug, Clone)]
pub struct MigrationProgress {
    /// Fraction `0.0..=1.0`.
    pub fraction: f64,
    /// Friendly human-readable status message.
    pub message: String,
}

/// Final structured outcome written to Desktop summary + `$XDG_STATE_HOME/neodesk/migration-report.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationOutcome {
    /// Number of regular files copied safely.
    pub files_copied: u64,
    /// Total bytes copied.
    pub bytes_copied: u64,
    /// User profiles restored (`source -> target_username`).
    pub users_restored: Vec<String>,
    /// New NeoDesk local accounts created.
    pub users_created: Vec<String>,
    /// Native Linux packages installed via `neodesk-helper`.
    pub apps_installed: Vec<String>,
    /// Windows apps imported directly from `Program Files` into `neodesk-compat` (isolated prefix + Launcher entry).
    pub windows_apps_imported: Vec<String>,
    /// Windows apps recognized as ready to run natively in NeoDesk.
    pub windows_apps_noted: Vec<String>,
    /// Non-fatal warnings (e.g. a locked file or optional app skipped).
    pub warnings: Vec<String>,
    /// Path to the generated Desktop markdown summary, if written.
    pub summary_path: Option<PathBuf>,
}

/// Format bytes cleanly (`1.4 GB`, `512 MB`, `48 KB`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit + 1 < UNITS.len() {
        val /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if val >= 100.0 {
        format!("{val:.0} {}", UNITS[unit])
    } else {
        format!("{val:.1} {}", UNITS[unit])
    }
}

/// Sanitize a Windows or macOS profile name into a valid lowercase POSIX username, avoiding collisions.
#[must_use]
pub fn sanitize_username(raw: &str, existing: &BTreeSet<String>) -> String {
    let mut base: String =
        raw.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).take(24).collect();
    if base.is_empty() || !base.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        base = format!("user{base}");
    }
    if matches!(base.as_str(), "root" | "greeter" | "nobody" | "daemon" | "guest") {
        base = format!("{base}user");
    }
    if !existing.contains(&base) {
        return base;
    }
    for n in 2..=99 {
        let candidate = format!("{base}{n}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base}_migrated")
}

/// Read existing local usernames from `/etc/passwd` (non-fatal if unreadable).
#[must_use]
pub fn existing_system_usernames() -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string("/etc/passwd") else {
        return BTreeSet::new();
    };
    text.lines().filter_map(|line| line.split(':').next()).filter(|u| !u.is_empty()).map(str::to_owned).collect()
}

/// Discover attached Windows, macOS, Time Machine, Linux, and encrypted drives using [`disks::list_block_devices`].
#[must_use]
pub fn discover_attached_sources() -> Vec<MigrationSource> {
    let Ok(devices) = disks::list_block_devices() else {
        return Vec::new();
    };
    detect_sources(&devices)
}

/// Pure classifier turning [`BlockDevice`] trees from `neodesk-services::disks` into selectable [`MigrationSource`]s.
#[must_use]
pub fn detect_sources(devices: &[BlockDevice]) -> Vec<MigrationSource> {
    let mut out = Vec::new();
    for dev in devices {
        collect_sources(dev, dev.model.as_deref(), &mut out);
    }
    out
}

fn collect_sources(dev: &BlockDevice, disk_model: Option<&str>, out: &mut Vec<MigrationSource>) {
    let model = dev.model.as_deref().or(disk_model);
    if !dev.children.is_empty() {
        // Recurse into partitions / crypt mappers; if a LUKS parent already has an unlocked child, prefer the child.
        let has_unlocked_child = dev.children.iter().any(|c| c.fstype.is_some());
        if !(dev.fstype.as_deref() == Some("crypto_LUKS") && has_unlocked_child) {
            for child in &dev.children {
                collect_sources(child, model, out);
            }
            return;
        }
        for child in &dev.children {
            collect_sources(child, model, out);
        }
        return;
    }

    if dev.size_bytes < MIN_SOURCE_BYTES {
        return;
    }
    if matches!(dev.mountpoint.as_deref(), Some("/" | "/boot" | "/boot/efi" | "/efi" | "[SWAP]" | "/var/log" | "/home"))
    {
        return;
    }
    let fstype_raw = dev.fstype.as_deref().unwrap_or("");
    let fs_lower = fstype_raw.to_ascii_lowercase();
    if matches!(fs_lower.as_str(), "" | "swap" | "vfat" | "squashfs" | "iso9660" | "linux_raid_member") {
        return;
    }

    let label = dev.label.as_deref().or(dev.partlabel.as_deref()).unwrap_or("");
    let label_lower = label.to_ascii_lowercase();
    let (encryption, kind_hint) = classify_partition(&fs_lower, &label_lower, dev.mountpoint.as_deref());

    let display_label = if !label.is_empty() {
        label.to_owned()
    } else if let Some(m) = model {
        m.to_owned()
    } else {
        dev.name.clone()
    };
    let lock_badge = if encryption == EncryptionKind::None { "" } else { " (Locked)" };
    let title = format!("{} — {display_label}{lock_badge}", kind_hint.label());
    let mount_note = dev.mountpoint.as_deref().map_or_else(
        || {
            if encryption == EncryptionKind::None {
                "Ready to inspect".to_owned()
            } else {
                "Encrypted — unlock with key".to_owned()
            }
        },
        |mp| format!("Mounted at {mp}"),
    );
    let subtitle = format!("{} · {} · {} · {mount_note}", dev.path, format_bytes(dev.size_bytes), fstype_raw);

    out.push(MigrationSource {
        title,
        subtitle,
        device: Some(dev.path.clone()),
        fstype: fstype_raw.to_owned(),
        mount_point: dev.mountpoint.as_ref().map(PathBuf::from),
        helper_mount_id: None,
        encryption,
        kind_hint,
        size_bytes: dev.size_bytes,
    });
}

fn classify_partition(fs_lower: &str, label_lower: &str, mountpoint: Option<&str>) -> (EncryptionKind, SourceKind) {
    if fs_lower == "bitlocker" || label_lower.contains("bitlocker") {
        return (EncryptionKind::BitLocker, SourceKind::WindowsOs);
    }
    if fs_lower == "crypto_luks" {
        return (EncryptionKind::Luks, SourceKind::LinuxOs);
    }
    if fs_lower == "apfs" {
        let enc = if mountpoint.is_none() && (label_lower.contains("filevault") || label_lower.contains("macintosh")) {
            EncryptionKind::FileVaultApfs
        } else {
            EncryptionKind::None
        };
        let kind = if label_lower.contains("time machine") || label_lower.contains("backups") {
            SourceKind::MacTimeMachine
        } else {
            SourceKind::MacOs
        };
        return (enc, kind);
    }
    if fs_lower == "apple_core_storage" || label_lower.contains("corestorage") {
        return (EncryptionKind::FileVaultCoreStorage, SourceKind::MacOs);
    }
    if fs_lower == "hfsplus" || fs_lower == "hfs" {
        let kind = if label_lower.contains("time machine") || label_lower.contains("backup") {
            SourceKind::MacTimeMachine
        } else {
            SourceKind::MacOs
        };
        return (EncryptionKind::None, kind);
    }
    if fs_lower == "ntfs" || fs_lower == "ntfs3" || fs_lower == "exfat" {
        let kind = if label_lower.contains("backup") || label_lower.contains("history") {
            SourceKind::WindowsBackup
        } else {
            SourceKind::WindowsOs
        };
        return (EncryptionKind::None, kind);
    }
    (EncryptionKind::None, SourceKind::LinuxOs)
}

/// Build a [`MigrationSource`] from a user-selected mounted folder or external backup directory.
#[must_use]
pub fn source_from_folder(path: PathBuf) -> MigrationSource {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    MigrationSource {
        title: format!("Backup Folder — {name}"),
        subtitle: path.display().to_string(),
        device: None,
        fstype: "dir".to_owned(),
        mount_point: Some(path),
        helper_mount_id: None,
        encryption: EncryptionKind::None,
        kind_hint: SourceKind::CustomFolder,
        size_bytes: 0,
    }
}

/// Mount an unencrypted partition read-only through `neodesk-helper` and update `source.mount_point`.
///
/// # Errors
/// Returns a user-friendly error if authorization or read-only mounting fails.
pub fn mount_source_readonly(source: &mut MigrationSource) -> Result<PathBuf, String> {
    if let Some(ref existing) = source.mount_point {
        return Ok(existing.clone());
    }
    let Some(ref device) = source.device else {
        return Err("No drive or backup folder selected.".to_owned());
    };
    disks::validate_device_path(device)?;
    let fstype = if source.fstype.is_empty() { "auto" } else { source.fstype.as_str() };
    let out = helper::ask_output(
        &["migrate-mount", device, fstype],
        "could not mount source drive read-only",
        &helper::run_status,
    )
    .map_err(|e| e.0)?;
    let mp = PathBuf::from(out.trim());
    source.helper_mount_id = mp.file_name().map(|n| n.to_string_lossy().into_owned());
    source.mount_point = Some(mp.clone());
    Ok(mp)
}

/// Unlock an encrypted `BitLocker`, `FileVault`, or LUKS drive read-only through `neodesk-helper` (key via stdin).
///
/// # Errors
/// Returns a clear user-facing error if the key is wrong, driver is missing, or Polkit was cancelled.
pub fn unlock_source_readonly(
    source: &mut MigrationSource,
    recovery_key_or_passphrase: &str,
) -> Result<PathBuf, String> {
    let Some(ref device) = source.device else {
        return Err("No encrypted drive selected.".to_owned());
    };
    let Some(kind_arg) = source.encryption.helper_arg() else {
        return mount_source_readonly(source);
    };
    disks::validate_device_path(device)?;
    let trimmed = recovery_key_or_passphrase.trim();
    if trimmed.is_empty() {
        return Err("Enter your recovery key or password to unlock this drive.".to_owned());
    }
    let payload = format!("{trimmed}\n");
    let out = helper::ask_output_with_stdin(
        &["migrate-unlock", device, kind_arg],
        payload.as_bytes(),
        "could not unlock encrypted drive",
    )
    .map_err(|e| e.0)?;
    let mp = PathBuf::from(out.trim());
    source.helper_mount_id = mp.file_name().map(|n| n.to_string_lossy().into_owned());
    source.mount_point = Some(mp.clone());
    Ok(mp)
}

/// Cleanly unmount and close any temporary read-only mount created by `neodesk-helper`.
pub fn cleanup_helper_mount(source: &MigrationSource) {
    if let Some(ref mount_id) = source.helper_mount_id {
        let _ = helper::ask(&["migrate-cleanup", mount_id], "cleanup temporary mount", &helper::run_status);
    }
}

/// Inspect a mounted OS drive, Time Machine backup, Windows File History, or folder for users and apps.
#[must_use]
pub fn inspect_mounted_root(mount_root: &Path) -> InspectedSource {
    let existing_users = existing_system_usernames();

    // 1. Classic HFS+ Time Machine (`Backups.backupdb/<MacName>/Latest/<Volume>`).
    if let Some((root, snap_label)) = resolve_hfs_time_machine(mount_root) {
        return build_macos_inspection(&root, SourceKind::MacTimeMachine, Some(snap_label), &existing_users);
    }

    // 2. Modern APFS Time Machine (`YYYY-MM-DD-HHMMSS.backup/<Volume>` or `.previous`).
    if let Some((root, snap_label)) = resolve_apfs_time_machine(mount_root) {
        return build_macos_inspection(&root, SourceKind::MacTimeMachine, Some(snap_label), &existing_users);
    }

    // 3. Windows File History (`FileHistory/<user>/<pc>/Data/C/Users/<user>`).
    if let Some(fh_users) = resolve_windows_file_history(mount_root, &existing_users) {
        return InspectedSource {
            kind: SourceKind::WindowsBackup,
            effective_root: mount_root.to_path_buf(),
            summary: format!("Windows File History Backup · {} user(s) found", fh_users.len()),
            users: fh_users,
            apps: Vec::new(),
        };
    }

    // 4. macOS OS drive (`System/Library/CoreServices` or `Applications` + `Users`).
    if mount_root.join("System/Library/CoreServices").is_dir()
        || (mount_root.join("Users").is_dir() && mount_root.join("Applications").is_dir())
    {
        return build_macos_inspection(mount_root, SourceKind::MacOs, None, &existing_users);
    }

    // 5. Windows OS drive (`Windows/` + `Users/`, or `Users/` with `AppData` inside).
    let has_windows_dir = find_child_ci(mount_root, "Windows").is_some_and(|p| p.is_dir());
    let users_dir = find_child_ci(mount_root, "Users");
    if has_windows_dir || users_dir.as_ref().is_some_and(|u| contains_windows_user_profile(u)) {
        return build_windows_inspection(mount_root, has_windows_dir, &existing_users);
    }

    // 6. Linux / NeoDesk drive (`home/`).
    if mount_root.join("home").is_dir() {
        let users = scan_linux_users(&mount_root.join("home"), &existing_users);
        return InspectedSource {
            kind: SourceKind::LinuxOs,
            effective_root: mount_root.to_path_buf(),
            summary: format!("Linux / NeoDesk Drive · {} user(s) found", users.len()),
            users,
            apps: Vec::new(),
        };
    }

    // 7. Generic user folder backup (e.g., user copied their own profile directly into a folder).
    let single = inspect_user_profile(
        mount_root.file_name().map_or("Backup", |n| n.to_str().unwrap_or("Backup")),
        mount_root,
        SourceKind::CustomFolder,
        &existing_users,
    );
    InspectedSource {
        kind: SourceKind::CustomFolder,
        effective_root: mount_root.to_path_buf(),
        summary: "Custom Backup Folder".to_owned(),
        users: vec![single],
        apps: Vec::new(),
    }
}

fn resolve_hfs_time_machine(root: &Path) -> Option<(PathBuf, String)> {
    let db = root.join("Backups.backupdb");
    if !db.is_dir() {
        return None;
    }
    let mac_dirs: Vec<PathBuf> =
        fs::read_dir(&db).ok()?.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    for mac in mac_dirs {
        let mac_name = mac.file_name()?.to_string_lossy().into_owned();
        let latest = mac.join("Latest");
        let snapshot_dir = if latest.is_dir() {
            latest
        } else {
            let mut snaps: Vec<PathBuf> =
                fs::read_dir(&mac).ok()?.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
            snaps.sort();
            snaps.pop()?
        };
        let snap_name = snapshot_dir.file_name()?.to_string_lossy().into_owned();
        if let Some(vol) = pick_macos_volume_child(&snapshot_dir) {
            return Some((vol, format!("{mac_name} ({snap_name})")));
        }
    }
    None
}

fn resolve_apfs_time_machine(root: &Path) -> Option<(PathBuf, String)> {
    let mut backups: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".backup") || n.ends_with(".previous"))
        })
        .collect();
    backups.sort();
    while let Some(snap) = backups.pop() {
        let snap_name = snap.file_name()?.to_string_lossy().into_owned();
        if let Some(vol) = pick_macos_volume_child(&snap) {
            return Some((vol, snap_name));
        }
    }
    None
}

fn pick_macos_volume_child(snapshot_dir: &Path) -> Option<PathBuf> {
    if snapshot_dir.join("Users").is_dir() {
        return Some(snapshot_dir.to_path_buf());
    }
    let entries = fs::read_dir(snapshot_dir).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let p = entry.path();
        if p.is_dir() && p.join("Users").is_dir() {
            return Some(p);
        }
    }
    None
}

fn resolve_windows_file_history(root: &Path, existing_users: &BTreeSet<String>) -> Option<Vec<DiscoveredUser>> {
    let fh = find_child_ci(root, "FileHistory")?;
    if !fh.is_dir() {
        return None;
    }
    let mut users = Vec::new();
    for user_entry in fs::read_dir(&fh).ok()?.filter_map(Result::ok) {
        let user_dir = user_entry.path();
        if !user_dir.is_dir() {
            continue;
        }
        for host_entry in fs::read_dir(&user_dir).ok().into_iter().flatten().filter_map(Result::ok) {
            let candidate = host_entry.path().join("Data").join("C").join("Users");
            if let Some(users_dir) = find_existing_ci_chain(&host_entry.path(), &["Data", "C", "Users"])
                .or_else(|| candidate.is_dir().then_some(candidate))
            {
                users.extend(scan_windows_users(&users_dir, existing_users));
            }
        }
    }
    (!users.is_empty()).then_some(users)
}

fn build_macos_inspection(
    root: &Path,
    kind: SourceKind,
    snap_label: Option<String>,
    existing_users: &BTreeSet<String>,
) -> InspectedSource {
    let version = read_macos_version(root);
    let users =
        if root.join("Users").is_dir() { scan_macos_users(&root.join("Users"), existing_users) } else { Vec::new() };
    let apps = scan_macos_apps(root, &users);
    let mut summary = match version {
        Some(v) => format!("macOS {v}"),
        None => kind.label().to_owned(),
    };
    if let Some(snap) = snap_label {
        let _ = write!(summary, " · Time Machine {snap}");
    }
    let _ = write!(summary, " · {} user(s), {} app(s) detected", users.len(), apps.len());
    InspectedSource { kind, effective_root: root.to_path_buf(), summary, users, apps }
}

fn build_windows_inspection(root: &Path, has_windows_dir: bool, existing_users: &BTreeSet<String>) -> InspectedSource {
    let kind = if has_windows_dir { SourceKind::WindowsOs } else { SourceKind::WindowsBackup };
    let users = find_child_ci(root, "Users")
        .filter(|p| p.is_dir())
        .map_or_else(Vec::new, |u| scan_windows_users(&u, existing_users));
    let apps = scan_windows_apps(root, &users);
    let summary = format!("{} · {} user(s), {} app(s) detected", kind.label(), users.len(), apps.len());
    InspectedSource { kind, effective_root: root.to_path_buf(), summary, users, apps }
}

fn read_macos_version(root: &Path) -> Option<String> {
    let plist = root.join("System/Library/CoreServices/SystemVersion.plist");
    let text = fs::read_to_string(plist).ok()?;
    let key_idx = text.find("<key>ProductVersion</key>")?;
    let after = &text[key_idx..];
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")?;
    let ver = after[start..start + end].trim();
    (!ver.is_empty()).then(|| ver.to_owned())
}

fn contains_windows_user_profile(users_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(users_dir) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|e| {
        let p = e.path();
        p.is_dir() && find_child_ci(&p, "AppData").is_some_and(|a| a.is_dir())
    })
}

fn scan_windows_users(users_dir: &Path, existing: &BTreeSet<String>) -> Vec<DiscoveredUser> {
    let Ok(entries) = fs::read_dir(users_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if WINDOWS_SYSTEM_PROFILES.contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        out.push(inspect_user_profile(&name, &path, SourceKind::WindowsOs, existing));
    }
    out.sort_by(|a, b| a.source_name.cmp(&b.source_name));
    out
}

fn scan_macos_users(users_dir: &Path, existing: &BTreeSet<String>) -> Vec<DiscoveredUser> {
    let Ok(entries) = fs::read_dir(users_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || MACOS_SYSTEM_PROFILES.contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        out.push(inspect_user_profile(&name, &path, SourceKind::MacOs, existing));
    }
    out.sort_by(|a, b| a.source_name.cmp(&b.source_name));
    out
}

fn scan_linux_users(home_dir: &Path, existing: &BTreeSet<String>) -> Vec<DiscoveredUser> {
    let Ok(entries) = fs::read_dir(home_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "lost+found" {
            continue;
        }
        out.push(inspect_user_profile(&name, &path, SourceKind::LinuxOs, existing));
    }
    out.sort_by(|a, b| a.source_name.cmp(&b.source_name));
    out
}

fn inspect_user_profile(name: &str, home: &Path, kind: SourceKind, existing: &BTreeSet<String>) -> DiscoveredUser {
    let mut folders = Vec::new();
    let mut estimated_bytes = 0_u64;
    let mut remaining_budget = MAX_ESTIMATE_FILES;
    for &(src, label) in &[
        ("Desktop", "Desktop"),
        ("Documents", "Documents"),
        ("Downloads", "Downloads"),
        ("Pictures", "Pictures"),
        ("Music", "Music"),
        ("Videos", "Videos"),
        ("Movies", "Videos"),
    ] {
        if let Some(p) = find_child_ci(home, src).filter(|p| p.is_dir()) {
            if !folders.iter().any(|f| f == label) {
                folders.push(label.to_owned());
            }
            estimated_bytes = estimated_bytes.saturating_add(bounded_dir_bytes(&p, &mut remaining_budget));
        }
    }

    let browsers: Vec<String> =
        browser_mappings(kind, home).into_iter().filter(|m| m.src.exists()).map(|m| m.label.to_owned()).collect();

    let app_configs: Vec<String> =
        app_setting_mappings(kind, home).into_iter().filter(|m| m.src.exists()).map(|m| m.label.to_owned()).collect();

    DiscoveredUser {
        source_name: name.to_owned(),
        source_home: home.to_path_buf(),
        suggested_username: sanitize_username(name, existing),
        folders,
        browsers,
        app_configs,
        estimated_bytes,
    }
}

/// Curated cross-OS app name substring -> verified official Arch package name.
const NATIVE_APP_MAP: &[(&str, &str)] = &[
    ("firefox", "firefox"),
    ("google chrome", "google-chrome"),
    ("chromium", "chromium"),
    ("brave", "brave-bin"),
    ("visual studio code", "code"),
    ("vs code", "code"),
    ("discord", "discord"),
    ("steam", "steam"),
    ("obs studio", "obs-studio"),
    ("obs", "obs-studio"),
    ("vlc", "vlc"),
    ("blender", "blender"),
    ("gimp", "gimp"),
    ("inkscape", "inkscape"),
    ("krita", "krita"),
    ("audacity", "audacity"),
    ("libreoffice", "libreoffice-fresh"),
    ("thunderbird", "thunderbird"),
    ("telegram", "telegram-desktop"),
    ("signal", "signal-desktop"),
    ("bitwarden", "bitwarden"),
    ("keepassxc", "keepassxc"),
    ("obsidian", "obsidian"),
    ("lutris", "lutris"),
    ("retroarch", "retroarch"),
    ("kitty", "kitty"),
    ("wireshark", "wireshark-qt"),
    ("docker", "docker"),
    ("git", "git"),
    ("filezilla", "filezilla"),
    ("handbrake", "handbrake"),
    ("qbittorrent", "qbittorrent"),
    ("mpv", "mpv"),
    ("calibre", "calibre"),
    ("darktable", "darktable"),
    ("shotcut", "shotcut"),
    ("kdenlive", "kdenlive"),
    ("spotify", "spotify-launcher"),
    ("zed", "zed"),
    ("neovim", "neovim"),
    ("tailscale", "tailscale"),
    ("syncthing", "syncthing"),
    ("nextcloud", "nextcloud-client"),
    ("virtualbox", "virtualbox"),
    ("ghidra", "ghidra"),
];

fn match_app_name(raw_name: &str, is_windows: bool) -> Option<MatchedApp> {
    let lower = raw_name.to_ascii_lowercase();
    for &(needle, pkg) in NATIVE_APP_MAP {
        if lower.contains(needle) {
            // Only offer official repo packages guaranteed installable via `neodesk-helper install-package`.
            if pkg.ends_with("-bin") {
                return Some(MatchedApp {
                    source_name: raw_name.to_owned(),
                    native_package: None,
                    note: "Available in NeoDesk App Store".to_owned(),
                    source_dir: None,
                    primary_exe: None,
                });
            }
            return Some(MatchedApp {
                source_name: raw_name.to_owned(),
                native_package: Some(pkg.to_owned()),
                note: format!("Native NeoDesk package ({pkg})"),
                source_dir: None,
                primary_exe: None,
            });
        }
    }
    if is_windows {
        let synthetic_exe = format!("{raw_name}.exe");
        if let Some(recipe) = recipes::match_recipe(&synthetic_exe) {
            return Some(MatchedApp {
                source_name: raw_name.to_owned(),
                native_package: None,
                note: format!("{} — supported natively in NeoDesk", recipe.display_name),
                source_dir: None,
                primary_exe: None,
            });
        }
    }
    None
}

fn is_ignored_windows_program_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IGNORED_WINDOWS_PROGRAM_DIRS.iter().any(|ignored| lower == *ignored || lower.starts_with("microsoft "))
}

fn is_helper_exe_name(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    lower.starts_with("unins")
        || lower.contains("uninstall")
        || lower.contains("updater")
        || lower.contains("update")
        || lower.contains("crash")
        || lower.contains("helper")
        || lower.contains("setup")
        || lower.contains("redist")
        || lower.ends_with("svc")
}

/// Find the primary GUI Windows executable inside an installed `Program Files/<App>` directory
/// (checking top level and common one-level subdirs like `bin/` or `app/`).
fn find_primary_windows_exe(app_dir: &Path, folder_name: &str) -> Option<PathBuf> {
    let mut scan_dirs = vec![app_dir.to_path_buf()];
    if let Ok(entries) = fs::read_dir(app_dir) {
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_dir() {
                scan_dirs.push(p);
            }
        }
    }
    let norm_folder: String =
        folder_name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
    let mut best: Option<(i32, u64, PathBuf)> = None;
    for dir in scan_dirs {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if !p.is_file() || !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
            if is_helper_exe_name(stem) {
                continue;
            }
            let Ok(pe_info) = pe::inspect_path(&p) else { continue };
            if pe_info.subsystem != Subsystem::Gui {
                continue;
            }
            let norm_stem: String =
                stem.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
            let mut score = if dir == app_dir { 10 } else { 5 };
            if !norm_folder.is_empty()
                && (norm_stem == norm_folder || norm_folder.contains(&norm_stem) || norm_stem.contains(&norm_folder))
            {
                score += 20;
            }
            let size = fs::metadata(&p).map_or(0, |m| m.len());
            if best.as_ref().is_none_or(|(bs, bsz, _)| (score, size) > (*bs, *bsz)) {
                best = Some((score, size, p));
            }
        }
    }
    best.map(|(_, _, path)| path)
}

fn dir_bytes_within_limit(root: &Path, limit: u64) -> Option<u64> {
    let mut total = 0_u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
                if total > limit {
                    return None;
                }
            }
        }
    }
    Some(total)
}

fn import_windows_app_into_compat(
    dirs: &XdgDirs,
    display_name: &str,
    src_dir: &Path,
    src_exe: &Path,
    outcome: &mut MigrationOutcome,
) -> Result<String, String> {
    if dir_bytes_within_limit(src_dir, MAX_AUTO_IMPORT_WIN_APP_BYTES).is_none() {
        return Err(format!("exceeds {} MiB auto-import cap", MAX_AUTO_IMPORT_WIN_APP_BYTES / (1024 * 1024)));
    }
    let rel_exe = src_exe.strip_prefix(src_dir).map_err(|_| "executable outside app folder".to_owned())?;
    let app_id = sanitize_app_id(display_name);
    let pfx_root = prefix_dir(dirs, &app_id);
    ensure_isolated_library_link(&pfx_root).map_err(|err| format!("prepare isolated prefix: {err}"))?;
    sync_user_folder_links(&pfx_root, &dirs.home);

    let dst_app_dir = pfx_root.join("app");
    copy_mapping_safely(src_dir, &dst_app_dir, &[], outcome);
    let copied_exe = dst_app_dir.join(rel_exe);
    if !copied_exe.is_file() {
        return Err("primary executable could not be copied".to_owned());
    }

    let inspection = inspect_file(&copied_exe)?;
    let plan = inspection
        .runtime_plan
        .clone()
        .unwrap_or_else(|| pe::synthesize_runtime_plan(None, inspection.recipe, display_name));
    let palette = config::load(&dirs.config_file())
        .ok()
        .and_then(|cfg| theme_model::builtin(&cfg.appearance.theme).ok())
        .or_else(|| theme_model::builtin("rose-gold").ok())
        .map(|t| Win32Palette::from_theme(&t));
    let reg = render_registry_patch_with_dpi(plan.driver, palette, 96);
    write_registry_patch(&pfx_root.join("neodesk.reg"), &reg).map_err(|err| format!("write neodesk.reg: {err}"))?;

    let icon_path = inspection.icon.as_ref().filter(|ic| ic.is_png).and_then(|ic| {
        let icon_dir = dirs.data_home.join("icons").join("hicolor").join("256x256").join("apps");
        fs::create_dir_all(&icon_dir).ok()?;
        let dest = icon_dir.join(format!("neodesk-win-{app_id}.png"));
        fs::write(&dest, &ic.bytes).ok()?;
        Some(dest)
    });

    let apps_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&apps_dir).map_err(|err| format!("create applications dir: {err}"))?;
    let desktop_path = apps_dir.join(format!("neodesk-win-{app_id}.desktop"));

    let dll_overrides: BTreeMap<String, String> = plan.dll_overrides.clone();
    let manifest = AppManifest {
        app_id: app_id.clone(),
        name: display_name.to_owned(),
        executable: copied_exe.to_string_lossy().into_owned(),
        args: plan.extra_args,
        engine: plan.engine,
        driver: plan.driver,
        dll_overrides,
        desktop_entry: Some(desktop_path.clone()),
        icon_path,
        umu_id: plan.umu_id,
        runtime_verbs: plan.runtime_verbs,
        working_dir: copied_exe.parent().map(Path::to_path_buf),
        is_game: plan.is_game,
        realtime_audio: plan.realtime_audio,
        ..AppManifest::default()
    };
    fs::write(&desktop_path, render_desktop_entry(&manifest)).map_err(|err| format!("write .desktop: {err}"))?;
    save_manifest(&pfx_root, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    Ok(app_id)
}

fn scan_windows_apps(root: &Path, users: &[DiscoveredUser]) -> Vec<MatchedApp> {
    let mut dirs = Vec::new();
    for top in ["Program Files", "Program Files (x86)"] {
        if let Some(d) = find_child_ci(root, top).filter(|p| p.is_dir()) {
            dirs.push(d);
        }
    }
    for u in users {
        if let Some(d) = find_existing_ci_chain(&u.source_home, &["AppData", "Local", "Programs"]) {
            dirs.push(d);
        }
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let app_path = entry.path();
            if !app_path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_ignored_windows_program_dir(&name) {
                continue;
            }
            let matched = if let Some(mut m) = match_app_name(&name, true) {
                if m.native_package.is_none()
                    && let Some(exe) = find_primary_windows_exe(&app_path, &name)
                {
                    m.source_dir = Some(app_path);
                    m.primary_exe = Some(exe);
                    m.note.clear();
                    m.note.push_str("Imported directly into NeoDesk Apps & Launcher");
                }
                Some(m)
            } else {
                find_primary_windows_exe(&app_path, &name).map(|exe| MatchedApp {
                    source_name: name.clone(),
                    native_package: None,
                    note: "Imported directly into NeoDesk Apps & Launcher".to_owned(),
                    source_dir: Some(app_path),
                    primary_exe: Some(exe),
                })
            };
            if let Some(m) = matched
                && seen.insert(m.source_name.to_ascii_lowercase())
            {
                out.push(m);
            }
        }
    }
    out.sort_by(|a, b| a.source_name.cmp(&b.source_name));
    out
}

fn scan_macos_apps(root: &Path, users: &[DiscoveredUser]) -> Vec<MatchedApp> {
    let mut dirs = vec![root.join("Applications")];
    for u in users {
        dirs.push(u.source_home.join("Applications"));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".app") else { continue };
            if let Some(matched) = match_app_name(stem, false)
                && seen.insert(matched.source_name.to_ascii_lowercase())
            {
                out.push(matched);
            }
        }
    }
    out.sort_by(|a, b| a.source_name.cmp(&b.source_name));
    out
}

struct CopyMapping {
    label: &'static str,
    src: PathBuf,
    dst_rel: PathBuf,
    skip_dirs: &'static [&'static str],
    post_action: PostCopyAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostCopyAction {
    None,
    SshPermissions,
    GpgPermissions,
    FirefoxProfilesIni,
    SafariBookmarksHtml,
    SyncConsoleFirmware,
}

fn personal_folder_mappings(kind: SourceKind, src_home: &Path) -> Vec<CopyMapping> {
    let mut out = Vec::new();
    let pairs: &[(&str, &str, &str)] = &[
        ("Desktop", "Desktop", "Desktop"),
        ("Documents", "Documents", "Documents"),
        ("Downloads", "Downloads", "Downloads"),
        ("Pictures", "Pictures", "Pictures"),
        ("Music", "Music", "Music"),
        ("Videos", "Videos", "Videos"),
        ("Movies", "Videos", "Videos"),
        ("Saved Games", "Saved Games", "Saved Games"),
        ("Public", "Public", "Public"),
        ("Templates", "Templates", "Templates"),
    ];
    for &(src_name, dst_name, label) in pairs {
        if let Some(p) = find_child_ci(src_home, src_name).filter(|p| p.is_dir()) {
            out.push(CopyMapping {
                label,
                src: p,
                dst_rel: PathBuf::from(dst_name),
                skip_dirs: &[],
                post_action: PostCopyAction::None,
            });
        }
    }
    // Windows 10/11 OneDrive Known Folder Move frequently redirects Desktop, Documents, and Pictures
    // under `Users/<name>/OneDrive/<Folder>` while leaving the top-level folders empty. Merge those
    // cleanly into NeoDesk's exact standard home folders too.
    if matches!(kind, SourceKind::WindowsOs | SourceKind::WindowsBackup)
        && let Some(onedrive) = find_child_ci(src_home, "OneDrive").filter(|p| p.is_dir())
    {
        for &(sub, dst, label) in &[
            ("Desktop", "Desktop", "OneDrive Desktop"),
            ("Documents", "Documents", "OneDrive Documents"),
            ("Pictures", "Pictures", "OneDrive Pictures"),
            ("Music", "Music", "OneDrive Music"),
            ("Videos", "Videos", "OneDrive Videos"),
        ] {
            if let Some(p) = find_child_ci(&onedrive, sub).filter(|p| p.is_dir()) {
                out.push(CopyMapping {
                    label,
                    src: p,
                    dst_rel: PathBuf::from(dst),
                    skip_dirs: &[],
                    post_action: PostCopyAction::None,
                });
            }
        }
    }
    // User-installed Fonts.
    let fonts = match kind {
        SourceKind::WindowsOs | SourceKind::WindowsBackup => {
            find_existing_ci_chain(src_home, &["AppData", "Local", "Microsoft", "Windows", "Fonts"])
        }
        SourceKind::MacOs | SourceKind::MacTimeMachine => find_existing_ci_chain(src_home, &["Library", "Fonts"]),
        SourceKind::LinuxOs | SourceKind::CustomFolder => {
            Some(src_home.join(".local/share/fonts")).filter(|p| p.is_dir())
        }
    };
    if let Some(p) = fonts {
        out.push(CopyMapping {
            label: "Fonts",
            src: p,
            dst_rel: PathBuf::from(".local/share/fonts"),
            skip_dirs: &[],
            post_action: PostCopyAction::None,
        });
    }
    // Windows Desktop wallpaper cache -> Pictures/Wallpapers/Imported.
    if matches!(kind, SourceKind::WindowsOs | SourceKind::WindowsBackup)
        && let Some(p) =
            find_existing_ci_chain(src_home, &["AppData", "Roaming", "Microsoft", "Windows", "Themes", "CachedFiles"])
    {
        out.push(CopyMapping {
            label: "Wallpapers",
            src: p,
            dst_rel: PathBuf::from("Pictures/Wallpapers/Imported"),
            skip_dirs: &[],
            post_action: PostCopyAction::None,
        });
    }
    out
}

fn push_chain_mappings(
    out: &mut Vec<CopyMapping>,
    src_home: &Path,
    specs: &[(&'static str, &[&str], &'static str, PostCopyAction)],
    skip_dirs: &'static [&'static str],
) {
    for &(label, chain, dst, post_action) in specs {
        if let Some(p) = find_existing_ci_chain(src_home, chain) {
            out.push(CopyMapping { label, src: p, dst_rel: PathBuf::from(dst), skip_dirs, post_action });
        }
    }
}

fn push_rel_mappings(
    out: &mut Vec<CopyMapping>,
    src_home: &Path,
    specs: &[(&'static str, &'static str)],
    skip_dirs: &'static [&'static str],
    dirs_only: bool,
) {
    for &(label, rel) in specs {
        let p = src_home.join(rel);
        if (dirs_only && p.is_dir()) || (!dirs_only && p.exists()) {
            out.push(CopyMapping {
                label,
                src: p,
                dst_rel: PathBuf::from(rel),
                skip_dirs,
                post_action: PostCopyAction::None,
            });
        }
    }
}

type ChainSpec = (&'static str, &'static [&'static str], &'static str, PostCopyAction);

const WIN_BROWSERS: &[ChainSpec] = &[
    (
        "Google Chrome",
        &["AppData", "Local", "Google", "Chrome", "User Data"],
        ".config/google-chrome",
        PostCopyAction::None,
    ),
    (
        "Brave",
        &["AppData", "Local", "BraveSoftware", "Brave-Browser", "User Data"],
        ".config/BraveSoftware/Brave-Browser",
        PostCopyAction::None,
    ),
    (
        "Microsoft Edge",
        &["AppData", "Local", "Microsoft", "Edge", "User Data"],
        ".config/microsoft-edge",
        PostCopyAction::None,
    ),
    ("Vivaldi", &["AppData", "Local", "Vivaldi", "User Data"], ".config/vivaldi", PostCopyAction::None),
    ("Chromium", &["AppData", "Local", "Chromium", "User Data"], ".config/chromium", PostCopyAction::None),
    (
        "Mozilla Firefox",
        &["AppData", "Roaming", "Mozilla", "Firefox"],
        ".mozilla/firefox",
        PostCopyAction::FirefoxProfilesIni,
    ),
];

const MAC_BROWSERS: &[ChainSpec] = &[
    (
        "Google Chrome",
        &["Library", "Application Support", "Google", "Chrome"],
        ".config/google-chrome",
        PostCopyAction::None,
    ),
    (
        "Brave",
        &["Library", "Application Support", "BraveSoftware", "Brave-Browser"],
        ".config/BraveSoftware/Brave-Browser",
        PostCopyAction::None,
    ),
    (
        "Microsoft Edge",
        &["Library", "Application Support", "Microsoft Edge"],
        ".config/microsoft-edge",
        PostCopyAction::None,
    ),
    ("Vivaldi", &["Library", "Application Support", "Vivaldi"], ".config/vivaldi", PostCopyAction::None),
    ("Chromium", &["Library", "Application Support", "Chromium"], ".config/chromium", PostCopyAction::None),
    (
        "Mozilla Firefox",
        &["Library", "Application Support", "Firefox"],
        ".mozilla/firefox",
        PostCopyAction::FirefoxProfilesIni,
    ),
];

const WIN_APP_SETTINGS: &[ChainSpec] = &[
    ("VS Code", &["AppData", "Roaming", "Code", "User"], ".config/Code/User", PostCopyAction::None),
    ("Cursor", &["AppData", "Roaming", "Cursor", "User"], ".config/Cursor/User", PostCopyAction::None),
    ("GnuPG Keys", &["AppData", "Roaming", "gnupg"], ".gnupg", PostCopyAction::GpgPermissions),
    ("Thunderbird Mail", &["AppData", "Roaming", "Thunderbird"], ".thunderbird", PostCopyAction::FirefoxProfilesIni),
    ("OBS Studio", &["AppData", "Roaming", "obs-studio"], ".config/obs-studio", PostCopyAction::None),
    ("Blender", &["AppData", "Roaming", "Blender Foundation", "Blender"], ".config/blender", PostCopyAction::None),
    ("GIMP", &["AppData", "Roaming", "GIMP"], ".config/GIMP", PostCopyAction::None),
    ("VLC", &["AppData", "Roaming", "vlc"], ".config/vlc", PostCopyAction::None),
    ("Obsidian", &["AppData", "Roaming", "obsidian"], ".config/obsidian", PostCopyAction::None),
    ("RetroArch Saves", &["AppData", "Roaming", "RetroArch", "saves"], ".config/retroarch/saves", PostCopyAction::None),
    (
        "RetroArch States",
        &["AppData", "Roaming", "RetroArch", "states"],
        ".config/retroarch/states",
        PostCopyAction::None,
    ),
    (
        "Console Firmware",
        &["AppData", "Roaming", "RetroArch", "system"],
        ".local/share/neodesk/compat/firmware",
        PostCopyAction::SyncConsoleFirmware,
    ),
];

const MAC_APP_SETTINGS: &[ChainSpec] = &[
    ("VS Code", &["Library", "Application Support", "Code", "User"], ".config/Code/User", PostCopyAction::None),
    ("Cursor", &["Library", "Application Support", "Cursor", "User"], ".config/Cursor/User", PostCopyAction::None),
    ("Thunderbird Mail", &["Library", "Thunderbird"], ".thunderbird", PostCopyAction::FirefoxProfilesIni),
    ("OBS Studio", &["Library", "Application Support", "obs-studio"], ".config/obs-studio", PostCopyAction::None),
    ("Blender", &["Library", "Application Support", "Blender"], ".config/blender", PostCopyAction::None),
    ("GIMP", &["Library", "Application Support", "GIMP"], ".config/GIMP", PostCopyAction::None),
    ("Obsidian", &["Library", "Application Support", "obsidian"], ".config/obsidian", PostCopyAction::None),
    (
        "RetroArch Saves",
        &["Library", "Application Support", "RetroArch", "saves"],
        ".config/retroarch/saves",
        PostCopyAction::None,
    ),
    (
        "RetroArch States",
        &["Library", "Application Support", "RetroArch", "states"],
        ".config/retroarch/states",
        PostCopyAction::None,
    ),
    (
        "Console Firmware",
        &["Library", "Application Support", "RetroArch", "system"],
        ".local/share/neodesk/compat/firmware",
        PostCopyAction::SyncConsoleFirmware,
    ),
];

fn browser_mappings(kind: SourceKind, src_home: &Path) -> Vec<CopyMapping> {
    let mut out = Vec::new();
    match kind {
        SourceKind::WindowsOs | SourceKind::WindowsBackup => {
            push_chain_mappings(&mut out, src_home, WIN_BROWSERS, SKIPPED_BROWSER_DIRS);
        }
        SourceKind::MacOs | SourceKind::MacTimeMachine => {
            push_chain_mappings(&mut out, src_home, MAC_BROWSERS, SKIPPED_BROWSER_DIRS);
            let safari = src_home.join("Library/Safari/Bookmarks.plist");
            if safari.is_file() {
                out.push(CopyMapping {
                    label: "Safari Bookmarks",
                    src: safari,
                    dst_rel: PathBuf::from("Documents/Imported from Mac/Safari Bookmarks.plist"),
                    skip_dirs: &[],
                    post_action: PostCopyAction::SafariBookmarksHtml,
                });
            }
        }
        SourceKind::LinuxOs | SourceKind::CustomFolder => push_rel_mappings(
            &mut out,
            src_home,
            &[
                ("Google Chrome", ".config/google-chrome"),
                ("Brave", ".config/BraveSoftware/Brave-Browser"),
                ("Chromium", ".config/chromium"),
                ("Mozilla Firefox", ".mozilla/firefox"),
            ],
            SKIPPED_BROWSER_DIRS,
            true,
        ),
    }
    out
}

fn app_setting_mappings(kind: SourceKind, src_home: &Path) -> Vec<CopyMapping> {
    let mut out = Vec::new();
    if src_home.join(".ssh").is_dir() {
        out.push(CopyMapping {
            label: "SSH Keys",
            src: src_home.join(".ssh"),
            dst_rel: PathBuf::from(".ssh"),
            skip_dirs: &[],
            post_action: PostCopyAction::SshPermissions,
        });
    }
    push_rel_mappings(
        &mut out,
        src_home,
        &[
            ("Git Config", ".gitconfig"),
            ("Global Git Ignore", ".gitignore_global"),
            ("Vim Config", ".vimrc"),
            ("Tmux Config", ".tmux.conf"),
            ("Kitty Terminal", ".config/kitty"),
            ("Alacritty Terminal", ".config/alacritty"),
            ("Neovim Config", ".config/nvim"),
            ("Starship Prompt", ".config/starship.toml"),
        ],
        &[],
        false,
    );
    let push_unix_gpg = |dst: &mut Vec<CopyMapping>| {
        if src_home.join(".gnupg").is_dir() {
            dst.push(CopyMapping {
                label: "GnuPG Keys",
                src: src_home.join(".gnupg"),
                dst_rel: PathBuf::from(".gnupg"),
                skip_dirs: &[],
                post_action: PostCopyAction::GpgPermissions,
            });
        }
    };
    match kind {
        SourceKind::WindowsOs | SourceKind::WindowsBackup => {
            push_chain_mappings(&mut out, src_home, WIN_APP_SETTINGS, SKIPPED_BROWSER_DIRS);
        }
        SourceKind::MacOs | SourceKind::MacTimeMachine => {
            push_unix_gpg(&mut out);
            push_chain_mappings(&mut out, src_home, MAC_APP_SETTINGS, SKIPPED_BROWSER_DIRS);
        }
        SourceKind::LinuxOs | SourceKind::CustomFolder => {
            push_unix_gpg(&mut out);
            push_rel_mappings(
                &mut out,
                src_home,
                &[
                    ("NeoDesk Settings", ".config/neodesk"),
                    ("VS Code", ".config/Code/User"),
                    ("Cursor", ".config/Cursor/User"),
                    ("Thunderbird Mail", ".thunderbird"),
                    ("OBS Studio", ".config/obs-studio"),
                    ("Blender", ".config/blender"),
                    ("GIMP", ".config/GIMP"),
                    ("VLC", ".config/vlc"),
                    ("Obsidian", ".config/obsidian"),
                ],
                SKIPPED_BROWSER_DIRS,
                false,
            );
        }
    }
    out
}

/// Execute `plan`, emitting live progress ticks and writing Desktop + JSON reports.
///
/// Pass `invoke_helper = false` only in unit tests that exercise local file/settings mapping
/// without spawning Polkit (`pkexec neodesk-helper`).
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
pub fn execute_migration(
    plan: &MigrationPlan,
    dirs: &XdgDirs,
    invoke_helper: bool,
    mut on_progress: impl FnMut(MigrationProgress),
) -> MigrationOutcome {
    let mut outcome = MigrationOutcome::default();
    let active_users: Vec<&UserTransferPlan> =
        plan.users.iter().filter(|u| !matches!(u.destination, UserDestination::Skip)).collect();

    let total_steps = (active_users.len().max(1) * 4 + usize::from(plan.categories.install_native_apps)) as f64;
    let mut done_steps = 0.0_f64;

    for user_plan in &active_users {
        let (target_username, target_root, needs_helper_handoff) = match &user_plan.destination {
            UserDestination::Skip => continue,
            UserDestination::CurrentUser { username, home } => (username.clone(), home.clone(), false),
            UserDestination::CreateNewUser { username, full_name, is_admin, password } => {
                on_progress(MigrationProgress {
                    fraction: (done_steps / total_steps).clamp(0.02, 0.95),
                    message: format!("Creating NeoDesk account '{username}'…"),
                });
                if invoke_helper {
                    let admin_flag = if *is_admin { "true" } else { "false" };
                    let pw_payload = format!("{password}\n");
                    if let Err(err) = helper::ask_with_stdin(
                        &["migrate-create-user", username, full_name, admin_flag],
                        pw_payload.as_bytes(),
                        "create migrated user account",
                    ) {
                        outcome.warnings.push(format!("Could not create account '{username}': {err}"));
                        continue;
                    }
                }
                outcome.users_created.push(username.clone());
                let stage = PathBuf::from(format!("/tmp/neodesk-migrate-stage-{username}"));
                let _ = fs::create_dir_all(&stage);
                (username.clone(), stage, true)
            }
        };

        // Always provision all standard NeoDesk user directories & XDG user-dirs.dirs before restoring
        // so Desktop, Documents, Downloads, Music, Pictures, Videos, Saved Games, Public, and Templates
        // are present and properly mapped from minute one.
        neodesk_core::paths::ensure_standard_user_dirs(&target_root);

        let mut mappings = Vec::new();
        if plan.categories.user_data {
            mappings.extend(personal_folder_mappings(plan.inspected.kind, &user_plan.source.source_home));
        }
        if plan.categories.browser_data {
            mappings.extend(browser_mappings(plan.inspected.kind, &user_plan.source.source_home));
        }
        if plan.categories.app_settings {
            mappings.extend(app_setting_mappings(plan.inspected.kind, &user_plan.source.source_home));
        }

        let mapping_count = mappings.len().max(1) as f64;
        for (idx, m) in mappings.into_iter().enumerate() {
            let frac = ((done_steps + (idx as f64 / mapping_count) * 3.5) / total_steps).clamp(0.05, 0.92);
            on_progress(MigrationProgress {
                fraction: frac,
                message: format!("Restoring {} for {}…", m.label, target_username),
            });
            let dst = target_root.join(&m.dst_rel);
            copy_mapping_safely(&m.src, &dst, m.skip_dirs, &mut outcome);
            apply_post_action(m.post_action, &dst, &mut outcome);
        }

        if needs_helper_handoff && invoke_helper {
            on_progress(MigrationProgress {
                fraction: ((done_steps + 3.8) / total_steps).clamp(0.1, 0.94),
                message: format!("Setting permissions for new account '{target_username}'…"),
            });
            let stage_str = target_root.to_string_lossy().into_owned();
            if let Err(err) = helper::ask(
                &["migrate-finalize-home", &target_username, &stage_str],
                "finalize restored user home",
                &helper::run_status,
            ) {
                outcome.warnings.push(format!("Could not transfer staged files to '{target_username}': {err}"));
            }
        }
        outcome.users_restored.push(format!("{} -> {}", user_plan.source.source_name, target_username));
        done_steps += 4.0;
    }

    // Apps: install matched native packages and 1-click import discovered Windows apps into `neodesk-compat`.
    let mut pkgs_to_install = BTreeSet::new();
    let mut win_apps_to_import: Vec<&MatchedApp> = Vec::new();
    for app in &plan.inspected.apps {
        if let Some(ref pkg) = app.native_package {
            pkgs_to_install.insert(pkg.clone());
        } else if app.source_dir.is_some() && app.primary_exe.is_some() {
            win_apps_to_import.push(app);
        } else {
            outcome.windows_apps_noted.push(format!("{} ({})", app.source_name, app.note));
        }
    }
    if plan.categories.install_native_apps && !pkgs_to_install.is_empty() {
        for pkg in pkgs_to_install {
            on_progress(MigrationProgress { fraction: 0.92, message: format!("Installing native app '{pkg}'…") });
            if invoke_helper {
                match helper::ask(&["install-package", &pkg], "install migrated app", &helper::run_status) {
                    Ok(()) => outcome.apps_installed.push(pkg),
                    Err(err) => outcome.warnings.push(format!("Skipped package '{pkg}': {err}")),
                }
            } else {
                outcome.apps_installed.push(pkg);
            }
        }
    }
    if plan.categories.install_native_apps && !win_apps_to_import.is_empty() {
        for app in win_apps_to_import {
            if let (Some(src_dir), Some(src_exe)) = (&app.source_dir, &app.primary_exe) {
                on_progress(MigrationProgress {
                    fraction: 0.95,
                    message: format!("Importing {} into NeoDesk Apps…", app.source_name),
                });
                match import_windows_app_into_compat(dirs, &app.source_name, src_dir, src_exe, &mut outcome) {
                    Ok(app_id) => outcome.windows_apps_imported.push(format!("{} ({app_id})", app.source_name)),
                    Err(reason) => outcome.windows_apps_noted.push(format!("{} ({reason})", app.source_name)),
                }
            }
        }
    }

    on_progress(MigrationProgress { fraction: 0.98, message: "Writing migration summary…".to_owned() });
    write_migration_reports(plan, dirs, &mut outcome);
    if invoke_helper {
        cleanup_helper_mount(&plan.source);
    }
    on_progress(MigrationProgress { fraction: 1.0, message: "Transfer complete!".to_owned() });
    outcome
}

fn copy_mapping_safely(src: &Path, dst: &Path, skip_dirs: &[&str], outcome: &mut MigrationOutcome) {
    let Ok(meta) = fs::symlink_metadata(src) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_file() {
        copy_single_file(src, dst, outcome);
        return;
    }
    if !meta.is_dir() {
        return;
    }
    if let Err(err) = fs::create_dir_all(dst) {
        outcome.warnings.push(format!("Could not create {}: {err}", dst.display()));
        return;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        if let Some(s) = name.to_str()
            && skip_dirs.iter().any(|skip| skip.eq_ignore_ascii_case(s))
        {
            continue;
        }
        let child_src = entry.path();
        let child_dst = dst.join(name);
        copy_mapping_safely(&child_src, &child_dst, skip_dirs, outcome);
    }
}

fn copy_single_file(src: &Path, dst: &Path, outcome: &mut MigrationOutcome) {
    if let Some(parent) = dst.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        outcome.warnings.push(format!("Could not create {}: {err}", parent.display()));
        return;
    }
    // Non-destructive: keep an existing identically sized file; rename conflicting user files cleanly
    // (`report (imported).pdf`) so existing files in the destination home are never clobbered.
    let final_dst = if dst.exists() {
        let same_len = fs::metadata(src).ok().map(|m| m.len()) == fs::metadata(dst).ok().map(|m| m.len());
        if same_len {
            return;
        }
        non_destructive_conflict_path(dst)
    } else {
        dst.to_path_buf()
    };
    match fs::copy(src, &final_dst) {
        Ok(bytes) => {
            outcome.files_copied = outcome.files_copied.saturating_add(1);
            outcome.bytes_copied = outcome.bytes_copied.saturating_add(bytes);
        }
        Err(err) => outcome.warnings.push(format!("Skipped {}: {err}", src.display())),
    }
}

fn non_destructive_conflict_path(dst: &Path) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let stem = dst.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = dst.extension().and_then(|s| s.to_str());
    for n in 0..100_u32 {
        let suffix = if n == 0 { " (imported)".to_owned() } else { format!(" (imported {})", n + 1) };
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}{suffix}.{e}"),
            _ => format!("{stem}{suffix}"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dst.to_path_buf()
}

fn enforce_gpg_permissions(root: &Path) {
    let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o700));
                stack.push(p);
            } else if meta.is_file() {
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
            }
        }
    }
}

fn apply_post_action(action: PostCopyAction, dst: &Path, outcome: &mut MigrationOutcome) {
    match action {
        PostCopyAction::None | PostCopyAction::SyncConsoleFirmware => {}
        PostCopyAction::SshPermissions => {
            let _ = fs::set_permissions(dst, fs::Permissions::from_mode(0o700));
            if let Ok(entries) = fs::read_dir(dst) {
                for entry in entries.filter_map(Result::ok) {
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let is_pub = p.extension().is_some_and(|e| e == "pub");
                    let mode = if is_pub { 0o644 } else { 0o600 };
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(mode));
                }
            }
        }
        PostCopyAction::GpgPermissions => {
            enforce_gpg_permissions(dst);
        }
        PostCopyAction::FirefoxProfilesIni => {
            let ini = dst.join("profiles.ini");
            if let Ok(raw) = fs::read_to_string(&ini) {
                let fixed = raw.replace('\\', "/");
                if fixed != raw {
                    let _ = fs::write(&ini, fixed);
                }
            }
        }
        PostCopyAction::SafariBookmarksHtml => {
            // If XML plist, also export a standard Netscape HTML bookmarks file for 1-click browser import.
            if let Ok(xml) = fs::read_to_string(dst)
                && let Some(html) = safari_xml_bookmarks_to_html(&xml)
            {
                let html_path = dst.with_extension("html");
                if fs::write(&html_path, html).is_ok() {
                    outcome.files_copied = outcome.files_copied.saturating_add(1);
                }
            }
        }
    }
}

/// Extract URLs from an XML Safari `Bookmarks.plist` into standard Netscape HTML bookmark format.
#[must_use]
pub fn safari_xml_bookmarks_to_html(xml: &str) -> Option<String> {
    if !xml.contains("<plist") {
        return None;
    }
    let mut links = Vec::new();
    let mut cursor = xml;
    while let Some(idx) = cursor.find("<key>URLString</key>") {
        cursor = &cursor[idx + "<key>URLString</key>".len()..];
        let Some(s_start) = cursor.find("<string>") else { break };
        let after = &cursor[s_start + "<string>".len()..];
        let Some(s_end) = after.find("</string>") else { break };
        let url = after[..s_end].trim();
        if url.starts_with("http://") || url.starts_with("https://") {
            links.push(url.to_owned());
        }
        cursor = &after[s_end..];
    }
    if links.is_empty() {
        return None;
    }
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n<TITLE>Imported Safari Bookmarks</TITLE>\n<H1>Imported Safari Bookmarks</H1>\n<DL><p>\n",
    );
    for url in links {
        let escaped = url.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
        let _ = writeln!(out, "    <DT><A HREF=\"{escaped}\">{escaped}</A>");
    }
    out.push_str("</DL><p>\n");
    Some(out)
}

fn write_migration_reports(plan: &MigrationPlan, dirs: &XdgDirs, outcome: &mut MigrationOutcome) {
    let mut md = String::new();
    let _ = writeln!(md, "# NeoDesk Migration Summary\n");
    let _ = writeln!(md, "- **Source:** {} ({})", plan.source.title, plan.inspected.summary);
    let _ = writeln!(md, "- **Files restored:** {} ({})", outcome.files_copied, format_bytes(outcome.bytes_copied));
    if !outcome.users_restored.is_empty() {
        let _ = writeln!(md, "- **Accounts restored:** {}", outcome.users_restored.join(", "));
    }
    if !outcome.users_created.is_empty() {
        let _ = writeln!(md, "- **New accounts created:** {}", outcome.users_created.join(", "));
    }
    if !outcome.apps_installed.is_empty() {
        let _ = writeln!(md, "\n## Native Apps Installed\n");
        for app in &outcome.apps_installed {
            let _ = writeln!(md, "- `{app}`");
        }
    }
    if !outcome.windows_apps_imported.is_empty() {
        let _ = writeln!(md, "\n## Windows Apps Imported Ready to Launch\n");
        for app in &outcome.windows_apps_imported {
            let _ = writeln!(md, "- {app}");
        }
    }
    if !outcome.windows_apps_noted.is_empty() {
        let _ = writeln!(md, "\n## Additional Apps Found on Your Previous Drive\n");
        for note in &outcome.windows_apps_noted {
            let _ = writeln!(md, "- {note}");
        }
    }
    if !outcome.warnings.is_empty() {
        let _ = writeln!(md, "\n## Notes & Warnings\n");
        for w in &outcome.warnings {
            let _ = writeln!(md, "- {w}");
        }
    }

    let desktop = dirs.home.join("Desktop");
    match fs::create_dir_all(&desktop) {
        Ok(()) => {
            let summary_file = desktop.join("NeoDesk Migration Summary.md");
            match fs::write(&summary_file, &md) {
                Ok(()) => outcome.summary_path = Some(summary_file),
                Err(err) => outcome.warnings.push(format!("Could not write desktop summary: {err}")),
            }
        }
        Err(err) => outcome.warnings.push(format!("Could not prepare Desktop folder for summary: {err}")),
    }

    let state_dir = dirs.state_dir();
    match fs::create_dir_all(&state_dir) {
        Ok(()) => {
            let json = serde_json::json!({
                "source_title": plan.source.title,
                "source_kind": plan.inspected.kind.label(),
                "files_copied": outcome.files_copied,
                "bytes_copied": outcome.bytes_copied,
                "users_restored": outcome.users_restored,
                "users_created": outcome.users_created,
                "apps_installed": outcome.apps_installed,
                "windows_apps_imported": outcome.windows_apps_imported,
                "windows_apps_noted": outcome.windows_apps_noted,
                "warnings": outcome.warnings,
            });
            if let Err(err) = fs::write(state_dir.join("migration-report.json"), format!("{json:#}\n")) {
                outcome.warnings.push(format!("Could not write migration report: {err}"));
            }
        }
        Err(err) => outcome.warnings.push(format!("Could not prepare state folder for report: {err}")),
    }
}

fn find_child_ci(parent: &Path, target: &str) -> Option<PathBuf> {
    let exact = parent.join(target);
    if exact.exists() {
        return Some(exact);
    }
    let entries = fs::read_dir(parent).ok()?;
    for entry in entries.filter_map(Result::ok) {
        if entry.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(target)) {
            return Some(entry.path());
        }
    }
    None
}

fn find_existing_ci_chain(root: &Path, parts: &[&str]) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for part in parts {
        cur = find_child_ci(&cur, part)?;
    }
    Some(cur)
}

fn bounded_dir_bytes(dir: &Path, budget: &mut usize) -> u64 {
    if *budget == 0 {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0_u64;
    for entry in entries.filter_map(Result::ok) {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Ok(meta) = fs::symlink_metadata(entry.path()) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(bounded_dir_bytes(&entry.path(), budget));
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.to_path_buf(),
            config_home: root.join(".config"),
            cache_home: root.join(".cache"),
            state_home: root.join(".local/state"),
            data_home: root.join(".local/share"),
            runtime_dir: None,
        }
    }

    #[test]
    fn detect_sources_classifies_bitlocker_apfs_time_machine_luks_and_skips_active_root() {
        let json = r#"{
          "blockdevices": [
            {
              "name": "nvme0n1", "path": "/dev/nvme0n1", "model": "Samsung 990 PRO", "size": 1000000000000,
              "children": [
                { "name": "nvme0n1p1", "path": "/dev/nvme0n1p1", "size": 536870912, "fstype": "vfat", "mountpoint": "/boot" },
                { "name": "nvme0n1p2", "path": "/dev/nvme0n1p2", "size": 300000000000, "fstype": "btrfs", "mountpoint": "/" },
                { "name": "nvme0n1p3", "path": "/dev/nvme0n1p3", "size": 500000000000, "fstype": "BitLocker", "label": "Windows" }
              ]
            },
            {
              "name": "sda", "path": "/dev/sda", "model": "WD My Passport", "size": 2000000000000, "rm": true,
              "children": [
                { "name": "sda1", "path": "/dev/sda1", "size": 2000000000000, "fstype": "hfsplus", "label": "Time Machine Backups" }
              ]
            },
            {
              "name": "sdb", "path": "/dev/sdb", "model": "Apple SSD", "size": 512000000000,
              "children": [
                { "name": "sdb2", "path": "/dev/sdb2", "size": 500000000000, "fstype": "apfs", "label": "Macintosh HD" }
              ]
            }
          ]
        }"#;
        let devs = disks::parse_lsblk_json(json).expect("lsblk");
        let sources = detect_sources(&devs);
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[0].encryption, EncryptionKind::BitLocker);
        assert_eq!(sources[0].kind_hint, SourceKind::WindowsOs);
        assert_eq!(sources[1].encryption, EncryptionKind::None);
        assert_eq!(sources[1].kind_hint, SourceKind::MacTimeMachine);
        assert_eq!(sources[2].encryption, EncryptionKind::FileVaultApfs);
        assert_eq!(sources[2].kind_hint, SourceKind::MacOs);
    }

    #[test]
    fn inspect_and_restore_windows_drive_maps_files_browsers_settings_ssh_and_apps() {
        let src_tmp = tempfile::tempdir().expect("src");
        let dst_tmp = tempfile::tempdir().expect("dst");
        let src = src_tmp.path();
        let dirs = test_dirs(dst_tmp.path());

        // Synthetic Windows C: drive layout.
        fs::create_dir_all(src.join("Windows/System32")).expect("win");
        fs::create_dir_all(src.join("Users/Default")).expect("default");
        fs::create_dir_all(src.join("Users/Public")).expect("public");
        let u = src.join("Users/Sarah Smith");
        fs::create_dir_all(u.join("Documents")).expect("docs");
        fs::write(u.join("Documents/tax.pdf"), b"pdfdata").expect("tax");
        fs::create_dir_all(u.join("AppData/Local/Google/Chrome/User Data/Default")).expect("chrome");
        fs::write(u.join("AppData/Local/Google/Chrome/User Data/Default/Bookmarks"), b"{}").expect("bm");
        fs::create_dir_all(u.join("AppData/Local/Google/Chrome/User Data/Default/Cache")).expect("cache");
        fs::write(u.join("AppData/Local/Google/Chrome/User Data/Default/Cache/junk.bin"), b"junk").expect("junk");
        fs::create_dir_all(u.join("AppData/Roaming/Mozilla/Firefox")).expect("ff");
        fs::write(u.join("AppData/Roaming/Mozilla/Firefox/profiles.ini"), "Path=Profiles\\abc.default\n").expect("ini");
        fs::create_dir_all(u.join("AppData/Roaming/Code/User")).expect("vscode");
        fs::write(u.join("AppData/Roaming/Code/User/settings.json"), r#"{"editor.fontSize":14}"#).expect("vsc");
        fs::create_dir_all(u.join(".ssh")).expect("ssh");
        fs::write(u.join(".ssh/id_ed25519"), "PRIVATE").expect("key");
        fs::write(u.join(".ssh/id_ed25519.pub"), "PUBLIC").expect("pub");
        fs::create_dir_all(src.join("Program Files/Mozilla Firefox")).expect("pf1");
        fs::create_dir_all(src.join("Program Files/Ableton Live 12")).expect("pf2");

        let inspected = inspect_mounted_root(src);
        assert_eq!(inspected.kind, SourceKind::WindowsOs);
        assert_eq!(inspected.users.len(), 1);
        assert_eq!(inspected.users[0].source_name, "Sarah Smith");
        assert_eq!(inspected.users[0].suggested_username, "sarahsmith");
        assert!(inspected.apps.iter().any(|a| a.native_package.as_deref() == Some("firefox")));
        assert!(inspected.apps.iter().any(|a| a.source_name.contains("Ableton")));

        let plan = MigrationPlan {
            source: source_from_folder(src.to_path_buf()),
            users: vec![UserTransferPlan {
                source: inspected.users[0].clone(),
                destination: UserDestination::CurrentUser { username: "alex".to_owned(), home: dirs.home.clone() },
            }],
            inspected,
            categories: TransferCategories::default(),
        };
        let outcome = execute_migration(&plan, &dirs, false, |_| {});
        assert_eq!(fs::read(dirs.home.join("Documents/tax.pdf")).expect("pdf"), b"pdfdata");
        assert!(dirs.home.join(".config/google-chrome/Default/Bookmarks").is_file());
        assert!(!dirs.home.join(".config/google-chrome/Default/Cache/junk.bin").exists(), "cache must be skipped");
        assert_eq!(
            fs::read_to_string(dirs.home.join(".mozilla/firefox/profiles.ini")).expect("ini"),
            "Path=Profiles/abc.default\n"
        );
        assert!(dirs.home.join(".config/Code/User/settings.json").is_file());
        assert_eq!(fs::metadata(dirs.home.join(".ssh")).expect("ssh").permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(dirs.home.join(".ssh/id_ed25519")).expect("key").permissions().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(dirs.home.join(".ssh/id_ed25519.pub")).expect("pub").permissions().mode() & 0o777,
            0o644
        );
        assert!(outcome.apps_installed.contains(&"firefox".to_owned()));
        assert!(outcome.summary_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(dirs.state_dir().join("migration-report.json").is_file());
    }

    #[test]
    fn inspect_and_restore_time_machine_resolves_latest_snapshot_movies_and_safari_bookmarks() {
        let src_tmp = tempfile::tempdir().expect("src");
        let dst_tmp = tempfile::tempdir().expect("dst");
        let dirs = test_dirs(dst_tmp.path());

        let vol = src_tmp.path().join("Backups.backupdb/MacBookPro/2026-12-10-120000/Macintosh HD");
        fs::create_dir_all(vol.join("System/Library/CoreServices")).expect("sys");
        fs::write(
            vol.join("System/Library/CoreServices/SystemVersion.plist"),
            "<plist><dict><key>ProductVersion</key><string>15.2</string></dict></plist>",
        )
        .expect("plist");
        fs::create_dir_all(vol.join("Applications/Visual Studio Code.app")).expect("app");
        let u = vol.join("Users/jordan");
        fs::create_dir_all(u.join("Movies")).expect("movies");
        fs::write(u.join("Movies/clip.mp4"), b"video").expect("mp4");
        fs::create_dir_all(u.join("Library/Safari")).expect("safari");
        fs::write(
            u.join("Library/Safari/Bookmarks.plist"),
            "<plist><dict><key>URLString</key><string>https://neodesk.org</string></dict></plist>",
        )
        .expect("bm");

        let inspected = inspect_mounted_root(src_tmp.path());
        assert_eq!(inspected.kind, SourceKind::MacTimeMachine);
        assert!(inspected.summary.contains("15.2"));
        assert_eq!(inspected.users.len(), 1);
        assert!(inspected.apps.iter().any(|a| a.native_package.as_deref() == Some("code")));

        let plan = MigrationPlan {
            source: source_from_folder(src_tmp.path().to_path_buf()),
            users: vec![UserTransferPlan {
                source: inspected.users[0].clone(),
                destination: UserDestination::CurrentUser { username: "jordan".to_owned(), home: dirs.home.clone() },
            }],
            inspected,
            categories: TransferCategories::default(),
        };
        let _ = execute_migration(&plan, &dirs, false, |_| {});
        assert_eq!(fs::read(dirs.home.join("Videos/clip.mp4")).expect("mp4"), b"video");
        let html = fs::read_to_string(dirs.home.join("Documents/Imported from Mac/Safari Bookmarks.html"))
            .expect("safari html");
        assert!(html.contains("https://neodesk.org"));
    }

    #[test]
    fn sanitize_username_avoids_collisions_and_reserved_names() {
        let existing = BTreeSet::from(["alex".to_owned(), "alex2".to_owned()]);
        assert_eq!(sanitize_username("Alex", &existing), "alex3");
        assert_eq!(sanitize_username("root", &existing), "rootuser");
        assert_eq!(sanitize_username("Sarah Smith!", &existing), "sarahsmith");
    }

    #[test]
    fn migration_imports_windows_program_files_gui_app_directly_into_compat() {
        let src_tmp = tempfile::tempdir().expect("src");
        let dst_tmp = tempfile::tempdir().expect("dst");
        let dirs = test_dirs(dst_tmp.path());

        let src = src_tmp.path();
        fs::create_dir_all(src.join("Windows/System32")).expect("win");
        fs::create_dir_all(src.join("Users/alex/Documents")).expect("user");
        fs::write(src.join("Users/alex/Documents/notes.txt"), b"hello").expect("notes");

        // Build minimal valid PE64 GUI executable + sibling DLL inside Program Files/MyStudio
        let app_dir = src.join("Program Files/MyStudio");
        fs::create_dir_all(&app_dir).expect("app dir");
        let mut pe = vec![0_u8; 0x200];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&0x8664_u16.to_le_bytes());
        pe[0x94..0x96].copy_from_slice(&240_u16.to_le_bytes());
        pe[0x98..0x9a].copy_from_slice(&0x020b_u16.to_le_bytes());
        pe[0x98 + 68..0x98 + 70].copy_from_slice(&2_u16.to_le_bytes());
        fs::write(app_dir.join("MyStudio.exe"), &pe).expect("exe");
        fs::write(app_dir.join("engine.dll"), b"dll").expect("dll");
        fs::write(app_dir.join("uninstall.exe"), &pe).expect("unins");

        let inspected = inspect_mounted_root(src);
        let found = inspected.apps.iter().find(|a| a.source_name == "MyStudio").expect("MyStudio discovered");
        assert!(found.primary_exe.as_ref().is_some_and(|p| p.ends_with("MyStudio.exe")));

        let plan = MigrationPlan {
            source: source_from_folder(src.to_path_buf()),
            users: vec![UserTransferPlan {
                source: inspected.users[0].clone(),
                destination: UserDestination::CurrentUser { username: "alex".to_owned(), home: dirs.home.clone() },
            }],
            inspected,
            categories: TransferCategories::default(),
        };
        let outcome = execute_migration(&plan, &dirs, false, |_| {});
        assert!(outcome.windows_apps_imported.iter().any(|s| s.contains("MyStudio")));
        let pfx = prefix_dir(&dirs, "mystudio");
        assert!(pfx.join("manifest.toml").is_file(), "compat manifest.toml written");
        assert!(pfx.join("neodesk.reg").is_file(), "compat neodesk.reg written");
        assert!(pfx.join("app/MyStudio.exe").is_file(), "executable copied");
        assert!(pfx.join("app/engine.dll").is_file(), "sibling DLL preserved");
        assert!(dirs.data_home.join("applications/neodesk-win-mystudio.desktop").is_file(), "desktop launcher created");
    }

    #[test]
    fn migration_maps_saved_games_onedrive_and_all_standard_folders_to_exact_destinations() {
        let src_tmp = tempfile::tempdir().expect("src");
        let dst_tmp = tempfile::tempdir().expect("dst");
        let dirs = test_dirs(dst_tmp.path());

        let src = src_tmp.path();
        fs::create_dir_all(src.join("Windows/System32")).expect("win");
        let u = src.join("Users/taylor");
        fs::create_dir_all(u.join("Saved Games/Hades")).expect("saves");
        fs::write(u.join("Saved Games/Hades/Profile1.sav"), b"save-data").expect("sav");
        fs::create_dir_all(u.join("OneDrive/Desktop")).expect("od desktop");
        fs::write(u.join("OneDrive/Desktop/todo.txt"), b"from-onedrive").expect("todo");
        fs::create_dir_all(u.join("OneDrive/Pictures")).expect("od pics");
        fs::write(u.join("OneDrive/Pictures/photo.jpg"), b"jpg").expect("jpg");
        fs::create_dir_all(u.join("AppData/Roaming/gnupg/private-keys-v1.d")).expect("gpg");
        fs::write(u.join("AppData/Roaming/gnupg/private-keys-v1.d/key.key"), b"secret").expect("key");

        // Pre-existing differently sized file must not be clobbered.
        fs::create_dir_all(dirs.home.join("Desktop")).expect("dst desktop");
        fs::write(dirs.home.join("Desktop/todo.txt"), b"local-existing").expect("existing");

        let inspected = inspect_mounted_root(src);
        let plan = MigrationPlan {
            source: source_from_folder(src.to_path_buf()),
            users: vec![UserTransferPlan {
                source: inspected.users[0].clone(),
                destination: UserDestination::CurrentUser { username: "taylor".to_owned(), home: dirs.home.clone() },
            }],
            inspected,
            categories: TransferCategories::default(),
        };
        let _ = execute_migration(&plan, &dirs, false, |_| {});

        for std_dir in neodesk_core::paths::STANDARD_USER_DIRS {
            assert!(dirs.home.join(std_dir).is_dir(), "missing standard folder {std_dir}");
        }
        assert!(dirs.home.join(".config/user-dirs.dirs").is_file());
        assert_eq!(fs::read(dirs.home.join("Saved Games/Hades/Profile1.sav")).expect("save"), b"save-data");
        assert!(!dirs.home.join("Documents/Imported Game Saves").exists());
        assert_eq!(fs::read(dirs.home.join("Pictures/photo.jpg")).expect("pic"), b"jpg");
        assert_eq!(fs::read(dirs.home.join("Desktop/todo.txt")).expect("keep existing"), b"local-existing");
        assert_eq!(fs::read(dirs.home.join("Desktop/todo (imported).txt")).expect("imported"), b"from-onedrive");
        assert_eq!(
            fs::metadata(dirs.home.join(".gnupg/private-keys-v1.d/key.key")).expect("gpg key").permissions().mode()
                & 0o777,
            0o600
        );
    }
}
