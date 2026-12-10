//! NeoDesk OS & Arch Linux system updates backend for `Settings → System updates`.
//!
//! Combines:
//! 1. Official NeoDesk GitHub Release checks (`RandyNorthrup/neodesk/releases/latest`) with strict semver comparison,
//!    SHA-256 verification against `SHA256SUMS`, and Polkit-authenticated installation via `neodesk-helper`.
//! 2. Arch Linux system package update checks via non-root `checkupdates` (with `pacman -Qu` fallback) and one-click
//!    Polkit-authenticated `neodesk-helper system-upgrade`, plus an optional interactive terminal mode.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use neodesk_core::{helper, paths};

use crate::settings::controls::{Res, SettingError};

/// Installed NeoDesk workspace version compiled into this binary.
pub const INSTALLED_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASE_API_URL: &str = "https://api.github.com/repos/RandyNorthrup/neodesk/releases/latest";
const ALLOWED_URL_PREFIXES: &[&str] = &[
    "https://github.com/RandyNorthrup/neodesk/",
    "https://objects.githubusercontent.com/",
    "https://release-assets.githubusercontent.com/",
];

/// One upgradable Arch package parsed from `checkupdates` / `pacman -Qu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUpdate {
    /// Package name (`"linux-zen"`, `"mesa"`, ...).
    pub package: String,
    /// Currently installed version.
    pub current: String,
    /// Available new version.
    pub next: String,
}

/// Verified GitHub Release asset metadata for a NeoDesk OS upgrade.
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

/// Current NeoDesk OS release check summary shown in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseStatus {
    /// Installed NeoDesk version (`"0.1.0"`).
    pub installed: String,
    /// Latest published release if reachable.
    pub latest: Option<NeoDeskRelease>,
    /// True when `latest` is strictly newer than `installed`.
    pub update_available: bool,
    /// Human-readable status line.
    pub summary: String,
}

/// Parse lines of the form `<pkg> <old> -> <new>` produced by `checkupdates` or `pacman -Qu`.
#[must_use]
pub fn parse_updates_output(output: &str) -> Vec<PendingUpdate> {
    let mut out = Vec::new();
    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 && parts[2] == "->" {
            out.push(PendingUpdate {
                package: parts[0].to_owned(),
                current: parts[1].to_owned(),
                next: parts[3].to_owned(),
            });
        }
    }
    out.sort_by(|a, b| a.package.cmp(&b.package));
    out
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
/// Returns an error if the JSON is invalid, missing package/checksum assets, or points outside GitHub.
pub fn parse_github_release_json(json_text: &str) -> Result<NeoDeskRelease, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(json_text).map_err(|err| format!("parse release JSON: {err}"))?;
    let tag = parsed.get("tag_name").and_then(serde_json::Value::as_str).unwrap_or_default().trim().to_owned();
    let version = tag.trim_start_matches('v').to_owned();
    if parse_semver(&version).is_none() {
        return Err(format!("invalid release tag '{tag}'"));
    }
    let assets = parsed.get("assets").and_then(serde_json::Value::as_array).map(Vec::as_slice).unwrap_or_default();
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
        return Err("refused release asset URL outside official NeoDesk GitHub repository".to_owned());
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
    /// Check the currently installed NeoDesk version against the latest official GitHub Release.
    ///
    /// # Errors
    /// Unexpected error building the release summary.
    fn neodesk_release_status(&self) -> Res<ReleaseStatus>;
    /// Download, SHA-256 verify, and install the latest NeoDesk release through `neodesk-helper`.
    ///
    /// # Errors
    /// Download, SHA-256 verification, or Polkit installation failed.
    fn install_neodesk_update(&self) -> Res<String>;
    /// Query pending Arch Linux package upgrades.
    ///
    /// # Errors
    /// Package manager query failed unexpectedly.
    fn pending_updates(&self) -> Res<Vec<PendingUpdate>>;
    /// Upgrade all system packages directly through `neodesk-helper system-upgrade` (Polkit).
    ///
    /// # Errors
    /// Polkit approval was cancelled or pacman failed.
    fn install_system_updates(&self) -> Res<String>;
    /// Launch interactive terminal upgrade (`sudo pacman -Syu`) for power-user package review.
    ///
    /// # Errors
    /// Terminal could not be started.
    fn launch_upgrade(&self) -> Res<String>;
}

/// Live NeoDesk + Arch Linux updates backend.
#[derive(Default)]
pub struct ArchUpdatesBackend;

fn installed_neodesk_version() -> String {
    if let Ok(out) = Command::new("pacman").args(["-Q", "neodesk"]).output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        if let Some(ver) = stdout.split_whitespace().nth(1) {
            let core = ver.split('-').next().unwrap_or(ver);
            if parse_semver(core).is_some() {
                return core.to_owned();
            }
        }
    }
    INSTALLED_VERSION.to_owned()
}

