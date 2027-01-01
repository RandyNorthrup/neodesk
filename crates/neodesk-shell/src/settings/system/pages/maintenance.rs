// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings → Storage & Diagnostics (`H71`): 1-click Automatic Self-Healing OS Troubleshooter,
//! Disk Cleanup, Intelligent SSD TRIM / HDD Defrag Optimizer + SMART Health, and All-Filesystem Scan & Repair.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use neodesk_core::paths::XdgDirs;
use neodesk_services::backup::{self, BackupDestination, BackupRecord};
use neodesk_services::maintenance::{
    self, CleanupReport, CodecReport, DiagCheck, DiagSeverity, OptimizeStrategy, StorageVolume, format_bytes,
};
use neodesk_services::onedrive::{self, OneDriveConfig, OneDriveStatus, SyncState};

use crate::settings::controls::build::{action, info, items, rows, text, toggle};
use crate::settings::controls::{PageSpec, Res, Row, RowAction, Section, SettingError, get, set};

/// Backend trait for Storage & Diagnostics so tests can inject deterministic data without touching system disks.
pub trait MaintenanceBackend {
    /// Run all 10 automatic OS health checks.
    fn diagnostics(&self) -> Vec<DiagCheck>;
    /// Inspect installed multimedia codecs, hardware VA-API acceleration, and `winegstreamer`.
    fn codecs(&self) -> CodecReport {
        maintenance::inspect_codecs()
    }
    /// Heal a single diagnostic check by id.
    ///
    /// # Errors
    /// Returns a user-facing error if remediation failed.
    fn autofix_one(&self, id: &str) -> Res<String>;
    /// Scan and heal every fixable diagnostic issue automatically.
    ///
    /// # Errors
    /// Returns a user-facing error if remediation failed.
    fn autofix_all(&self) -> Res<String>;
    /// Scan live reclaimable Disk Cleanup byte counts.
    fn cleanup_report(&self) -> CleanupReport;
    /// Run safe Disk Cleanup across user and system caches.
    ///
    /// # Errors
    /// Returns a user-facing error if cleanup failed.
    fn run_cleanup(&self) -> Res<String>;
    /// Inspect mounted local storage volumes with SSD/HDD media class, SMART health, and optimization plan.
    fn volumes(&self) -> Vec<StorageVolume>;
    /// Optimize a single drive (`fstrim` on SSD/NVMe, online defrag on HDD).
    ///
    /// # Errors
    /// Returns a user-facing error if optimization failed.
    fn optimize_drive(&self, device: &Path) -> Res<String>;
    /// Optimize every eligible drive automatically.
    ///
    /// # Errors
    /// Returns a user-facing error if every optimization attempt failed.
    fn optimize_all_drives(&self) -> Res<String>;
    /// Run a non-destructive read-only filesystem health scan on `device`.
    ///
    /// # Errors
    /// Returns a user-facing error if scan fails or reports errors.
    fn scan_drive(&self, device: &Path) -> Res<String>;
    /// Run safe filesystem repair on `device` (scheduling boot-time check on active `/`).
    ///
    /// # Errors
    /// Returns a user-facing error if repair fails.
    fn repair_drive(&self, device: &Path) -> Res<String>;
    /// Mounted external drives or network shares available for incremental backups.
    fn backup_destinations(&self) -> Vec<BackupDestination> {
        Vec::new()
    }
    /// Completed backup snapshots found across currently mounted backup drives.
    fn backup_records(&self) -> Vec<BackupRecord> {
        Vec::new()
    }
    /// Run a deduplicated incremental backup of personal folders onto `destination`.
    ///
    /// # Errors
    /// Destination unavailable or copy failed.
    fn run_backup(&self, _destination: &Path) -> Res<String> {
        Err(SettingError::new("backup is unavailable"))
    }
    /// Safely restore `backup_dir` into `~/Restored-Backup-<id>`.
    ///
    /// # Errors
    /// Snapshot unreadable or restore failed.
    fn restore_backup(&self, _backup_dir: &Path) -> Res<String> {
        Err(SettingError::new("restore is unavailable"))
    }
    /// Current Microsoft `OneDrive` configuration.
    fn onedrive_config(&self) -> OneDriveConfig {
        OneDriveConfig::default()
    }
    /// Live Microsoft `OneDrive` sync status.
    fn onedrive_status(&self) -> OneDriveStatus {
        OneDriveStatus::default()
    }
    /// Persist updated Microsoft `OneDrive` configuration (Known Folder toggles & extra folders).
    ///
    /// # Errors
    /// Returns a user-facing error if saving config fails.
    fn save_onedrive_config(&self, _cfg: &OneDriveConfig) -> Res<()> {
        Ok(())
    }
    /// Launch interactive Microsoft / Entra ID `OneDrive` `OAuth` sign-in.
    ///
    /// # Errors
    /// Returns a user-facing error if sign-in fails or was cancelled.
    fn connect_onedrive(&self) -> Res<String> {
        Err(SettingError::new("OneDrive is unavailable"))
    }
    /// Trigger an immediate `OneDrive` backup & sync cycle.
    ///
    /// # Errors
    /// Returns a user-facing error if not connected or sync fails.
    fn sync_onedrive(&self) -> Res<String> {
        Err(SettingError::new("OneDrive is unavailable"))
    }
    /// Disconnect `OneDrive` without deleting local files.
    ///
    /// # Errors
    /// Returns a user-facing error if disconnecting fails.
    fn disconnect_onedrive(&self) -> Res<String> {
        Err(SettingError::new("OneDrive is unavailable"))
    }
    /// Open the local `OneDrive` folder in File Explorer.
    ///
    /// # Errors
    /// Returns a user-facing error if launching File Explorer fails.
    fn open_onedrive_folder(&self) -> Res<String> {
        Err(SettingError::new("OneDrive folder is unavailable"))
    }
}

