// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Unified NeoDesk OS, security, system, app, and firmware updates backend for `Settings → System updates`.
//!
//! Powered by [`neodesk_services::updates`]:
//! - Cloudflare Workers + R2 signed `[neodesk]` repository (`neodesk`, `wine-neodesk`,
//!   `win11-icon-theme-neodesk`, `ost-bin`, `neodesk-keyring`) with automatic fallback to official
//!   GitHub Releases (`SHA256SUMS`-verified) when a release is not yet mirrored.
//! - Arch Linux security & system packages, Flatpak apps, and optional LVFS firmware updates —
//!   applied in a single 1-click Polkit-authenticated transaction via `neodesk-helper system-upgrade`.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use neodesk_core::{helper, paths};
use neodesk_services::disks::{self, SnapshotInfo};
use neodesk_services::updates::{self, INSTALLED_VERSION, UpdateChannel, UpdateItem, UpdateSource, UpdateSummary};

use crate::settings::controls::{Res, SettingError};

const RELEASE_API_URL: &str = "https://api.github.com/repos/RandyNorthrup/neodesk/releases/latest";
const ALLOWED_URL_PREFIXES: &[&str] = &[
    "https://neodesk-updates.objectipy.workers.dev/",
    "https://github.com/RandyNorthrup/neodesk/",
    "https://objects.githubusercontent.com/",
    "https://release-assets.githubusercontent.com/",
];

/// Verified GitHub Release asset metadata for a fallback NeoDesk OS upgrade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeoDeskRelease {
    /// Release tag (`"v0.2.0"`).
    pub tag: String,
    /// Semantic version without leading `v` (`"0.2.0"`).
    pub version: String,
    /// Arch package filename (`"neodesk-0.2.0-1-x86_64.pkg.tar.zst"`).
    pub package_name: String,
    /// HTTPS download URL for the Arch package.
    pub package_url: String,
    /// HTTPS download URL for `SHA256SUMS`.
    pub checksums_url: String,
}

/// Parse a semantic version (`"v0.2.1"` or `"0.2.1-rc1"`) into `(major, minor, patch)`.
#[must_use]
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

/// Return true if `latest` is strictly newer than `installed`.
#[must_use]
pub fn is_newer_version(installed: &str, latest: &str) -> bool {
    match (parse_semver(installed), parse_semver(latest)) {
        (Some(cur), Some(next)) => next > cur,
        _ => false,
    }
}

fn is_allowed_release_url(url: &str) -> bool {
    ALLOWED_URL_PREFIXES.iter().any(|prefix| url.starts_with(prefix))
}

/// Parse GitHub `/releases/latest` JSON into a validated [`NeoDeskRelease`].
///
/// # Errors
/// Returns an error if the JSON is invalid, missing package/checksum assets, or points outside allowed origins.
pub fn parse_github_release_json(json_text: &str) -> Result<NeoDeskRelease, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(json_text).map_err(|err| format!("parse release JSON: {err}"))?;
    let tag = parsed.get("tag_name").and_then(serde_json::Value::as_str).unwrap_or_default().trim().to_owned();
    let version = tag.trim_start_matches('v').to_owned();
    if parse_semver(&version).is_none() {
        return Err(format!("invalid release tag '{tag}'"));
    }
    let assets = parsed.get("assets").and_then(serde_json::Value::as_array).map_or_default(Vec::as_slice);
    let asset_pair = |pred: &dyn Fn(&str) -> bool| -> Option<(String, String)> {
        assets.iter().find_map(|a| {
            let name = a.get("name")?.as_str()?;
            let url = a.get("browser_download_url")?.as_str()?;
            pred(name).then(|| (name.to_owned(), url.to_owned()))
        })
    };
    let (package_name, package_url) = asset_pair(&|n| n.starts_with("neodesk-") && n.ends_with(".pkg.tar.zst"))
        .ok_or_else(|| "release does not include a NeoDesk Arch package (.pkg.tar.zst)".to_owned())?;
    let (_, checksums_url) =
        asset_pair(&|n| n == "SHA256SUMS").ok_or_else(|| "release does not include SHA256SUMS".to_owned())?;
    if !is_allowed_release_url(&package_url) || !is_allowed_release_url(&checksums_url) {
        return Err("refused release asset URL outside official NeoDesk origins".to_owned());
    }
    Ok(NeoDeskRelease { tag, version, package_name, package_url, checksums_url })
}

