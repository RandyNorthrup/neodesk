// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Unified NeoDesk OS update discovery, categorization, and Cloudflare edge channel client.
//!
//! Single source of truth shared by `Settings → System updates`, `App Store → Updates`, and the
//! background update checker:
//! - Reads `/etc/pacman.conf` and `/etc/pacman.d/neodesk-mirrorlist` to report the active
//!   Cloudflare Workers + R2 update channel (`stable` or `testing`) without exposing URLs to users.
//! - Queries pending Arch + `[neodesk]` package updates (non-root via `checkupdates` / `pacman -Qu`),
//!   Flatpak app updates, and optional `fwupdmgr` device firmware updates.
//! - Classifies every pending update into clear categories (`NeoDesk OS`, `Security`, `System`,
//!   `Apps`, `Firmware`) and detects whether a kernel upgrade requires a restart.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

/// Installed NeoDesk workspace version compiled into this binary.
pub const INSTALLED_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default official Cloudflare Workers + R2 update origin (free `*.workers.dev`, $0 egress).
pub const DEFAULT_UPDATE_ORIGIN: &str = "https://neodesk-updates.objectipy.workers.dev";

/// Path to the system-wide `[neodesk]` repository mirrorlist.
pub const NEODESK_MIRRORLIST_PATH: &str = "/etc/pacman.d/neodesk-mirrorlist";

/// Path to the system-wide Pacman configuration file.
pub const PACMAN_CONF_PATH: &str = "/etc/pacman.conf";

/// Allowed HTTPS origins for NeoDesk release & channel metadata.
const ALLOWED_CHANNEL_ORIGINS: &[&str] = &[
    "https://neodesk-updates.objectipy.workers.dev/",
    "https://github.com/RandyNorthrup/neodesk/",
    "https://objects.githubusercontent.com/",
    "https://release-assets.githubusercontent.com/",
];

/// Packages belonging to NeoDesk OS itself and its custom runtimes/themes.
const NEODESK_PACKAGES: &[&str] = &[
    "neodesk",
    "neodesk-live",
    "neodesk-keyring",
    "wine-neodesk",
    "opencl-mesa-neodesk",
    "win11-icon-theme-neodesk",
    "plangothic-fonts-neodesk",
    "app-fonts-neodesk",
    "ost-bin",
];

/// Core security-critical and kernel/system packages highlighted under `Security & System`.
const SECURITY_CORE_PREFIXES: &[&str] = &[
    "linux",
    "systemd",
    "glibc",
    "openssl",
    "gnutls",
    "nss",
    "nspr",
    "ca-certificates",
    "openssh",
    "sudo",
    "polkit",
    "mesa",
    "vulkan-",
    "intel-",
    "amd-",
    "pipewire",
    "wireplumber",
    "networkmanager",
    "wpa_supplicant",
    "iwd",
    "bluez",
    "curl",
    "gnupg",
    "pacman",
    "firefox",
    "chromium",
    "webkit",
    "qt6-",
    "gtk4",
];

/// Release channel served by the Cloudflare Workers + R2 update server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    /// Production-tested NeoDesk releases (recommended).
    Stable,
    /// Early preview builds for testing new features and Wine/compat updates.
    Testing,
}

impl UpdateChannel {
    /// Wire identifier used in URLs and `neodesk-helper configure-neodesk-repo`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Testing => "testing",
        }
    }

    /// Human-readable label shown in Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable (Recommended)",
            Self::Testing => "Testing (Early Preview)",
        }
    }

    /// Parse a channel string (`"stable"` or `"testing"`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "testing" => Some(Self::Testing),
            _ => None,
        }
    }

    /// Official Pacman `Server = ...` URL for this channel.
    #[must_use]
    pub fn mirror_server_line(self) -> String {
        format!("Server = {DEFAULT_UPDATE_ORIGIN}/{}/$arch", self.as_str())
    }

    /// Official `channel.json` URL for `arch` (e.g. `"x86_64"`).
    #[must_use]
    pub fn channel_json_url(self, arch: &str) -> String {
        format!("{DEFAULT_UPDATE_ORIGIN}/{}/{arch}/channel.json", self.as_str())
    }
}

