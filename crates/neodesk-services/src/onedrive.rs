// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Microsoft `OneDrive` cloud sync, Known Folder backup (`Desktop`, `Documents`, `Pictures`,
//! plus user-selected folders), and live File Explorer / Settings status (`H86`).
//!
//! Authentication tokens live strictly inside `$XDG_CONFIG_HOME/neodesk/rclone/rclone.conf` (`0600`)
//! managed by official `rclone` (supporting both Personal Microsoft accounts and Enterprise
//! Microsoft 365 / Entra ID / `SharePoint` `OneDrive`). Nothing sensitive is ever logged or written
//! into `onedrive.toml` or `onedrive-status.json`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use neodesk_core::paths::XdgDirs;
use serde::{Deserialize, Serialize};

/// Default `rclone` remote section name for NeoDesk's native `OneDrive` integration.
pub const DEFAULT_REMOTE_NAME: &str = "neodesk-onedrive";
/// What a user reads when the sync tool is missing.
const SERVICE_UNAVAILABLE: &str = "OneDrive sync service is unavailable — check System Updates to repair it.";

/// User configuration for native Microsoft `OneDrive` backup & sync (`$XDG_CONFIG_HOME/neodesk/onedrive.toml`).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OneDriveConfig {
    /// Whether automatic background `OneDrive` sync is enabled.
    pub enabled: bool,
    /// Friendly display name shown in File Explorer sidebar & Home (e.g. `"OneDrive"` or `"OneDrive — Contoso"`).
    pub account_label: String,
    /// Remote name inside `$XDG_CONFIG_HOME/neodesk/rclone/rclone.conf`.
    pub remote_name: String,
    /// Local `OneDrive` mirror folder (default `~/OneDrive`).
    pub local_root: PathBuf,
    /// Automatically back up `~/Desktop` to `OneDrive` (`Desktop/`).
    pub backup_desktop: bool,
    /// Automatically back up `~/Documents` to `OneDrive` (`Documents/`).
    pub backup_documents: bool,
    /// Automatically back up `~/Pictures` to `OneDrive` (`Pictures/`).
    pub backup_pictures: bool,
    /// Additional user-selected folders (relative to `$HOME`, e.g. `"Music"`, `"Saved Games"`, `"Projects"`).
    pub extra_folders: Vec<String>,
    /// Sync cadence in seconds (default 300s / 5 minutes).
    pub sync_interval_secs: u64,
}

impl Default for OneDriveConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            account_label: "OneDrive".to_owned(),
            remote_name: DEFAULT_REMOTE_NAME.to_owned(),
            local_root: PathBuf::new(),
            backup_desktop: true,
            backup_documents: true,
            backup_pictures: true,
            extra_folders: Vec::new(),
            sync_interval_secs: 300,
        }
    }
}

impl OneDriveConfig {
    /// Resolve `local_root`, defaulting to `dirs.home/OneDrive` when unset.
    #[must_use]
    pub fn resolved_root(&self, dirs: &XdgDirs) -> PathBuf {
        if self.local_root.as_os_str().is_empty() { dirs.home.join("OneDrive") } else { self.local_root.clone() }
    }

    /// Non-empty display label for File Explorer & Settings.
    #[must_use]
    pub fn display_label(&self) -> &str {
        let trimmed = self.account_label.trim();
        if trimmed.is_empty() { "OneDrive" } else { trimmed }
    }
}

/// Live `OneDrive` sync state rendered as badges in File Explorer and Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    /// No Microsoft account linked yet.
    #[default]
    NotConnected,
    /// Connected and all selected folders are up to date.
    UpToDate,
    /// Currently transferring files with Microsoft `OneDrive`.
    Syncing,
    /// User paused background syncing.
    Paused,
    /// Last sync encountered an error (details in [`OneDriveStatus::message`]).
    Error,
}