/// Extract the lowercase 64-hex SHA-256 digest for `filename` from a `SHA256SUMS` file.
#[must_use]
pub fn parse_sha256sums_for(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hex) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let clean_name = name.trim_start_matches('*').trim_start_matches("./");
        if clean_name == filename && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hex.to_ascii_lowercase());
        }
    }
    None
}

/// Backend trait for `Settings → System updates`.
pub trait UpdatesBackend {
    /// Collect unified status across `[neodesk]`, Arch security/system, Flatpak apps, and firmware.
    ///
    /// # Errors
    /// Unexpected error querying update providers.
    fn summary(&self) -> Res<UpdateSummary>;
    /// Apply every pending update (NeoDesk OS, custom packages, security, system, Flatpak apps, firmware) in 1 click.
    ///
    /// # Errors
    /// Polkit approval was cancelled or an update provider failed.
    fn install_all_updates(&self) -> Res<String>;
    /// Switch the active NeoDesk OS Cloudflare edge update channel (`"stable"` or `"testing"`).
    ///
    /// # Errors
    /// Invalid channel or Polkit helper failed.
    fn set_update_channel(&self, channel: UpdateChannel) -> Res<()>;
    /// Launch interactive terminal upgrade (`sudo pacman -Syu`) for power-user package review.
    ///
    /// # Errors
    /// Terminal could not be started.
    fn launch_upgrade(&self) -> Res<String>;
    /// Active root filesystem type (e.g. `"btrfs"`, `"ext4"`).
    fn root_fstype(&self) -> Option<String>;
    /// Saved Btrfs / Snapper recovery snapshots.
    fn snapshots(&self) -> Vec<SnapshotInfo>;
    /// Create a manual Btrfs recovery snapshot and sync Limine's boot rollback menu.
    ///
    /// # Errors
    /// Polkit approval was cancelled or snapshot creation failed.
    fn create_snapshot(&self) -> Res<String>;
    /// Delete a saved NeoDesk Btrfs recovery snapshot by name and refresh Limine's boot menu.
    ///
    /// # Errors
    /// Invalid snapshot name, Polkit cancellation, or deletion failure.
    fn delete_snapshot(&self, name: &str) -> Res<String>;
}

/// Live NeoDesk + Arch Linux + Flatpak + LVFS updates backend with short TTL caching so
/// multiple Settings controls on the same page share a single update query instead of spawning
/// `checkupdates` / network fetches repeatedly.
#[derive(Default)]
pub struct ArchUpdatesBackend {
    cache: Mutex<Option<(Instant, UpdateSummary)>>,
}

const SUMMARY_CACHE_TTL: Duration = Duration::from_secs(30);

impl ArchUpdatesBackend {
    fn invalidate_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            *guard = None;
        }
    }
}

fn fetch_latest_github_release() -> Result<NeoDeskRelease, String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "6", "-H", "Accept: application/vnd.github+json", RELEASE_API_URL])
        .output()
        .map_err(|err| format!("curl unavailable: {err}"))?;
    if !out.status.success() {
        return Err("No published release found or offline".to_owned());
    }
    parse_github_release_json(&String::from_utf8_lossy(&out.stdout))
}

fn update_staging_dir() -> Result<PathBuf, SettingError> {
    let base =
        paths::resolve().ok().and_then(|d| d.runtime_dir).unwrap_or_else(std::env::temp_dir).join("neodesk-updates");
    fs::create_dir_all(&base).map_err(|err| SettingError(format!("could not create update folder: {err}")))?;
    Ok(base)
}