const CACHE_TTL: Duration = Duration::from_secs(5);

/// Real OS backend wired to `neodesk_services::maintenance` and `neodesk-helper`, with short TTL caches so opening
/// the page renders instantaneously without running redundant scans.
pub struct RealMaintenanceBackend {
    dirs: XdgDirs,
    diag_cache: RefCell<Option<(Instant, Vec<DiagCheck>)>>,
    cleanup_cache: RefCell<Option<(Instant, CleanupReport)>>,
    volumes_cache: RefCell<Option<(Instant, Vec<StorageVolume>)>>,
}

impl RealMaintenanceBackend {
    /// Construct the real backend using the user's resolved XDG directories.
    #[must_use]
    pub const fn new(dirs: XdgDirs) -> Self {
        Self {
            dirs,
            diag_cache: RefCell::new(None),
            cleanup_cache: RefCell::new(None),
            volumes_cache: RefCell::new(None),
        }
    }

    fn invalidate(&self) {
        self.diag_cache.borrow_mut().take();
        self.cleanup_cache.borrow_mut().take();
        self.volumes_cache.borrow_mut().take();
    }
}

impl MaintenanceBackend for RealMaintenanceBackend {
    fn diagnostics(&self) -> Vec<DiagCheck> {
        if let Some((at, cached)) = self.diag_cache.borrow().as_ref()
            && at.elapsed() < CACHE_TTL
        {
            return cached.clone();
        }
        let fresh = maintenance::run_diagnostics();
        *self.diag_cache.borrow_mut() = Some((Instant::now(), fresh.clone()));
        fresh
    }

    fn autofix_one(&self, id: &str) -> Res<String> {
        let res = maintenance::autofix_check(id, &self.dirs).map_err(SettingError);
        self.invalidate();
        res
    }

    fn autofix_all(&self) -> Res<String> {
        let res = maintenance::scan_and_autofix_all(&self.dirs).map_err(SettingError);
        self.invalidate();
        res
    }

    fn cleanup_report(&self) -> CleanupReport {
        if let Some((at, cached)) = self.cleanup_cache.borrow().as_ref()
            && at.elapsed() < CACHE_TTL
        {
            return cached.clone();
        }
        let fresh = maintenance::scan_cleanup(&self.dirs);
        *self.cleanup_cache.borrow_mut() = Some((Instant::now(), fresh.clone()));
        fresh
    }