/// Persisted live sync status (`$XDG_STATE_HOME/neodesk/onedrive-status.json`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OneDriveStatus {
    /// Whether an active `OneDrive` remote is configured.
    pub connected: bool,
    /// Current sync badge state.
    pub state: SyncState,
    /// Short human-readable summary shown in tooltips and Settings.
    pub message: String,
    /// Display label (`"OneDrive"` or `"OneDrive — <Org>"`).
    pub account_label: String,
    /// Resolved local `OneDrive` folder (`~/OneDrive`).
    pub local_root: PathBuf,
    /// Cloud storage used in bytes (from `rclone about --json`).
    pub used_bytes: Option<u64>,
    /// Cloud storage capacity in bytes (from `rclone about --json`).
    pub total_bytes: Option<u64>,
    /// Cloud storage free in bytes (from `rclone about --json`).
    pub free_bytes: Option<u64>,
    /// Unix epoch timestamp of the most recent completed sync.
    pub last_sync_unix: Option<u64>,
    /// Total synced files currently present inside `local_root`.
    pub files_synced: u64,
    /// Names of folders currently included in `OneDrive` backup.
    pub backed_up_folders: Vec<String>,
}

/// One local folder queued for `OneDrive` backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFolder {
    /// Display name & remote subfolder name (e.g. `"Desktop"`, `"Documents"`, `"Pictures"`).
    pub name: String,
    /// Absolute local folder path on this machine.
    pub local_path: PathBuf,
    /// Whether this is one of the 3 standard Known Folders (`Desktop`, `Documents`, `Pictures`).
    pub is_known_folder: bool,
}

/// An additional active cloud storage / backup root discovered in `$HOME` (`H137`), such as
/// Apple `iCloud Drive`, Dropbox, Google Drive, Nextcloud, or Proton Drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRoot {
    /// User-facing display name (e.g. `"iCloud Drive"`, `"Dropbox"`, `"Google Drive"`).
    pub label: String,
    /// Absolute path inside `$HOME`.
    pub path: PathBuf,
    /// Bespoke or theme icon name for File Explorer & Settings.
    pub icon_name: String,
    /// Count of regular files inside this cloud root (bounded depth).
    pub file_count: u64,
}

/// Discover active non-`OneDrive` cloud storage & backup roots present in `home` (`H137`) so File
/// Explorer automatically integrates `iCloud Drive`, Dropbox, Google Drive, Nextcloud, and Proton Drive.
#[must_use]
pub fn discover_extra_cloud_roots(home: &Path) -> Vec<CloudRoot> {
    const PROVIDERS: [(&str, &str, &str); 5] = [
        ("iCloudDrive", "iCloud Drive", "neodesk-icloud"),
        ("Dropbox", "Dropbox", "folder-cloud"),
        ("Google Drive", "Google Drive", "folder-cloud"),
        ("Nextcloud", "Nextcloud", "folder-cloud"),
        ("Proton Drive", "Proton Drive", "folder-cloud"),
    ];
    let mut out = Vec::new();
    for (folder, label, icon) in PROVIDERS {
        let path = home.join(folder);
        if path.is_dir() {
            let file_count = count_files(&path);
            out.push(CloudRoot { label: label.to_owned(), path, icon_name: icon.to_owned(), file_count });
        }
    }
    out
}

/// Cloud storage quota returned by `rclone about --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CloudQuota {
    /// Bytes currently used on `OneDrive`.
    pub used: Option<u64>,
    /// Total `OneDrive` quota in bytes.
    pub total: Option<u64>,
    /// Free bytes remaining on `OneDrive`.
    pub free: Option<u64>,
}

/// Path to `$XDG_CONFIG_HOME/neodesk/onedrive.toml`.
#[must_use]
pub fn config_path(dirs: &XdgDirs) -> PathBuf {
    dirs.config_home.join("neodesk").join("onedrive.toml")
}

/// Path to `$XDG_CONFIG_HOME/neodesk/rclone/rclone.conf` (`0600`).
#[must_use]
pub fn rclone_config_path(dirs: &XdgDirs) -> PathBuf {
    dirs.config_home.join("neodesk").join("rclone").join("rclone.conf")
}

/// Path to `$XDG_STATE_HOME/neodesk/onedrive-status.json`.
#[must_use]
pub fn status_path(dirs: &XdgDirs) -> PathBuf {
    dirs.state_home.join("neodesk").join("onedrive-status.json")
}