/// High-level category shown to the user so updates are easy to understand at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UpdateCategory {
    /// NeoDesk OS desktop, compositor, compatibility runtime (`wine-neodesk`), icons, keyring.
    NeoDesk,
    /// Kernel, TLS/crypto, authentication, networking, GPU drivers, and browsers.
    Security,
    /// General Arch Linux system libraries and utilities.
    System,
    /// Desktop applications installed via Flatpak / Flathub.
    App,
    /// Hardware & UEFI device firmware updates via LVFS / `fwupd`.
    Firmware,
}

impl UpdateCategory {
    /// Concise badge label rendered alongside each update item.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::NeoDesk => "NeoDesk OS",
            Self::Security => "Security",
            Self::System => "System",
            Self::App => "App",
            Self::Firmware => "Firmware",
        }
    }

    /// Symbolic icon name representing this update category.
    #[must_use]
    pub const fn icon(self) -> &'static str {
        match self {
            Self::NeoDesk => "software-update-available-symbolic",
            Self::Security => "security-high-symbolic",
            Self::System => "emblem-system-symbolic",
            Self::App => "view-app-grid-symbolic",
            Self::Firmware => "computer-chip-symbolic",
        }
    }
}

/// Backend mechanism that will apply an [`UpdateItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateSource {
    /// Pacman (`[neodesk]`, `[core]`, `[extra]`, `[multilib]`).
    Pacman,
    /// Flatpak user/system installation.
    Flatpak,
    /// LVFS firmware (`fwupdmgr`).
    Fwupd,
}

/// A single pending update across any supported NeoDesk update source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateItem {
    /// Package, Flatpak app ID, or device identifier.
    pub name: String,
    /// Currently installed version (or `"installed"` when omitted).
    pub current: String,
    /// Target version to be installed.
    pub next: String,
    /// Plain-English category for grouping and summary counts.
    pub category: UpdateCategory,
    /// Underlying update provider.
    pub source: UpdateSource,
}

/// Active `[neodesk]` repository configuration detected on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoConfig {
    /// True when `[neodesk]` is active in `/etc/pacman.conf` and its mirrorlist exists.
    pub configured: bool,
    /// Active release channel (`Stable` by default).
    pub channel: UpdateChannel,
    /// Active server URL (for diagnostics / Advanced view only).
    pub server_url: String,
}

/// Metadata published in `channel.json` on the Cloudflare Workers + R2 edge server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelManifest {
    /// Channel name (`"stable"` or `"testing"`).
    pub channel: String,
    /// Latest `neodesk` package version listed in the manifest, if present.
    pub neodesk_version: Option<String>,
    /// ISO-8601 generation timestamp from the build server.
    pub generated_at: String,
    /// Map of package name -> version listed in `[neodesk]`.
    pub packages: BTreeMap<String, String>,
}

/// Complete snapshot of system, NeoDesk OS, app, and firmware update status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSummary {
    /// Installed NeoDesk OS version (`"0.1.0"`).
    pub installed_neodesk: String,
    /// Latest NeoDesk OS version reported by `[neodesk]` / Cloudflare `channel.json` / GitHub.
    pub latest_neodesk: Option<String>,
    /// All pending updates sorted by priority (`NeoDesk` → `Security` → `Firmware` → `App` → `System`).
    pub items: Vec<UpdateItem>,
    /// True when a newer kernel package has been installed than the currently booted kernel.
    pub reboot_required: bool,
    /// Running kernel release (`uname -r`).
    pub running_kernel: String,
    /// Active `[neodesk]` repository configuration.
    pub repo: RepoConfig,
}

impl UpdateSummary {
    /// Count of pending updates in `category`.
    #[must_use]
    pub fn count(&self, category: UpdateCategory) -> usize {
        self.items.iter().filter(|i| i.category == category).count()
    }

    /// True if any Flatpak updates are queued.
    #[must_use]
    pub fn has_flatpak_updates(&self) -> bool {
        self.items.iter().any(|i| i.source == UpdateSource::Flatpak)
    }