    fn run_cleanup(&self) -> Res<String> {
        let res = maintenance::run_disk_cleanup(&self.dirs, true).map_err(SettingError);
        self.invalidate();
        res
    }

    fn volumes(&self) -> Vec<StorageVolume> {
        if let Some((at, cached)) = self.volumes_cache.borrow().as_ref()
            && at.elapsed() < CACHE_TTL
        {
            return cached.clone();
        }
        let fresh = maintenance::inspect_storage_volumes(&self.dirs);
        *self.volumes_cache.borrow_mut() = Some((Instant::now(), fresh.clone()));
        fresh
    }

    fn optimize_drive(&self, device: &Path) -> Res<String> {
        let res = maintenance::optimize_volume(device).map_err(SettingError);
        self.invalidate();
        res
    }

    fn optimize_all_drives(&self) -> Res<String> {
        let vols = self.volumes();
        let mut results = Vec::new();
        let mut errors = Vec::new();
        for vol in vols {
            if matches!(vol.strategy, OptimizeStrategy::Trim | OptimizeStrategy::Defrag) {
                match maintenance::optimize_volume(&vol.device) {
                    Ok(msg) => results.push(format!("{} — {msg}", volume_title(&vol))),
                    Err(err) => errors.push(format!("{} — {err}", volume_title(&vol))),
                }
            }
        }
        self.invalidate();
        if results.is_empty() && errors.is_empty() {
            return Ok("All attached drives are already optimal (no TRIM or defrag needed).".to_owned());
        }
        if results.is_empty() {
            return Err(SettingError(errors.join("\n")));
        }
        let mut out = results.join("\n");
        if !errors.is_empty() {
            out.push('\n');
            out.push_str(&errors.join("\n"));
        }
        Ok(out)
    }

    fn scan_drive(&self, device: &Path) -> Res<String> {
        let res = maintenance::check_volume(device).map_err(SettingError);
        self.invalidate();
        res
    }

    fn repair_drive(&self, device: &Path) -> Res<String> {
        let res = maintenance::repair_volume(device).map_err(SettingError);
        self.invalidate();
        res
    }

    fn backup_destinations(&self) -> Vec<BackupDestination> {
        backup::list_destinations()
    }

    fn backup_records(&self) -> Vec<BackupRecord> {
        backup::list_all_mounted_backups()
    }

    fn run_backup(&self, destination: &Path) -> Res<String> {
        let rec = backup::create_backup(&self.dirs.home, destination).map_err(SettingError)?;
        Ok(format!(
            "Backup {} complete ({} files · {} saved incrementally)",
            rec.id,
            rec.file_count,
            format_bytes(rec.total_bytes)
        ))
    }

    fn restore_backup(&self, backup_dir: &Path) -> Res<String> {
        let restored = backup::restore_backup(backup_dir, &self.dirs.home).map_err(SettingError)?;
        Ok(format!("Restored backup safely to {}", restored.display()))
    }

    fn onedrive_config(&self) -> OneDriveConfig {
        onedrive::load_config(&self.dirs)
    }

    fn onedrive_status(&self) -> OneDriveStatus {
        onedrive::read_status(&self.dirs)
    }

    fn save_onedrive_config(&self, cfg: &OneDriveConfig) -> Res<()> {
        let mut clean = cfg.clone();
        clean.extra_folders =
            cfg.extra_folders.iter().filter_map(|f| onedrive::sanitize_extra_folder(&self.dirs.home, f)).collect();
        onedrive::save_config(&self.dirs, &clean).map_err(SettingError)
    }

    fn connect_onedrive(&self) -> Res<String> {
        let status = onedrive::connect_interactive(&self.dirs).map_err(SettingError)?;
        Ok(status.message)
    }

    fn sync_onedrive(&self) -> Res<String> {
        let status = onedrive::sync_now(&self.dirs).map_err(SettingError)?;
        Ok(status.message)
    }