/// Whether `rclone` is installed and executable on `$PATH`.
#[must_use]
pub fn rclone_available() -> bool {
    Command::new("rclone")
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Load `OneDrive` configuration, returning clean defaults when no file exists yet.
#[must_use]
pub fn load_config(dirs: &XdgDirs) -> OneDriveConfig {
    let path = config_path(dirs);
    let mut cfg =
        fs::read_to_string(&path).ok().and_then(|raw| toml::from_str::<OneDriveConfig>(&raw).ok()).unwrap_or_default();
    if cfg.local_root.as_os_str().is_empty() {
        cfg.local_root = dirs.home.join("OneDrive");
    }
    if cfg.remote_name.trim().is_empty() {
        DEFAULT_REMOTE_NAME.clone_into(&mut cfg.remote_name);
    }
    cfg
}

/// Atomically persist `cfg` to `$XDG_CONFIG_HOME/neodesk/onedrive.toml` with `0600` permissions.
///
/// # Errors
/// Returns a descriptive error string if the config cannot be serialized or written.
pub fn save_config(dirs: &XdgDirs, cfg: &OneDriveConfig) -> Result<(), String> {
    let path = config_path(dirs);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
    }
    let body = toml::to_string_pretty(cfg).map_err(|e| format!("serialize onedrive.toml: {e}"))?;
    write_private_atomic(&path, body.as_bytes())
}

/// Read the latest persisted `OneDrive` sync status, synthesizing an accurate default when absent.
#[must_use]
pub fn read_status(dirs: &XdgDirs) -> OneDriveStatus {
    let cfg = load_config(dirs);
    let configured = is_remote_configured(dirs, &cfg.remote_name);
    let folders: Vec<String> = selected_backup_folders(&dirs.home, &cfg).into_iter().map(|f| f.name).collect();
    let local_root = cfg.resolved_root(dirs);
    let mut status = fs::read_to_string(status_path(dirs))
        .ok()
        .and_then(|raw| serde_json::from_str::<OneDriveStatus>(&raw).ok())
        .unwrap_or_default();
    status.connected = configured;
    cfg.display_label().clone_into(&mut status.account_label);
    status.local_root = local_root;
    status.backed_up_folders = folders;
    if !configured {
        status.state = SyncState::NotConnected;
        if status.message.is_empty() {
            "Sign in to back up Desktop, Documents & Pictures".clone_into(&mut status.message);
        }
    } else if !cfg.enabled && status.state != SyncState::Syncing {
        status.state = SyncState::Paused;
        "Sync paused".clone_into(&mut status.message);
    } else if status.state == SyncState::NotConnected {
        status.state = SyncState::UpToDate;
        "Connected to Microsoft OneDrive".clone_into(&mut status.message);
    }
    status
}

/// Atomically persist `status` to `$XDG_STATE_HOME/neodesk/onedrive-status.json`.
///
/// # Errors
/// Returns a descriptive error string on filesystem failure.
pub fn write_status(dirs: &XdgDirs, status: &OneDriveStatus) -> Result<(), String> {
    let path = status_path(dirs);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create state dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(status).map_err(|e| format!("serialize onedrive status: {e}"))?;
    write_private_atomic(&path, body.as_bytes())
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Validate and normalize a user-selected extra backup folder relative to `home`.
/// Rejects path traversal (`..`) and paths outside `home` so a user never accidentally uploads `/` or `/etc`.
#[must_use]
pub fn sanitize_extra_folder(home: &Path, input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    let rel = if candidate.is_absolute() { candidate.strip_prefix(home).ok()? } else { candidate };
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    Some(clean.to_string_lossy().into_owned())
}

/// Return the ordered list of local folders selected for `OneDrive` backup (Known Folders + custom selections).
#[must_use]
pub fn selected_backup_folders(home: &Path, cfg: &OneDriveConfig) -> Vec<BackupFolder> {
    let mut out = Vec::new();
    let known =
        [("Desktop", cfg.backup_desktop), ("Documents", cfg.backup_documents), ("Pictures", cfg.backup_pictures)];
    for (name, enabled) in known {
        if enabled {
            out.push(BackupFolder { name: name.to_owned(), local_path: home.join(name), is_known_folder: true });
        }
    }
    for raw in &cfg.extra_folders {
        let Some(rel) = sanitize_extra_folder(home, raw) else {
            continue;
        };
        if out.iter().any(|f| f.name.eq_ignore_ascii_case(&rel)) {
            continue;
        }
        out.push(BackupFolder { name: rel.clone(), local_path: home.join(&rel), is_known_folder: false });
    }
    out
}

/// Check whether `[remote_name]` is configured inside `$XDG_CONFIG_HOME/neodesk/rclone/rclone.conf`.
#[must_use]
pub fn is_remote_configured(dirs: &XdgDirs, remote_name: &str) -> bool {
    let path = rclone_config_path(dirs);
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    let header = format!("[{}]", remote_name.trim());
    raw.lines().any(|line| line.trim() == header)
}

/// Parse `rclone about --json` output into a [`CloudQuota`].
#[must_use]
pub fn parse_rclone_about_json(json: &str) -> CloudQuota {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json) else {
        return CloudQuota::default();
    };
    CloudQuota {
        used: val.get("used").and_then(serde_json::Value::as_u64),
        total: val.get("total").and_then(serde_json::Value::as_u64),
        free: val.get("free").and_then(serde_json::Value::as_u64),
    }
}