    /// True if any Pacman updates are queued.
    #[must_use]
    pub fn has_pacman_updates(&self) -> bool {
        self.items.iter().any(|i| i.source == UpdateSource::Pacman)
    }

    /// Plain-English top-level status summary for Settings and App Store headers.
    #[must_use]
    pub fn headline(&self) -> String {
        if self.items.is_empty() {
            if self.reboot_required {
                return format!("Up to date (NeoDesk v{}) — restart to finish kernel update", self.installed_neodesk);
            }
            return format!("Everything is up to date (NeoDesk v{})", self.installed_neodesk);
        }
        let total = self.items.len();
        let noun = if total == 1 { "update" } else { "updates" };
        let breakdown = self.breakdown();
        if breakdown.is_empty() {
            format!("{total} {noun} ready to install")
        } else {
            format!("{total} {noun} ready ({breakdown})")
        }
    }

    /// Concise category breakdown such as `"2 NeoDesk OS · 4 Security · 3 System"`.
    #[must_use]
    pub fn breakdown(&self) -> String {
        let mut parts = Vec::new();
        for cat in [
            UpdateCategory::NeoDesk,
            UpdateCategory::Security,
            UpdateCategory::Firmware,
            UpdateCategory::App,
            UpdateCategory::System,
        ] {
            let n = self.count(cat);
            if n > 0 {
                let label = match (cat, n) {
                    (UpdateCategory::App, 1) => "App",
                    (UpdateCategory::App, _) => "Apps",
                    _ => cat.badge(),
                };
                parts.push(format!("{n} {label}"));
            }
        }
        parts.join(" · ")
    }
}

/// Classify a Pacman package name into `NeoDesk`, `Security`, or `System`.
#[must_use]
pub fn classify_pacman_package(name: &str) -> UpdateCategory {
    let lower = name.to_ascii_lowercase();
    if NEODESK_PACKAGES.contains(&lower.as_str()) || lower.starts_with("neodesk-") {
        return UpdateCategory::NeoDesk;
    }
    if SECURITY_CORE_PREFIXES.iter().any(|p| lower == *p || lower.starts_with(p)) {
        return UpdateCategory::Security;
    }
    UpdateCategory::System
}

/// Parse lines of the form `<pkg> <old> -> <new>` produced by `checkupdates` or `pacman -Qu`.
#[must_use]
pub fn parse_pacman_updates(output: &str) -> Vec<UpdateItem> {
    let mut out = Vec::new();
    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 && parts[2] == "->" {
            let name = parts[0].to_owned();
            let category = classify_pacman_package(&name);
            out.push(UpdateItem {
                name,
                current: parts[1].to_owned(),
                next: parts[3].to_owned(),
                category,
                source: UpdateSource::Pacman,
            });
        }
    }
    out
}

/// Parse tab/whitespace-separated output of `flatpak remote-ls --updates --columns=application,version`.
#[must_use]
pub fn parse_flatpak_updates(output: &str) -> Vec<UpdateItem> {
    let mut out = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(app_id) = parts.next() else { continue };
        let next = parts.next().unwrap_or("latest").to_owned();
        out.push(UpdateItem {
            name: app_id.to_owned(),
            current: "installed".to_owned(),
            next,
            category: UpdateCategory::App,
            source: UpdateSource::Flatpak,
        });
    }
    out
}

/// Parse `fwupdmgr get-updates --json` output into [`UpdateItem`] entries.
#[must_use]
pub fn parse_fwupd_updates_json(json_text: &str) -> Vec<UpdateItem> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return Vec::new();
    };
    let Some(devices) = val.get("Devices").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devices {
        let name = dev.get("Name").and_then(serde_json::Value::as_str).unwrap_or("System Firmware").to_owned();
        let current = dev.get("Version").and_then(serde_json::Value::as_str).unwrap_or("current").to_owned();
        let next = dev
            .get("Releases")
            .and_then(serde_json::Value::as_array)
            .and_then(|rels| rels.first())
            .and_then(|r| r.get("Version"))
            .and_then(serde_json::Value::as_str);
        if let Some(next_ver) = next {
            out.push(UpdateItem {
                name,
                current,
                next: next_ver.to_owned(),
                category: UpdateCategory::Firmware,
                source: UpdateSource::Fwupd,
            });
        }
    }
    out
}