    fn disconnect_onedrive(&self) -> Res<String> {
        let status = onedrive::disconnect(&self.dirs).map_err(SettingError)?;
        Ok(status.message)
    }

    fn open_onedrive_folder(&self) -> Res<String> {
        let root = onedrive::load_config(&self.dirs).resolved_root(&self.dirs);
        let _ = std::fs::create_dir_all(&root);
        std::process::Command::new("neodesk-explorer")
            .arg("--open")
            .arg(&root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| SettingError(format!("open File Explorer: {e}")))?;
        Ok(format!("Opened {}", root.display()))
    }
}

fn volume_title(vol: &StorageVolume) -> String {
    match vol.letter {
        Some(l) => format!("{} ({l}:)", vol.label),
        None => vol.label.clone(),
    }
}

/// Settings → Storage & Diagnostics page.
pub struct MaintenancePage {
    backend: Rc<dyn MaintenanceBackend>,
}

impl MaintenancePage {
    /// Construct the page backed by `backend`.
    #[must_use]
    pub fn new(backend: Rc<dyn MaintenanceBackend>) -> Rc<Self> {
        Rc::new(Self { backend })
    }

    fn health_summary(&self) -> String {
        let checks = self.backend.diagnostics();
        let issues = checks.iter().filter(|c| c.severity != DiagSeverity::Ok).count();
        match issues {
            0 => format!("All {} OS subsystems are healthy", checks.len()),
            1 => "1 issue detected — click Scan & Fix Automatically".to_owned(),
            n => format!("{n} issues detected — click Scan & Fix Automatically"),
        }
    }

    fn diagnostic_rows(&self) -> Vec<Row> {
        self.backend
            .diagnostics()
            .into_iter()
            .map(|c| {
                let icon = match c.severity {
                    DiagSeverity::Ok => "checkbox-checked-symbolic",
                    DiagSeverity::Warning => "dialog-warning-symbolic",
                    DiagSeverity::Error => "dialog-error-symbolic",
                };
                let mut actions = Vec::new();
                if c.severity != DiagSeverity::Ok && c.can_autofix {
                    let b = Rc::clone(&self.backend);
                    let id = c.id;
                    actions.push(RowAction::new("Fix", move || b.autofix_one(id)));
                }
                Row::new(c.title, &c.summary, actions, icon)
            })
            .collect()
    }

    fn cleanup_summary(&self) -> String {
        let report = self.backend.cleanup_report();
        if report.total_bytes == 0 {
            "Storage is already clean (0 B reclaimable)".to_owned()
        } else {
            format!("{} can be safely freed", format_bytes(report.total_bytes))
        }
    }

    fn cleanup_rows(&self) -> Vec<Row> {
        self.backend
            .cleanup_report()
            .items
            .into_iter()
            .map(|item| {
                let detail = format!("{} · {}", format_bytes(item.bytes), item.detail);
                Row::new(item.title, &detail, Vec::new(), "user-trash-symbolic")
            })
            .collect()
    }

    fn optimize_rows(&self) -> Vec<Row> {
        self.backend
            .volumes()
            .into_iter()
            .map(|vol| {
                let title = volume_title(&vol);
                let detail = format!(
                    "{} · {} · {} · {}",
                    vol.media.label(),
                    vol.fstype.to_ascii_uppercase(),
                    vol.smart.label(),
                    vol.strategy.summary()
                );
                let mut actions = Vec::new();
                if let Some(btn_label) = match vol.strategy {
                    OptimizeStrategy::Trim => Some("TRIM"),
                    OptimizeStrategy::Defrag => Some("Defrag"),
                    OptimizeStrategy::SkipFlashNoTrim | OptimizeStrategy::UnsupportedFilesystem => None,
                } {
                    let b = Rc::clone(&self.backend);
                    let dev: PathBuf = vol.device.clone();
                    actions.push(RowAction::new(btn_label, move || b.optimize_drive(&dev)));
                }
                Row::new(&title, &detail, actions, "drive-harddisk-symbolic")
            })
            .collect()
    }