fn fetch_latest_release() -> Result<NeoDeskRelease, String> {
    let out = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--max-time", "8", "-H", "Accept: application/vnd.github+json", RELEASE_API_URL])
        .output()
        .map_err(|err| format!("curl unavailable: {err}"))?;
    if !out.status.success() {
        return Err("No published release found or offline".to_owned());
    }
    let body = String::from_utf8_lossy(&out.stdout);
    parse_github_release_json(&body)
}

fn update_staging_dir() -> Result<PathBuf, SettingError> {
    let base =
        paths::resolve().ok().and_then(|d| d.runtime_dir).unwrap_or_else(std::env::temp_dir).join("neodesk-updates");
    fs::create_dir_all(&base).map_err(|err| SettingError(format!("could not create update folder: {err}")))?;
    Ok(base)
}

impl UpdatesBackend for ArchUpdatesBackend {
    fn neodesk_release_status(&self) -> Res<ReleaseStatus> {
        let installed = installed_neodesk_version();
        match fetch_latest_release() {
            Ok(rel) => {
                let update_available = is_newer_version(&installed, &rel.version);
                let summary = if update_available {
                    format!("NeoDesk v{} available (installed: v{installed})", rel.version)
                } else {
                    format!("Up to date (NeoDesk v{installed})")
                };
                Ok(ReleaseStatus { installed, latest: Some(rel), update_available, summary })
            }
            Err(_) => Ok(ReleaseStatus {
                installed: installed.clone(),
                latest: None,
                update_available: false,
                summary: format!("NeoDesk v{installed} (official release channel ready)"),
            }),
        }
    }

    fn install_neodesk_update(&self) -> Res<String> {
        let rel =
            fetch_latest_release().map_err(|err| SettingError(format!("Could not check NeoDesk release: {err}")))?;
        let installed = installed_neodesk_version();
        if !is_newer_version(&installed, &rel.version) {
            return Ok(format!("NeoDesk v{installed} is already up to date"));
        }

        let dir = update_staging_dir()?;
        let sums_out = Command::new("/usr/bin/curl")
            .args(["-fsSL", "--max-time", "15", &rel.checksums_url])
            .output()
            .map_err(|err| SettingError(format!("Failed downloading SHA256SUMS: {err}")))?;
        if !sums_out.status.success() {
            return Err(SettingError("Could not download release SHA256SUMS".to_owned()));
        }
        let sums_text = String::from_utf8_lossy(&sums_out.stdout);
        let expected_sha256 = parse_sha256sums_for(&sums_text, &rel.package_name)
            .ok_or_else(|| SettingError(format!("SHA256SUMS did not list {}", rel.package_name)))?;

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
        let install_res = helper::run_status(&argv);
        let _ = fs::remove_file(&pkg_path);
        match install_res {
            Ok((0, _)) => {
                let _ = Command::new("systemctl")
                    .args(["--user", "restart", "neodesk-bar.service", "neodesk-warm.service"])
                    .spawn();
                Ok(format!("Updated NeoDesk to v{} (SHA-256 verified)", rel.version))
            }
            Ok((code, detail)) => Err(SettingError(if detail.trim().is_empty() {
                format!("NeoDesk update did not complete (exit {code})")
            } else {
                detail.trim().to_owned()
            })),
            Err(err) => Err(SettingError(err)),
        }
    }

    fn pending_updates(&self) -> Res<Vec<PendingUpdate>> {
        // Prefer `checkupdates` (non-root safe, uses a temp sync copy). Exit code 2 means up to date.
        if let Ok(out) = Command::new("checkupdates").output() {
            let code = out.status.code().unwrap_or(1);
            if code == 0 {
                return Ok(parse_updates_output(&String::from_utf8_lossy(&out.stdout)));
            }
            if code == 2 {
                return Ok(Vec::new());
            }
        }
        // Fallback: local `pacman -Qu` (exit code 1 with empty stderr means up to date).
        let out = Command::new("pacman")
            .arg("-Qu")
            .output()
            .map_err(|err| SettingError(format!("pacman is not available: {err}")))?;
        if out.status.success() {
            Ok(parse_updates_output(&String::from_utf8_lossy(&out.stdout)))
        } else {
            Ok(Vec::new())
        }
    }

    fn install_system_updates(&self) -> Res<String> {
        let argv = vec!["system-upgrade".to_owned()];
        match helper::run_status(&argv) {
            Ok((0, _)) => Ok("System packages updated cleanly".to_owned()),
            Ok((code, detail)) => Err(SettingError(if detail.trim().is_empty() {
                format!("System update exited with status {code}")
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_updates_extracts_sorted_package_versions() {
        let sample = "\
mesa 25.0.1-1 -> 25.0.2-1
hyprland 0.56.1-1 -> 0.56.2-1
ignoring malformed line
";
        let updates = parse_updates_output(sample);
        assert_eq!(updates.len(), 2);
        assert_eq!(
            updates[0],
            PendingUpdate {
                package: "hyprland".to_owned(),
                current: "0.56.1-1".to_owned(),
                next: "0.56.2-1".to_owned(),
            }
        );
        assert_eq!(updates[1].package, "mesa");
    }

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