fn try_fallback_github_neodesk_update(installed: &str) -> Result<Option<String>, SettingError> {
    let Ok(rel) = fetch_latest_github_release() else {
        return Ok(None);
    };
    if !is_newer_version(installed, &rel.version) {
        return Ok(None);
    }
    let dir = update_staging_dir()?;
    let sums_out = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--max-time", "15", &rel.checksums_url])
        .output()
        .map_err(|err| SettingError(format!("Failed downloading SHA256SUMS: {err}")))?;
    if !sums_out.status.success() {
        return Ok(None);
    }
    let sums_text = String::from_utf8_lossy(&sums_out.stdout);
    let Some(expected_sha256) = parse_sha256sums_for(&sums_text, &rel.package_name) else {
        return Ok(None);
    };
    let pkg_path = dir.join(&rel.package_name);
    let pkg_path_str = pkg_path.to_string_lossy().into_owned();
    let dl = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--max-time", "180", "-o", &pkg_path_str, &rel.package_url])
        .status()
        .map_err(|err| SettingError(format!("Failed downloading {}: {err}", rel.package_name)))?;
    if !dl.success() {
        let _ = fs::remove_file(&pkg_path);
        return Err(SettingError(format!("Download of {} failed", rel.package_name)));
    }
    let argv = vec!["install-verified-package".to_owned(), pkg_path_str, expected_sha256];
    let res = helper::run_status(&argv);
    let _ = fs::remove_file(&pkg_path);
    match res {
        Ok((0, _)) => Ok(Some(rel.version)),
        Ok((code, detail)) => Err(SettingError(if detail.trim().is_empty() {
            format!("NeoDesk release install exited with status {code}")
        } else {
            detail.trim().to_owned()
        })),
        Err(err) => Err(SettingError(err)),
    }
}