    fn repair_rows(&self) -> Vec<Row> {
        self.backend
            .volumes()
            .into_iter()
            .map(|vol| {
                let title = volume_title(&vol);
                let detail = format!(
                    "{} ({}) · {} free of {}",
                    vol.device.display(),
                    vol.fstype.to_ascii_uppercase(),
                    format_bytes(vol.free_bytes),
                    format_bytes(vol.total_bytes)
                );
                let mut actions = Vec::new();
                if maintenance::is_repairable_filesystem(&vol.fstype) {
                    let b_scan = Rc::clone(&self.backend);
                    let dev_scan = vol.device.clone();
                    actions.push(RowAction::new("Scan", move || b_scan.scan_drive(&dev_scan)));
                    let b_rep = Rc::clone(&self.backend);
                    let dev_rep = vol.device.clone();
                    actions.push(RowAction::new("Repair", move || b_rep.repair_drive(&dev_rep)));
                }
                Row::new(&title, &detail, actions, "drive-harddisk-symbolic")
            })
            .collect()
    }

    fn backup_destination_rows(&self) -> Vec<Row> {
        self.backend
            .backup_destinations()
            .into_iter()
            .map(|dest| {
                let detail = format!(
                    "{} · {} free of {}",
                    dest.path.display(),
                    format_bytes(dest.free_bytes),
                    format_bytes(dest.total_bytes)
                );
                let b = Rc::clone(&self.backend);
                let path = dest.path;
                let act = RowAction::new("Back up now", move || b.run_backup(&path));
                Row::new(&dest.label, &detail, vec![act], "drive-removable-media-symbolic")
            })
            .collect()
    }

    fn backup_record_rows(&self) -> Vec<Row> {
        self.backend
            .backup_records()
            .into_iter()
            .map(|rec| {
                let title = format!("{} ({})", rec.created_at, rec.hostname);
                let detail = format!(
                    "{} files · {} · {}",
                    rec.file_count,
                    format_bytes(rec.total_bytes),
                    rec.folders.join(", ")
                );
                let b = Rc::clone(&self.backend);
                let path = rec.path;
                let act = RowAction::new("Restore", move || b.restore_backup(&path));
                Row::new(&title, &detail, vec![act], "document-revert-symbolic")
            })
            .collect()
    }

    fn onedrive_summary(&self) -> String {
        let st = self.backend.onedrive_status();
        let quota = match (st.free_bytes, st.total_bytes) {
            (Some(free), Some(total)) if total > 0 => {
                format!(" · {} free of {}", format_bytes(free), format_bytes(total))
            }
            _ => String::new(),
        };
        let state_label = match st.state {
            SyncState::NotConnected => "Not signed in",
            SyncState::UpToDate => "Up to date",
            SyncState::Syncing => "Syncing…",
            SyncState::Paused => "Paused",
            SyncState::Error => "Needs attention",
        };
        if st.connected {
            if st.message.to_ascii_lowercase().starts_with(&state_label.to_ascii_lowercase()) {
                format!("{} · {}{quota}", st.account_label, st.message)
            } else {
                format!("{} ({state_label}) · {}{quota}", st.account_label, st.message)
            }
        } else {
            format!("{state_label} — sign in with your Microsoft or Entra ID account to enable cloud backup")
        }
    }

    fn onedrive_folder_toggle(
        &self,
        label: &str,
        desc: &str,
        read: fn(&OneDriveConfig) -> bool,
        write: fn(&mut OneDriveConfig, bool),
    ) -> crate::settings::controls::Control {
        let b_get = Rc::clone(&self.backend);
        let b_set = Rc::clone(&self.backend);
        toggle(
            label,
            get(move || Ok(read(&b_get.onedrive_config()))),
            set(move |v| {
                let mut cfg = b_set.onedrive_config();
                write(&mut cfg, v);
                b_set.save_onedrive_config(&cfg)
            }),
            desc,
        )
    }