/// Query cloud storage usage for `remote_name` via `rclone about --json`.
#[must_use]
pub fn query_cloud_quota(dirs: &XdgDirs, remote_name: &str) -> CloudQuota {
    let cfg_file = rclone_config_path(dirs);
    let Ok(out) = Command::new("rclone")
        .arg("about")
        .arg(format!("{remote_name}:"))
        .arg("--json")
        .arg("--config")
        .arg(&cfg_file)
        .stdin(Stdio::null())
        .output()
    else {
        return CloudQuota::default();
    };
    if !out.status.success() {
        return CloudQuota::default();
    }
    parse_rclone_about_json(&String::from_utf8_lossy(&out.stdout))
}

/// Launch Microsoft `OAuth2` sign-in via `rclone config create` (supports Personal, Microsoft 365
/// Enterprise / Entra ID, and `SharePoint` `OneDrive`), enable automatic background sync, and perform
/// an initial sync.
///
/// # Errors
/// Returns a user-facing error if `rclone` is unavailable or sign-in was cancelled/failed.
pub fn connect_interactive(dirs: &XdgDirs) -> Result<OneDriveStatus, String> {
    if !rclone_available() {
        return Err(SERVICE_UNAVAILABLE.to_owned());
    }
    let mut cfg = load_config(dirs);
    let rclone_cfg = rclone_config_path(dirs);
    if let Some(parent) = rclone_cfg.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create rclone config dir: {e}"))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    // `rclone config create <name> onedrive` opens the system browser to login.microsoftonline.com
    // using NeoDesk OS's official registered multi-tenant + personal Microsoft Entra ID public
    // client (PKCE, zero secret) and auto-selects the primary OneDrive drive.
    let output = Command::new("rclone")
        .arg("config")
        .arg("create")
        .arg(&cfg.remote_name)
        .arg("onedrive")
        .arg(format!("client_id={}", crate::calendar::oauth::DEFAULT_MICROSOFT_CLIENT_ID))
        .arg("--config")
        .arg(&rclone_cfg)
        .arg("--non-interactive=false")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("launch OneDrive sign-in: {e}"))?;

    if !output.status.success() || !is_remote_configured(dirs, &cfg.remote_name) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.lines().last().unwrap_or("Microsoft sign-in did not complete").trim();
        return Err(format!("OneDrive sign-in failed: {msg}"));
    }
    let _ = fs::set_permissions(&rclone_cfg, fs::Permissions::from_mode(0o600));

    cfg.enabled = true;
    save_config(dirs, &cfg)?;
    let _ = fs::create_dir_all(cfg.resolved_root(dirs));
    set_timer_enabled(true);
    sync_now(dirs)
}