impl UpdatesBackend for ArchUpdatesBackend {
    fn summary(&self) -> Res<UpdateSummary> {
        if let Ok(guard) = self.cache.lock()
            && let Some((at, ref cached)) = *guard
            && at.elapsed() < SUMMARY_CACHE_TTL
        {
            return Ok(cached.clone());
        }
        let mut sum = updates::check_all_updates();
        // If `[neodesk]` hasn't advertised a newer version yet, check GitHub Releases as fallback.
        if sum.latest_neodesk.as_deref().is_none_or(|v| !is_newer_version(&sum.installed_neodesk, v))
            && let Ok(rel) = fetch_latest_github_release()
            && is_newer_version(&sum.installed_neodesk, &rel.version)
        {
            sum.latest_neodesk = Some(rel.version.clone());
            if !sum.items.iter().any(|i| i.name == "neodesk") {
                sum.items.insert(
                    0,
                    UpdateItem {
                        name: "neodesk".to_owned(),
                        current: sum.installed_neodesk.clone(),
                        next: rel.version,
                        category: updates::UpdateCategory::NeoDesk,
                        source: UpdateSource::Pacman,
                    },
                );
            }
        }
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some((Instant::now(), sum.clone()));
        }
        Ok(sum)
    }

    fn install_all_updates(&self) -> Res<String> {
        self.invalidate_cache();
        let pre_repo = updates::detect_repo_config();
        // Ensure `[neodesk]` Cloudflare repository is active before upgrading so custom NeoDesk
        // packages (`neodesk`, `wine-neodesk`, `win11-icon-theme-neodesk`, `ost-bin`) update automatically.
        if !pre_repo.configured {
            match helper::run_status(&["configure-neodesk-repo".to_owned(), pre_repo.channel.as_str().to_owned()]) {
                Ok((0, _)) => {}
                Ok((code, detail)) => {
                    return Err(SettingError(if detail.trim().is_empty() {
                        format!("Could not configure the NeoDesk update repository (exit {code})")
                    } else {
                        detail.trim().to_owned()
                    }));
                }
                Err(err) => return Err(SettingError(err)),
            }
        }

        let argv = vec!["system-upgrade".to_owned()];
        match helper::run_status(&argv) {
            Ok((0, _)) => {}
            Ok((code, detail)) => {
                return Err(SettingError(if detail.trim().is_empty() {
                    format!("System update exited with status {code}")
                } else {
                    detail.trim().to_owned()
                }));
            }
            Err(err) => return Err(SettingError(err)),
        }

        // Apply any newer GitHub fallback NeoDesk release if `[neodesk]` did not yet carry it.
        let installed = updates::installed_neodesk_version();
        let fallback_ver = try_fallback_github_neodesk_update(&installed)?;

        // Update user Flatpak applications seamlessly in the same 1-click action.
        let flatpak_note = updates::update_flatpaks().err();

        // Refresh user desktop services cleanly if NeoDesk itself changed.
        if fallback_ver.is_some() || updates::installed_neodesk_version() != installed {
            let _ = Command::new("/usr/bin/systemctl")
                .args(["--user", "try-restart", "neodesk-bar.service", "neodesk-warm.service"])
                .spawn();
        }

        let (reboot_needed, _) = updates::detect_reboot_required();
        let mut msg = if let Some(ver) = fallback_ver {
            format!("All updates installed (NeoDesk v{ver})")
        } else {
            format!("All NeoDesk OS, security, and app updates installed (v{INSTALLED_VERSION})")
        };
        if let Some(warn) = flatpak_note {
            let _ = write!(msg, " — Flatpak note: {warn}");
        }
        if reboot_needed {
            msg.push_str(" — restart your computer when ready to finish the kernel update");
        }
        Ok(msg)
    }

    fn set_update_channel(&self, channel: UpdateChannel) -> Res<()> {
        self.invalidate_cache();
        let argv = vec!["configure-neodesk-repo".to_owned(), channel.as_str().to_owned()];
        match helper::run_status(&argv) {
            Ok((0, _)) => Ok(()),
            Ok((code, detail)) => Err(SettingError(if detail.trim().is_empty() {
                format!("Could not switch update channel (exit {code})")
            } else {
                detail.trim().to_owned()
            })),
            Err(err) => Err(SettingError(err)),
        }
    }

    fn launch_upgrade(&self) -> Res<String> {
        let argv = ["neodesk-terminal", "-e", "sudo", "pacman", "-Syu"].map(str::to_owned);
        neodesk_core::launching::spawn_here(&argv)
            .or_else(|_| Command::new("neodesk-terminal").args(["-e", "sudo", "pacman", "-Syu"]).spawn().map(|_| ()))
            .map_err(|err| SettingError(format!("could not open NeoDesk Terminal for system upgrade: {err}")))?;
        Ok("Opened NeoDesk Terminal to review and run system update".to_owned())
    }

    fn root_fstype(&self) -> Option<String> {
        disks::root_filesystem_type()
    }

    fn snapshots(&self) -> Vec<SnapshotInfo> {
        disks::list_snapshots().unwrap_or_default()
    }

    fn create_snapshot(&self) -> Res<String> {
        let argv = vec!["snapshot-create".to_owned(), "manual".to_owned()];
        match helper::run_status(&argv) {
            Ok((0, out)) => {
                let msg = out.trim();
                Ok(if msg.is_empty() {
                    "Created Btrfs recovery snapshot (hold Shift at boot to roll back)".to_owned()
                } else {
                    msg.to_owned()
                })
            }
            Ok((code, detail)) => Err(SettingError(if detail.trim().is_empty() {
                format!("Could not create recovery snapshot (exit {code})")
            } else {
                detail.trim().to_owned()
            })),
            Err(err) => Err(SettingError(err)),
        }
    }

    fn delete_snapshot(&self, name: &str) -> Res<String> {
        let argv = vec!["snapshot-delete".to_owned(), name.to_owned()];
        match helper::run_status(&argv) {
            Ok((0, out)) => {
                let msg = out.trim();
                Ok(if msg.is_empty() { format!("Deleted recovery snapshot {name}") } else { msg.to_owned() })
            }
            Ok((code, detail)) => Err(SettingError(if detail.trim().is_empty() {
                format!("Could not delete snapshot {name} (exit {code})")
            } else {
                detail.trim().to_owned()
            })),
            Err(err) => Err(SettingError(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_and_github_release_parser_validate_urls_and_sha256() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));

        let good_json = r#"{
            "tag_name": "v0.2.0",
            "assets": [
                {
                    "name": "neodesk-0.2.0-1-x86_64.pkg.tar.zst",
                    "browser_download_url": "https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.0/neodesk-0.2.0-1-x86_64.pkg.tar.zst"
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": "https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.0/SHA256SUMS"
                }
            ]
        }"#;
        let rel = parse_github_release_json(good_json).expect("valid release");
        assert_eq!(rel.version, "0.2.0");
        assert_eq!(rel.package_name, "neodesk-0.2.0-1-x86_64.pkg.tar.zst");

        let hostile_json = good_json.replace("https://github.com/RandyNorthrup/neodesk/", "https://evil.example/");
        assert!(parse_github_release_json(&hostile_json).is_err());

        let digest = "a".repeat(64);
        let sums = format!("{digest}  ./neodesk-0.2.0-1-x86_64.pkg.tar.zst\n");
        assert_eq!(parse_sha256sums_for(&sums, "neodesk-0.2.0-1-x86_64.pkg.tar.zst"), Some(digest));
        assert_eq!(parse_sha256sums_for(&sums, "other.pkg.tar.zst"), None);
    }
}