    fn onedrive_section(self: &Rc<Self>) -> Section {
        let p_sum = Rc::clone(self);
        let b_conn = Rc::clone(&self.backend);
        let b_sync = Rc::clone(&self.backend);
        let b_open = Rc::clone(&self.backend);
        let b_disc = Rc::clone(&self.backend);
        let b_add_folder = Rc::clone(&self.backend);
        let b_extra_get = Rc::clone(&self.backend);
        let b_extra_set = Rc::clone(&self.backend);
        Section::new(
            "Microsoft OneDrive cloud backup",
            vec![
                info("OneDrive status", get(move || Ok(p_sum.onedrive_summary()))),
                action(
                    "Sign in with Microsoft OneDrive",
                    get(move || b_conn.connect_onedrive().map(Some)),
                    "Connects Personal Microsoft or Enterprise Microsoft 365 / Entra ID OneDrive and appears natively in File Explorer",
                    false,
                ),
                action(
                    "Sync OneDrive Now",
                    get(move || b_sync.sync_onedrive().map(Some)),
                    "Immediately backs up Desktop, Documents, Pictures, and selected folders to OneDrive",
                    false,
                ),
                action(
                    "Open OneDrive in File Explorer",
                    get(move || b_open.open_onedrive_folder().map(Some)),
                    "Browse your synced OneDrive files directly in File Explorer",
                    false,
                ),
                self.onedrive_folder_toggle(
                    "Back up Desktop",
                    "Automatically back up ~/Desktop into OneDrive/Desktop",
                    |c| c.backup_desktop,
                    |c, v| c.backup_desktop = v,
                ),
                self.onedrive_folder_toggle(
                    "Back up Documents",
                    "Automatically back up ~/Documents into OneDrive/Documents",
                    |c| c.backup_documents,
                    |c, v| c.backup_documents = v,
                ),
                self.onedrive_folder_toggle(
                    "Back up Pictures",
                    "Automatically back up ~/Pictures into OneDrive/Pictures",
                    |c| c.backup_pictures,
                    |c, v| c.backup_pictures = v,
                ),
                text(
                    "Add folder to OneDrive backup",
                    get(|| Ok(String::new())),
                    set(move |folder: String| {
                        let trimmed = folder.trim();
                        if trimmed.is_empty() {
                            return Ok(());
                        }
                        let mut cfg = b_add_folder.onedrive_config();
                        if !cfg.extra_folders.iter().any(|f| f.eq_ignore_ascii_case(trimmed)) {
                            cfg.extra_folders.push(trimmed.to_owned());
                            b_add_folder.save_onedrive_config(&cfg)?;
                        }
                        Ok(())
                    }),
                    "e.g. Music, Projects, Saved Games",
                    "Type any Home folder name and press Enter to include it in OneDrive backup",
                ),
                items(
                    "Additional backed-up folders",
                    get(move || Ok(b_extra_get.onedrive_config().extra_folders)),
                    set(move |folders| {
                        let mut cfg = b_extra_set.onedrive_config();
                        cfg.extra_folders = folders;
                        b_extra_set.save_onedrive_config(&cfg)
                    }),
                    None,
                    false,
                    "Add any extra Home folders (e.g. Music, Saved Games, Projects) to sync with OneDrive",
                ),
                action(
                    "Disconnect OneDrive",
                    get(move || b_disc.disconnect_onedrive().map(Some)),
                    "Signs out of OneDrive and stops background syncing without deleting any local files",
                    true,
                ),
            ],
        )
    }

    fn backup_section(self: &Rc<Self>) -> Section {
        let p_bak_dest = Rc::clone(self);
        let p_bak_recs = Rc::clone(self);
        Section::new(
            "Personal file backup & restore",
            vec![
                rows(
                    "Backup drives",
                    get(move || Ok(p_bak_dest.backup_destination_rows())),
                    "Connect an external USB drive or mount a network share to back up your Documents, Pictures, Videos, Music, Desktop & Downloads",
                    "Uses fast deduplicated hardlink incremental snapshots — unchanged files take zero extra disk space",
                ),
                rows(
                    "Saved backups",
                    get(move || Ok(p_bak_recs.backup_record_rows())),
                    "No saved backups found on currently connected drives",
                    "Restore copies files safely into ~/Restored-Backup-<timestamp> without overwriting newer files",
                ),
            ],
        )
    }