/// Parse a `channel.json` manifest served by the Cloudflare Workers + R2 edge server.
///
/// # Errors
/// Returns an error if the JSON is malformed or missing required fields.
pub fn parse_channel_manifest(json_text: &str) -> Result<ChannelManifest, String> {
    let val: serde_json::Value = serde_json::from_str(json_text).map_err(|err| format!("parse channel.json: {err}"))?;
    let channel = val.get("channel").and_then(serde_json::Value::as_str).unwrap_or("stable").to_owned();
    let generated_at = val
        .get("published_at")
        .or_else(|| val.get("generated_at"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut packages = BTreeMap::new();
    if let Some(arr) = val.get("packages").and_then(serde_json::Value::as_array) {
        for item in arr {
            if let (Some(name), Some(ver)) = (
                item.get("name").and_then(serde_json::Value::as_str),
                item.get("version").and_then(serde_json::Value::as_str),
            ) {
                packages.insert(name.to_owned(), ver.to_owned());
            }
        }
    } else if let Some(obj) = val.get("packages").and_then(serde_json::Value::as_object) {
        for (name, meta) in obj {
            if let Some(ver) = meta.get("version").and_then(serde_json::Value::as_str) {
                packages.insert(name.clone(), ver.to_owned());
            }
        }
    }
    let neodesk_version = packages.get("neodesk").map(|v| v.split('-').next().unwrap_or(v).to_owned());
    Ok(ChannelManifest { channel, neodesk_version, generated_at, packages })
}

/// Detect whether `[neodesk]` is configured in `pacman_conf` and parse `mirrorlist` content.
#[must_use]
pub fn detect_repo_config_from_str(pacman_conf: &str, mirrorlist: Option<&str>) -> RepoConfig {
    let has_section = pacman_conf.lines().any(|l| l.trim() == "[neodesk]");
    let server_url = mirrorlist
        .and_then(|text| {
            text.lines().find_map(|raw| {
                let line = raw.trim();
                if line.starts_with('#') {
                    return None;
                }
                let (k, v) = line.split_once('=')?;
                (k.trim() == "Server").then(|| v.trim().to_owned())
            })
        })
        .unwrap_or_else(|| format!("{DEFAULT_UPDATE_ORIGIN}/stable/$arch"));
    let channel = if server_url.contains("/testing/") { UpdateChannel::Testing } else { UpdateChannel::Stable };
    let configured = has_section && mirrorlist.is_some();
    RepoConfig { configured, channel, server_url }
}

/// Read live `[neodesk]` repository status from `/etc/pacman.conf` and `/etc/pacman.d/neodesk-mirrorlist`.
#[must_use]
pub fn detect_repo_config() -> RepoConfig {
    let conf = fs::read_to_string(PACMAN_CONF_PATH).unwrap_or_default();
    let mirror = fs::read_to_string(NEODESK_MIRRORLIST_PATH).ok();
    detect_repo_config_from_str(&conf, mirror.as_deref())
}

/// Return true if a kernel upgrade was installed since boot (running kernel module tree is gone).
///
/// Inside containers where no kernel packages are installed in `/usr/lib/modules`, returns `false`
/// rather than falsely claiming the host kernel is outdated.
#[must_use]
pub fn detect_reboot_required() -> (bool, String) {
    let running = fs::read_to_string("/proc/sys/kernel/osrelease").map_or_default(|s| s.trim().to_owned());
    if running.is_empty() {
        return (false, String::new());
    }
    let modules_root = Path::new("/usr/lib/modules");
    let has_installed_kernels =
        fs::read_dir(modules_root).is_ok_and(|mut rd| rd.any(|entry| entry.is_ok_and(|e| e.path().is_dir())));
    if !has_installed_kernels {
        return (false, running);
    }
    let modules_dir = modules_root.join(&running);
    (!modules_dir.is_dir(), running)
}

/// Query the currently installed `neodesk` version from pacman, falling back to `INSTALLED_VERSION`.
#[must_use]
pub fn installed_neodesk_version() -> String {
    if let Ok(out) = Command::new("pacman").args(["-Q", "neodesk"]).output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Some(ver) = stdout.split_whitespace().nth(1) {
            let core = ver.split('-').next().unwrap_or(ver).trim();
            if !core.is_empty() {
                return core.to_owned();
            }
        }
    }
    INSTALLED_VERSION.to_owned()
}

/// Fetch `channel.json` from the active Cloudflare Workers update origin (HTTPS allow-listed).
#[must_use]
pub fn fetch_channel_manifest(channel: UpdateChannel) -> Option<ChannelManifest> {
    let url = channel.channel_json_url(std::env::consts::ARCH);
    if !ALLOWED_CHANNEL_ORIGINS.iter().any(|prefix| url.starts_with(prefix)) {
        return None;
    }
    let out = Command::new("curl").args(["-fsSL", "--max-time", "5", &url]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_channel_manifest(&String::from_utf8_lossy(&out.stdout)).ok()
}

/// Query pending Pacman updates safely without root (`checkupdates` preferred, `pacman -Qu` fallback).
#[must_use]
pub fn check_pacman_updates() -> Vec<UpdateItem> {
    if let Ok(out) = Command::new("checkupdates").output() {
        match out.status.code() {
            Some(0) => return parse_pacman_updates(&String::from_utf8_lossy(&out.stdout)),
            Some(2) => return Vec::new(),
            _ => {}
        }
    }
    if let Ok(out) = Command::new("pacman").arg("-Qu").output()
        && out.status.success()
    {
        return parse_pacman_updates(&String::from_utf8_lossy(&out.stdout));
    }
    Vec::new()
}

/// Query pending Flatpak application updates without root.
#[must_use]
pub fn check_flatpak_updates() -> Vec<UpdateItem> {
    if let Ok(out) = Command::new("flatpak").args(["remote-ls", "--updates", "--columns=application,version"]).output()
        && out.status.success()
    {
        return parse_flatpak_updates(&String::from_utf8_lossy(&out.stdout));
    }
    Vec::new()
}

/// Query pending LVFS firmware updates if `fwupdmgr` is installed (zero-error skip otherwise).
#[must_use]
pub fn check_firmware_updates() -> Vec<UpdateItem> {
    if let Ok(out) = Command::new("fwupdmgr").args(["get-updates", "--json"]).output()
        && out.status.success()
    {
        return parse_fwupd_updates_json(&String::from_utf8_lossy(&out.stdout));
    }
    Vec::new()
}

/// Sort updates in human-helpful priority order: NeoDesk OS -> Security -> Firmware -> Apps -> System.
pub fn sort_updates(items: &mut [UpdateItem]) {
    let rank = |cat: UpdateCategory| match cat {
        UpdateCategory::NeoDesk => 0,
        UpdateCategory::Security => 1,
        UpdateCategory::Firmware => 2,
        UpdateCategory::App => 3,
        UpdateCategory::System => 4,
    };
    items.sort_by(|a, b| rank(a.category).cmp(&rank(b.category)).then_with(|| a.name.cmp(&b.name)));
}

/// Collect a complete unified update snapshot across `[neodesk]`, Arch Linux, Flatpak, and LVFS.
#[must_use]
pub fn check_all_updates() -> UpdateSummary {
    let repo = detect_repo_config();
    let installed_neodesk = installed_neodesk_version();
    let manifest = fetch_channel_manifest(repo.channel);

    let mut items = check_pacman_updates();
    items.extend(check_flatpak_updates());
    items.extend(check_firmware_updates());
    sort_updates(&mut items);

    let latest_neodesk = items
        .iter()
        .find(|i| i.name == "neodesk" && i.source == UpdateSource::Pacman)
        .map(|i| i.next.split('-').next().unwrap_or(&i.next).to_owned())
        .or_else(|| manifest.and_then(|m| m.neodesk_version));

    let (reboot_required, running_kernel) = detect_reboot_required();
    UpdateSummary { installed_neodesk, latest_neodesk, items, reboot_required, running_kernel, repo }
}

/// Apply all pending Flatpak updates for the current user session (non-root).
///
/// # Errors
/// Returns an error string if `flatpak update` fails.
pub fn update_flatpaks() -> Result<(), String> {
    if !Path::new("/usr/bin/flatpak").is_file() {
        return Ok(());
    }
    let status = Command::new("/usr/bin/flatpak")
        .args(["update", "-y", "--noninteractive"])
        .status()
        .map_err(|err| format!("failed to run flatpak update: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("flatpak update exited with status {}", status.code().unwrap_or(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_neodesk_security_and_system_packages() {
        assert_eq!(classify_pacman_package("neodesk"), UpdateCategory::NeoDesk);
        assert_eq!(classify_pacman_package("wine-neodesk"), UpdateCategory::NeoDesk);
        assert_eq!(classify_pacman_package("win11-icon-theme-neodesk"), UpdateCategory::NeoDesk);
        assert_eq!(classify_pacman_package("neodesk-keyring"), UpdateCategory::NeoDesk);
        assert_eq!(classify_pacman_package("linux-t2"), UpdateCategory::Security);
        assert_eq!(classify_pacman_package("openssl"), UpdateCategory::Security);
        assert_eq!(classify_pacman_package("mesa"), UpdateCategory::Security);
        assert_eq!(classify_pacman_package("ripgrep"), UpdateCategory::System);
    }

    #[test]
    fn parses_pacman_flatpak_and_fwupd_updates_and_builds_summary() {
        let mut items = parse_pacman_updates(
            "ripgrep 14.0.0-1 -> 14.1.0-1\nopenssl 3.4.0-1 -> 3.4.1-1\nwine-neodesk 11.10-1 -> 11.10-2\n",
        );
        items.extend(parse_flatpak_updates("com.spotify.Client\t1.2.50\n"));
        items.extend(parse_fwupd_updates_json(
            r#"{"Devices":[{"Name":"System BIOS","Version":"1.0.0","Releases":[{"Version":"1.1.0"}]}]}"#,
        ));
        sort_updates(&mut items);

        assert_eq!(items.len(), 5);
        assert_eq!(items[0].name, "wine-neodesk");
        assert_eq!(items[0].category, UpdateCategory::NeoDesk);
        assert_eq!(items[1].name, "openssl");
        assert_eq!(items[1].category, UpdateCategory::Security);
        assert_eq!(items[2].category, UpdateCategory::Firmware);
        assert_eq!(items[3].category, UpdateCategory::App);
        assert_eq!(items[4].category, UpdateCategory::System);

        let summary = UpdateSummary {
            installed_neodesk: "0.1.0".to_owned(),
            latest_neodesk: Some("0.1.0".to_owned()),
            items,
            reboot_required: false,
            running_kernel: "6.14.0".to_owned(),
            repo: RepoConfig {
                configured: true,
                channel: UpdateChannel::Stable,
                server_url: format!("{DEFAULT_UPDATE_ORIGIN}/stable/$arch"),
            },
        };
        assert_eq!(summary.headline(), "5 updates ready (1 NeoDesk OS · 1 Security · 1 Firmware · 1 App · 1 System)");
    }

    #[test]
    fn parses_repo_config_and_channel_manifest() {
        let conf = "[options]\n[neodesk]\nInclude = /etc/pacman.d/neodesk-mirrorlist\n";
        let mirror = "Server = https://neodesk-updates.objectipy.workers.dev/testing/$arch\n";
        let cfg = detect_repo_config_from_str(conf, Some(mirror));
        assert!(cfg.configured);
        assert_eq!(cfg.channel, UpdateChannel::Testing);

        let manifest = parse_channel_manifest(
            r#"{"schema":1,"channel":"stable","published_at":"2026-12-16T17:00:00Z","packages":[{"name":"neodesk","version":"0.2.0-1"}]}"#,
        )
        .expect("parse manifest");
        assert_eq!(manifest.channel, "stable");
        assert_eq!(manifest.generated_at, "2026-12-16T17:00:00Z");
        assert_eq!(manifest.neodesk_version.as_deref(), Some("0.2.0"));
    }
}