/// Disconnect Microsoft `OneDrive` cleanly without deleting any local user files.
///
/// # Errors
/// Returns a descriptive error string if saving config/status fails.
pub fn disconnect(dirs: &XdgDirs) -> Result<OneDriveStatus, String> {
    let mut cfg = load_config(dirs);
    let rclone_cfg = rclone_config_path(dirs);
    if rclone_cfg.is_file() && rclone_available() {
        let _ = Command::new("rclone")
            .arg("config")
            .arg("delete")
            .arg(&cfg.remote_name)
            .arg("--config")
            .arg(&rclone_cfg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    cfg.enabled = false;
    save_config(dirs, &cfg)?;
    set_timer_enabled(false);
    let status = OneDriveStatus {
        connected: false,
        state: SyncState::NotConnected,
        message: "Disconnected — local files preserved".to_owned(),
        account_label: cfg.display_label().to_owned(),
        local_root: cfg.resolved_root(dirs),
        backed_up_folders: selected_backup_folders(&dirs.home, &cfg).into_iter().map(|f| f.name).collect(),
        ..OneDriveStatus::default()
    };
    write_status(dirs, &status)?;
    Ok(status)
}

/// Enable or disable the `systemd --user` `neodesk-onedrive.timer` background sync unit.
pub fn set_timer_enabled(enable: bool) {
    let action = if enable { "enable" } else { "disable" };
    let _ = Command::new("systemctl")
        .args(["--user", action, "--now", "neodesk-onedrive.timer"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Count regular files inside `root` (bounded depth for fast UI feedback).
fn count_files(root: &Path) -> u64 {
    fn walk(dir: &Path, depth: usize, total: &mut u64) {
        if depth > 12 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_file() {
                *total += 1;
            } else if ft.is_dir() {
                walk(&entry.path(), depth + 1, total);
            }
        }
    }
    let mut total = 0;
    walk(root, 0, &mut total);
    total
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn run_rclone_copy(rclone_cfg: &Path, src: &str, dst: &str) -> Result<(), String> {
    let out = Command::new("rclone")
        .args([
            "copy",
            src,
            dst,
            "--update",
            "--create-empty-src-dirs",
            "--transfers",
            "2",
            "--checkers",
            "4",
            "--config",
        ])
        .arg(rclone_cfg)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("run rclone copy: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("transfer failed");
        return Err(tail.trim().to_owned());
    }
    Ok(())
}

fn sync_all_folders(
    rclone_cfg: &Path,
    local_root: &Path,
    remote_root: &str,
    folders: &[BackupFolder],
) -> Result<(), String> {
    // 1. Back up each enabled Known Folder & user-selected folder into ~/OneDrive/<Folder>
    //    so every backed-up folder is natively browsable inside File Explorer → OneDrive.
    for folder in folders {
        if !folder.local_path.is_dir() {
            continue;
        }
        let mirror_dir = local_root.join(&folder.name);
        fs::create_dir_all(&mirror_dir).map_err(|e| format!("create mirror {}: {e}", mirror_dir.display()))?;
        run_rclone_copy(rclone_cfg, &folder.local_path.to_string_lossy(), &mirror_dir.to_string_lossy())?;
    }
    // 2. Push newer local changes in ~/OneDrive -> OneDrive cloud.
    run_rclone_copy(rclone_cfg, &local_root.to_string_lossy(), remote_root)?;
    // 3. Pull newer cloud changes from OneDrive -> ~/OneDrive.
    run_rclone_copy(rclone_cfg, remote_root, &local_root.to_string_lossy())?;
    // 4. Propagate newer cloud edits inside backed-up Known Folders back to the local folders.
    for folder in folders {
        let mirror_dir = local_root.join(&folder.name);
        if mirror_dir.is_dir() && folder.local_path.is_dir() {
            run_rclone_copy(rclone_cfg, &mirror_dir.to_string_lossy(), &folder.local_path.to_string_lossy())?;
        }
    }
    Ok(())
}

/// Run a non-destructive `OneDrive` backup & sync pass right now:
/// 1. Backs up each enabled Known Folder (`Desktop`, `Documents`, `Pictures`) and custom folder
///    into both `~/OneDrive/<Folder>` (local mirror visible natively in File Explorer) and
///    `<remote>:<Folder>` in Microsoft `OneDrive`;
/// 2. Pulls any newer cloud-side changes from `<remote>:` back into `~/OneDrive` (`rclone copy --update`)
///    without ever deleting local user files;
/// 3. Refreshes cloud quota & `onedrive-status.json`.
///
/// # Errors
/// Returns a descriptive error string when `OneDrive` is not connected, `rclone` is missing, or transfer fails.
pub fn sync_now(dirs: &XdgDirs) -> Result<OneDriveStatus, String> {
    let cfg = load_config(dirs);
    let local_root = cfg.resolved_root(dirs);
    let folders = selected_backup_folders(&dirs.home, &cfg);
    let folder_names: Vec<String> = folders.iter().map(|f| f.name.clone()).collect();

    if !is_remote_configured(dirs, &cfg.remote_name) {
        let status = OneDriveStatus {
            connected: false,
            state: SyncState::NotConnected,
            message: "Sign in to back up Desktop, Documents & Pictures".to_owned(),
            account_label: cfg.display_label().to_owned(),
            local_root,
            backed_up_folders: folder_names,
            ..OneDriveStatus::default()
        };
        let _ = write_status(dirs, &status);
        return Err("OneDrive is not connected yet".to_owned());
    }
    if !rclone_available() {
        return Err(SERVICE_UNAVAILABLE.to_owned());
    }

    fs::create_dir_all(&local_root).map_err(|e| format!("create OneDrive folder: {e}"))?;
    let rclone_cfg = rclone_config_path(dirs);

    let mut syncing = read_status(dirs);
    syncing.connected = true;
    syncing.state = SyncState::Syncing;
    "Syncing with Microsoft OneDrive…".clone_into(&mut syncing.message);
    syncing.backed_up_folders.clone_from(&folder_names);
    let _ = write_status(dirs, &syncing);

    let remote_root = format!("{}:", cfg.remote_name);
    let sync_result = sync_all_folders(&rclone_cfg, &local_root, &remote_root, &folders);

    let quota = query_cloud_quota(dirs, &cfg.remote_name);
    let files_synced = count_files(&local_root);
    match sync_result {
        Ok(()) => {
            let status = OneDriveStatus {
                connected: true,
                state: SyncState::UpToDate,
                message: format!("Up to date · {} synced", format_file_count(files_synced)),
                account_label: cfg.display_label().to_owned(),
                local_root,
                used_bytes: quota.used,
                total_bytes: quota.total,
                free_bytes: quota.free,
                last_sync_unix: Some(unix_now()),
                files_synced,
                backed_up_folders: folder_names,
            };
            write_status(dirs, &status)?;
            Ok(status)
        }
        Err(err) => {
            let status = OneDriveStatus {
                connected: true,
                state: SyncState::Error,
                message: err.clone(),
                account_label: cfg.display_label().to_owned(),
                local_root,
                used_bytes: quota.used,
                total_bytes: quota.total,
                free_bytes: quota.free,
                last_sync_unix: syncing.last_sync_unix,
                files_synced,
                backed_up_folders: folder_names,
            };
            let _ = write_status(dirs, &status);
            Err(err)
        }
    }
}

fn format_file_count(n: u64) -> String {
    if n == 1 { "1 file".to_owned() } else { format!("{n} files") }
}

/// Convenience helper to add a custom folder to `OneDrive` backup and persist `onedrive.toml`.
///
/// # Errors
/// Returns a descriptive error if the path is invalid or outside `$HOME`.
pub fn add_backup_folder(dirs: &XdgDirs, folder: &str) -> Result<OneDriveConfig, String> {
    let clean = sanitize_extra_folder(&dirs.home, folder)
        .ok_or_else(|| "Folder must be inside your Home directory".to_owned())?;
    let mut cfg = load_config(dirs);
    if !cfg.extra_folders.iter().any(|f| f.eq_ignore_ascii_case(&clean)) {
        cfg.extra_folders.push(clean);
        save_config(dirs, &cfg)?;
    }
    Ok(cfg)
}

/// Remove a custom folder from `extra_folders` and persist `onedrive.toml`.
///
/// # Errors
/// Returns an error if saving fails.
pub fn remove_backup_folder(dirs: &XdgDirs, folder: &str) -> Result<OneDriveConfig, String> {
    let mut cfg = load_config(dirs);
    cfg.extra_folders.retain(|f| !f.eq_ignore_ascii_case(folder));
    save_config(dirs, &cfg)?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.join("home"),
            config_home: root.join("config"),
            data_home: root.join("data"),
            state_home: root.join("state"),
            cache_home: root.join("cache"),
            runtime_dir: Some(root.join("run")),
        }
    }

    #[test]
    fn config_roundtrips_and_sanitizes_extra_folders() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        fs::create_dir_all(&dirs.home).expect("home");

        assert_eq!(sanitize_extra_folder(&dirs.home, "Projects/Notes").as_deref(), Some("Projects/Notes"));
        assert_eq!(
            sanitize_extra_folder(&dirs.home, &dirs.home.join("Saved Games").to_string_lossy()).as_deref(),
            Some("Saved Games")
        );
        assert_eq!(sanitize_extra_folder(&dirs.home, "../etc/passwd"), None);
        assert_eq!(sanitize_extra_folder(&dirs.home, "/etc/shadow"), None);

        let cfg = OneDriveConfig {
            enabled: true,
            account_label: "OneDrive — NeoDesk".to_owned(),
            backup_desktop: true,
            backup_documents: true,
            backup_pictures: false,
            extra_folders: vec!["Projects".to_owned(), "../escape".to_owned()],
            ..OneDriveConfig::default()
        };
        save_config(&dirs, &cfg).expect("save");
        let loaded = load_config(&dirs);
        assert_eq!(loaded.account_label, "OneDrive — NeoDesk");
        assert!(loaded.enabled);
        let folders = selected_backup_folders(&dirs.home, &loaded);
        let names: Vec<&str> = folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["Desktop", "Documents", "Projects"]);
    }

    #[test]
    fn parses_rclone_about_quota_json() {
        let q = parse_rclone_about_json(r#"{"total": 1099511627776, "used": 4294967296, "free": 1095216660480}"#);
        assert_eq!(q.total, Some(1_099_511_627_776));
        assert_eq!(q.used, Some(4_294_967_296));
        assert_eq!(q.free, Some(1_095_216_660_480));
        assert_eq!(parse_rclone_about_json("invalid"), CloudQuota::default());
    }

    #[test]
    fn end_to_end_rclone_sync_backs_up_known_and_custom_folders_and_pulls_cloud_files() {
        if !rclone_available() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let cloud_remote_dir = tmp.path().join("mock-onedrive-cloud");
        fs::create_dir_all(dirs.home.join("Desktop")).expect("desktop");
        fs::create_dir_all(dirs.home.join("Documents")).expect("docs");
        fs::create_dir_all(dirs.home.join("Pictures")).expect("pics");
        fs::create_dir_all(dirs.home.join("Work")).expect("work");
        fs::create_dir_all(&cloud_remote_dir).expect("cloud");

        fs::write(dirs.home.join("Desktop/todo.txt"), b"finish neodesk").expect("write desktop");
        fs::write(dirs.home.join("Documents/report.md"), b"# Q4 Report").expect("write docs");
        fs::write(dirs.home.join("Work/notes.txt"), b"custom folder backup").expect("write work");
        fs::write(cloud_remote_dir.join("FromCloud.txt"), b"synced down from cloud").expect("write cloud");

        // Configure an rclone alias remote pointing at cloud_remote_dir (exercises real rclone binary end-to-end).
        let rcfg = rclone_config_path(&dirs);
        fs::create_dir_all(rcfg.parent().expect("parent")).expect("mkdir");
        fs::write(&rcfg, format!("[{DEFAULT_REMOTE_NAME}]\ntype = alias\nremote = {}\n", cloud_remote_dir.display()))
            .expect("write rclone.conf");

        let cfg = OneDriveConfig {
            enabled: true,
            account_label: "OneDrive — Enterprise".to_owned(),
            backup_desktop: true,
            backup_documents: true,
            backup_pictures: true,
            extra_folders: vec!["Work".to_owned()],
            ..OneDriveConfig::default()
        };
        save_config(&dirs, &cfg).expect("save cfg");

        let status = sync_now(&dirs).expect("sync_now");
        assert!(status.connected);
        assert_eq!(status.state, SyncState::UpToDate);
        assert_eq!(status.files_synced, 4);
        assert!(status.last_sync_unix.is_some());
        // Verify local ~/OneDrive mirror AND remote cloud both received Known Folders + custom folder + pulled cloud file!
        assert_eq!(fs::read_to_string(cloud_remote_dir.join("Desktop/todo.txt")).expect("c1"), "finish neodesk");
        assert_eq!(fs::read_to_string(cloud_remote_dir.join("Documents/report.md")).expect("c2"), "# Q4 Report");
        assert_eq!(fs::read_to_string(cloud_remote_dir.join("Work/notes.txt")).expect("c3"), "custom folder backup");
        assert_eq!(
            fs::read_to_string(dirs.home.join("OneDrive/FromCloud.txt")).expect("pull"),
            "synced down from cloud"
        );
    }
}