    fn codecs_section(self: &Rc<Self>) -> Section {
        let b_codecs_info = Rc::clone(&self.backend);
        let b_codecs_fix = Rc::clone(&self.backend);
        Section::new(
            "Codecs & media compatibility",
            vec![
                info("Installed codecs & hardware decode", get(move || Ok(b_codecs_info.codecs().summary))),
                action(
                    "Verify & Install All Codecs",
                    get(move || b_codecs_fix.autofix_one("codecs").map(Some)),
                    "Ensures H.264, HEVC, AV1, AAC, FLAC, MP3, HEIF/AVIF/JXL, DVD playback, VA-API GPU decode, and Windows media playback are installed",
                    false,
                ),
            ],
        )
    }

    /// Build the dedicated **`OneDrive`** [`PageSpec`] for Settings (`#140`).
    #[must_use]
    pub fn onedrive_spec(self: &Rc<Self>) -> PageSpec {
        let page = Rc::clone(self);
        PageSpec::basic_only("onedrive", "OneDrive", "folder-remote-symbolic", move || vec![page.onedrive_section()])
    }

    /// Build the [`PageSpec`] for Settings (Storage first, `OneDrive` on its own page).
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let page = Rc::clone(self);
        PageSpec::basic_only("maintenance", "Storage & Diagnostics", "drive-harddisk-symbolic", move || {
            let p_health = Rc::clone(&page);
            let b_fix = Rc::clone(&page.backend);
            let p_diag = Rc::clone(&page);
            let p_clean_sum = Rc::clone(&page);
            let b_clean = Rc::clone(&page.backend);
            let p_clean_rows = Rc::clone(&page);
            let b_opt_all = Rc::clone(&page.backend);
            let p_opt_rows = Rc::clone(&page);
            let p_rep_rows = Rc::clone(&page);

            vec![
                Section::new(
                    "Disk cleanup",
                    vec![
                        info("Reclaimable space", get(move || Ok(p_clean_sum.cleanup_summary()))),
                        action(
                            "Clean Up Safely Now",
                            get(move || b_clean.run_cleanup().map(Some)),
                            "Empties Trash, thumbnails, safe app caches, old package archives, and historical logs",
                            false,
                        ),
                        rows(
                            "Storage categories",
                            get(move || Ok(p_clean_rows.cleanup_rows())),
                            "Nothing to clean",
                            "",
                        ),
                    ],
                ),
                Section::new(
                    "Drive optimizer & SMART health",
                    vec![
                        action(
                            "Optimize All Drives",
                            get(move || b_opt_all.optimize_all_drives().map(Some)),
                            "Automatically runs TRIM on SSD/NVMe drives and online defrag on spinning HDDs (never defrags flash)",
                            false,
                        ),
                        rows(
                            "Detected storage drives",
                            get(move || Ok(p_opt_rows.optimize_rows())),
                            "No local drives detected",
                            "",
                        ),
                    ],
                ),
                Section::new(
                    "Disk scan & repair (all filesystems)",
                    vec![rows(
                        "Mounted volumes",
                        get(move || Ok(p_rep_rows.repair_rows())),
                        "No local volumes mounted",
                        "Checks & repairs ext2/3/4, Btrfs, XFS, F2FS, FAT32, exFAT, NTFS, JFS, and schedules safe boot repair for active C:",
                    )],
                ),
                page.backup_section(),
                Section::new(
                    "Automatic OS troubleshooter",
                    vec![
                        info("System health", get(move || Ok(p_health.health_summary()))),
                        action(
                            "Scan & Fix Automatically",
                            get(move || b_fix.autofix_all().map(Some)),
                            "Automatically detects and repairs Audio, Network, Bluetooth, Codecs, Printers, Packages, Services, and Portals",
                            false,
                        ),
                        rows("Subsystem checks", get(move || Ok(p_diag.diagnostic_rows())), "No checks available", ""),
                    ],
                ),
                page.codecs_section(),
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use neodesk_services::maintenance::{CleanupItem, MediaClass, SmartStatus};

    use super::*;

    struct FakeMaintenance;

    impl MaintenanceBackend for FakeMaintenance {
        fn diagnostics(&self) -> Vec<DiagCheck> {
            vec![
                DiagCheck {
                    id: "audio",
                    title: "Audio & Sound Engine",
                    severity: DiagSeverity::Ok,
                    summary: "Healthy".to_owned(),
                    can_autofix: false,
                },
                DiagCheck {
                    id: "bluetooth",
                    title: "Bluetooth Wireless",
                    severity: DiagSeverity::Warning,
                    summary: "Soft blocked".to_owned(),
                    can_autofix: true,
                },
            ]
        }

        fn autofix_one(&self, id: &str) -> Res<String> {
            Ok(format!("fixed {id}"))
        }

        fn autofix_all(&self) -> Res<String> {
            Ok("fixed all".to_owned())
        }

        fn cleanup_report(&self) -> CleanupReport {
            CleanupReport {
                items: vec![CleanupItem {
                    id: "trash",
                    title: "Recycle Bin / Trash",
                    detail: "Deleted files",
                    bytes: 10 * 1024 * 1024,
                    privileged: false,
                }],
                total_bytes: 10 * 1024 * 1024,
            }
        }

        fn run_cleanup(&self) -> Res<String> {
            Ok("cleaned".to_owned())
        }

        fn volumes(&self) -> Vec<StorageVolume> {
            vec![
                StorageVolume {
                    device: PathBuf::from("/dev/nvme0n1p5"),
                    whole_disk: PathBuf::from("/dev/nvme0n1"),
                    mount_point: PathBuf::from("/"),
                    letter: Some('C'),
                    label: "Local Disk".to_owned(),
                    fstype: "ext4".to_owned(),
                    media: MediaClass::SsdWithTrim,
                    strategy: OptimizeStrategy::Trim,
                    smart: SmartStatus::Healthy("38°C".to_owned()),
                    total_bytes: 200 * 1024 * 1024 * 1024,
                    free_bytes: 80 * 1024 * 1024 * 1024,
                },
                StorageVolume {
                    device: PathBuf::from("/dev/sdb1"),
                    whole_disk: PathBuf::from("/dev/sdb"),
                    mount_point: PathBuf::from("/run/media/u/Archive"),
                    letter: Some('D'),
                    label: "Archive".to_owned(),
                    fstype: "ext4".to_owned(),
                    media: MediaClass::RotationalHdd,
                    strategy: OptimizeStrategy::Defrag,
                    smart: SmartStatus::Unavailable,
                    total_bytes: 1000 * 1024 * 1024 * 1024,
                    free_bytes: 400 * 1024 * 1024 * 1024,
                },
            ]
        }

        fn optimize_drive(&self, device: &Path) -> Res<String> {
            Ok(format!("optimized {}", device.display()))
        }

        fn optimize_all_drives(&self) -> Res<String> {
            Ok("optimized all".to_owned())
        }

        fn scan_drive(&self, device: &Path) -> Res<String> {
            Ok(format!("scanned {}", device.display()))
        }

        fn repair_drive(&self, device: &Path) -> Res<String> {
            Ok(format!("repaired {}", device.display()))
        }
    }

    #[test]
    fn maintenance_page_exposes_troubleshooter_cleanup_trim_defrag_and_repair() {
        let page = MaintenancePage::new(Rc::new(FakeMaintenance));
        assert!(page.health_summary().contains("1 issue detected"));
        assert_eq!(page.diagnostic_rows()[0].actions.len(), 0);
        assert_eq!(page.diagnostic_rows()[1].actions[0].label, "Fix");

        assert!(page.cleanup_summary().contains("10.0 MiB"));
        let opt = page.optimize_rows();
        assert_eq!(opt[0].actions[0].label, "TRIM");
        assert_eq!(opt[1].actions[0].label, "Defrag");

        let rep = page.repair_rows();
        assert_eq!(rep[0].actions.len(), 2);
        assert_eq!(rep[0].actions[0].label, "Scan");
        assert_eq!(rep[0].actions[1].label, "Repair");
    }
}
