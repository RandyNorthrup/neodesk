// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Official Vendor Direct installer & metadata backend for **App Store**.
//!
//! Resolves the latest release dynamically from each vendor's official HTTPS release manifest
//! (zero pinned versions, zero shell script execution, strict origin host allowlists, and
//! cryptographic SHA-256 / SHA-512 verification whenever the vendor publishes a digest).
//! Everything installs cleanly into per-user XDG directories (`~/.local/bin`, `$XDG_DATA_HOME`)
//! with no root privileges required.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::process;

use super::Category;

const CURL: &str = "/usr/bin/curl";
const SHA256SUM: &str = "/usr/bin/sha256sum";
const SHA512SUM: &str = "/usr/bin/sha512sum";
const TAR: &str = "/usr/bin/tar";

const METADATA_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

const CLAUDE_BASE_URL: &str = "https://downloads.claude.ai/claude-code-releases";
const ANTIGRAVITY_MANIFEST_URL: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json";
const ANTIGRAVITY_ALLOWED_PREFIX: &str = "https://storage.googleapis.com/antigravity-public/";
const CURSOR_API_URL: &str = "https://www.cursor.com/api/download?platform=linux-x64&releaseTrack=stable";
const CURSOR_ALLOWED_PREFIX: &str = "https://downloads.cursor.com/";
const VSCODE_API_URL: &str = "https://update.code.visualstudio.com/api/update/linux-x64/stable/latest";
const VSCODE_ALLOWED_PREFIX: &str = "https://vscode.download.prss.microsoft.com/";

/// Official direct-from-vendor application entry shown in the App Store.
#[derive(Debug, Clone, Copy)]
pub struct VendorApp {
    /// Stable NeoDesk Store identifier (never conflicts with Arch package names).
    pub id: &'static str,
    /// Human-friendly display title.
    pub title: &'static str,
    /// Concise one-line tagline.
    pub summary: &'static str,
    /// Browse category.
    pub category: Category,
    /// Whether featured on the Discover landing page.
    pub featured: bool,
    /// Symbolic or OEM icon name.
    pub icon: &'static str,
    /// Official vendor homepage URL.
    pub url: &'static str,
    /// Official vendor license label.
    pub license: &'static str,
    /// Installed executable name placed inside `~/.local/bin/`.
    pub bin_name: &'static str,
    /// Optional `.desktop` file ID written to `$XDG_DATA_HOME/applications/`.
    pub desktop_id: Option<&'static str>,
}

/// Verified official direct-from-vendor developer applications (zero pinned versions).
pub const VENDOR_APPS: &[VendorApp] = &[
    VendorApp {
        id: "claude-code",
        title: "Claude Code",
        summary: "Official Anthropic agentic coding CLI for editing, testing, and shipping code",
        category: Category::Development,
        featured: true,
        icon: "utilities-terminal-symbolic",
        url: "https://claude.ai/code",
        license: "Anthropic Commercial",
        bin_name: "claude",
        desktop_id: None,
    },
    VendorApp {
        id: "antigravity",
        title: "Antigravity CLI",
        summary: "Official Google DeepMind agentic coding terminal assistant (agy)",
        category: Category::Development,
        featured: true,
        icon: "utilities-terminal-symbolic",
        url: "https://antigravity.google",
        license: "Google Terms of Service",
        bin_name: "agy",
        desktop_id: None,
    },
    VendorApp {
        id: "cursor",
        title: "Cursor",
        summary: "AI-first code editor built on VS Code with multi-file agent editing",
        category: Category::Development,
        featured: true,
        icon: "code",
        url: "https://www.cursor.com",
        license: "Cursor Commercial",
        bin_name: "cursor",
        desktop_id: Some("cursor.desktop"),
    },
    VendorApp {
        id: "vscode",
        title: "Visual Studio Code",
        summary: "Official Microsoft code editor with full Extension Marketplace and remote dev",
        category: Category::Development,
        featured: true,
        icon: "code",
        url: "https://code.visualstudio.com",
        license: "Microsoft Software License",
        bin_name: "vscode",
        desktop_id: Some("vscode.desktop"),
    },
];

/// Parsed official release metadata ready for verified download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRelease {
    /// Upstream version string (informational only; never hardcoded).
    pub version: String,
    /// Verified HTTPS download URL on the vendor's official host.
    pub url: String,
    /// Expected lowercase hex SHA-256 digest when published by the vendor.
    pub sha256: Option<String>,
    /// Expected lowercase hex SHA-512 digest when published by the vendor.
    pub sha512: Option<String>,
}

/// Look up a curated official vendor app by ID.
#[must_use]
pub fn find_vendor_app(id: &str) -> Option<&'static VendorApp> {
    VENDOR_APPS.iter().find(|app| app.id == id)
}

/// Check whether `app` is currently installed in the user's XDG environment.
#[must_use]
pub fn is_installed(app: &VendorApp) -> bool {
    let Ok(dirs) = paths::resolve() else {
        return false;
    };
    is_installed_in(app, &dirs)
}

/// Check whether `app` is installed under a specific [`XdgDirs`] root (testable without touching real `$HOME`).
#[must_use]
pub fn is_installed_in(app: &VendorApp, dirs: &XdgDirs) -> bool {
    dirs.home.join(".local/bin").join(app.bin_name).exists()
}

/// Validate a lowercase hexadecimal digest of exact length (`64` for SHA-256, `128` for SHA-512).
#[must_use]
pub fn valid_hex_hash(hash: &str, expected_len: usize) -> bool {
    hash.len() == expected_len && hash.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Validate an upstream semver-style release string (digits, letters, `.`, `-`, `+`).
#[must_use]
pub fn valid_version_token(ver: &str) -> bool {
    !ver.is_empty()
        && ver.len() <= 64
        && !ver.starts_with('.')
        && !ver.contains("..")
        && ver.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

/// Validate that `url` is HTTPS and starts with the vendor's strictly allowlisted origin prefix.
#[must_use]
pub fn valid_vendor_url(url: &str, allowed_prefix: &str) -> bool {
    url.starts_with(allowed_prefix)
        && url.len() > allowed_prefix.len()
        && !url.contains("..")
        && !url.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
}

/// Parse Anthropic's official Claude Code `manifest.json` for `linux-x64`.
///
/// # Errors
/// Returns an error if the version token, `linux-x64` platform object, or 64-hex SHA-256 checksum is invalid.
pub fn parse_claude_manifest(version: &str, manifest_json: &str) -> Result<ResolvedRelease, String> {
    let version = version.trim();
    if !valid_version_token(version) {
        return Err(format!("invalid Claude Code release version: '{version}'"));
    }
    let parsed: serde_json::Value =
        serde_json::from_str(manifest_json).map_err(|e| format!("invalid Claude Code manifest JSON: {e}"))?;
    let linux = parsed
        .get("platforms")
        .and_then(|p| p.get("linux-x64"))
        .ok_or_else(|| "Claude Code manifest missing linux-x64 platform".to_owned())?;
    let checksum = linux
        .get("checksum")
        .and_then(serde_json::Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|h| valid_hex_hash(h, 64))
        .ok_or_else(|| "Claude Code manifest missing valid SHA-256 checksum".to_owned())?;
    let binary = linux.get("binary").and_then(serde_json::Value::as_str).unwrap_or("claude");
    if binary != "claude" {
        return Err(format!("unexpected Claude Code binary name: '{binary}'"));
    }
    let url = format!("{CLAUDE_BASE_URL}/{version}/linux-x64/{binary}");
    Ok(ResolvedRelease { version: version.to_owned(), url, sha256: Some(checksum), sha512: None })
}

/// Parse Google's official Antigravity CLI `linux_amd64.json` manifest.
///
/// # Errors
/// Returns an error if the manifest JSON, Google Storage URL prefix, or 128-hex SHA-512 checksum is invalid.
pub fn parse_antigravity_manifest(manifest_json: &str) -> Result<ResolvedRelease, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(manifest_json).map_err(|e| format!("invalid Antigravity manifest JSON: {e}"))?;
    let version = parsed
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|v| valid_version_token(v))
        .ok_or_else(|| "Antigravity manifest missing valid version".to_owned())?;
    let url = parsed
        .get("url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|u| valid_vendor_url(u, ANTIGRAVITY_ALLOWED_PREFIX))
        .ok_or_else(|| "Antigravity manifest download URL failed origin check".to_owned())?;
    let sha512 = parsed
        .get("sha512")
        .and_then(serde_json::Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|h| valid_hex_hash(h, 128))
        .ok_or_else(|| "Antigravity manifest missing valid SHA-512 checksum".to_owned())?;
    Ok(ResolvedRelease { version: version.to_owned(), url: url.to_owned(), sha256: None, sha512: Some(sha512) })
}

/// Parse Cursor's official Linux x64 download API response.
///
/// # Errors
/// Returns an error if the JSON or `downloads.cursor.com` HTTPS `AppImage` URL is invalid.
pub fn parse_cursor_manifest(manifest_json: &str) -> Result<ResolvedRelease, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(manifest_json).map_err(|e| format!("invalid Cursor download JSON: {e}"))?;
    let url = parsed
        .get("downloadUrl")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|u| valid_vendor_url(u, CURSOR_ALLOWED_PREFIX) && u.ends_with(".AppImage"))
        .ok_or_else(|| "Cursor download URL failed official origin check".to_owned())?;
    let version = parsed
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|v| valid_version_token(v))
        .unwrap_or("latest");
    Ok(ResolvedRelease { version: version.to_owned(), url: url.to_owned(), sha256: None, sha512: None })
}

/// Parse Microsoft's official Visual Studio Code `linux-x64/stable/latest` update API response.
///
/// # Errors
/// Returns an error if the JSON, Microsoft download URL prefix, or 64-hex SHA-256 hash is invalid.
pub fn parse_vscode_manifest(manifest_json: &str) -> Result<ResolvedRelease, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(manifest_json).map_err(|e| format!("invalid VS Code update JSON: {e}"))?;
    let version = parsed
        .get("productVersion")
        .or_else(|| parsed.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|v| valid_version_token(v))
        .ok_or_else(|| "VS Code manifest missing valid productVersion".to_owned())?;
    let url = parsed
        .get("url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|u| valid_vendor_url(u, VSCODE_ALLOWED_PREFIX))
        .ok_or_else(|| "VS Code download URL failed official Microsoft origin check".to_owned())?;
    let sha256 = parsed
        .get("sha256hash")
        .and_then(serde_json::Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|h| valid_hex_hash(h, 64))
        .ok_or_else(|| "VS Code manifest missing valid SHA-256 hash".to_owned())?;
    Ok(ResolvedRelease { version: version.to_owned(), url: url.to_owned(), sha256: Some(sha256), sha512: None })
}

fn fetch_text(url: &str) -> Result<String, String> {
    let argv = [CURL, "-fsSL", "--proto", "=https", "--tlsv1.2", url].map(str::to_owned);
    process::run(&argv, METADATA_TIMEOUT)
        .map(|out| out.stdout)
        .map_err(|err| err.python_message(&argv, METADATA_TIMEOUT))
}

fn download_file(url: &str, dest: &Path) -> Result<(), String> {
    let dest_str = dest.to_str().ok_or_else(|| "non-UTF-8 download path".to_owned())?;
    let argv = [CURL, "-fsSL", "--proto", "=https", "--tlsv1.2", "-o", dest_str, url].map(str::to_owned);
    process::run(&argv, DOWNLOAD_TIMEOUT).map(|_| ()).map_err(|err| err.python_message(&argv, DOWNLOAD_TIMEOUT))
}

fn verify_digest(binary: &str, path: &Path, expected: &str) -> Result<(), String> {
    let path_str = path.to_str().ok_or_else(|| "non-UTF-8 file path for checksum".to_owned())?;
    let argv = [binary.to_owned(), "--".to_owned(), path_str.to_owned()];
    let out = process::run(&argv, METADATA_TIMEOUT).map_err(|err| err.python_message(&argv, METADATA_TIMEOUT))?;
    let actual = out.stdout.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if actual != expected {
        return Err(format!("checksum verification failed (expected {expected}, got {actual})"));
    }
    Ok(())
}

fn verify_release_digests(path: &Path, release: &ResolvedRelease) -> Result<(), String> {
    if let Some(sha256) = &release.sha256 {
        verify_digest(SHA256SUM, path, sha256)?;
    }
    if let Some(sha512) = &release.sha512 {
        verify_digest(SHA512SUM, path, sha512)?;
    }
    Ok(())
}

fn replace_symlink(target: &Path, link_path: &Path) -> Result<(), String> {
    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    if link_path.exists() || link_path.symlink_metadata().is_ok() {
        fs::remove_file(link_path).map_err(|e| format!("could not replace {}: {e}", link_path.display()))?;
    }
    symlink(target, link_path).map_err(|e| format!("could not link {}: {e}", link_path.display()))
}

fn write_desktop_entry(
    dirs: &XdgDirs,
    file_name: &str,
    name: &str,
    exec: &Path,
    icon: &str,
    comment: &str,
    mime_types: &str,
) -> Result<(), String> {
    let app_dir = dirs.applications_dir();
    fs::create_dir_all(&app_dir).map_err(|e| format!("could not create {}: {e}", app_dir.display()))?;
    let mime_line = if mime_types.is_empty() { String::new() } else { format!("MimeType={mime_types}\n") };
    let body = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment={comment}\nExec={} --password-store=gnome-libsecret %F\nIcon={icon}\nCategories=Development;IDE;\n{mime_line}StartupNotify=true\n",
        exec.display()
    );
    fs::write(app_dir.join(file_name), body).map_err(|e| format!("could not write desktop entry {file_name}: {e}"))
}

/// Ensure `~/.vscode/argv.json` instructs VS Code to use the unlocked OS `gnome-libsecret` keyring
/// instead of prompting about weaker encryption on custom Wayland compositors.
fn ensure_vscode_keyring_config(home: &Path) -> Result<(), String> {
    let dir = home.join(".vscode");
    fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let path = dir.join("argv.json");
    let text = match fs::read_to_string(&path) {
        Ok(existing) => existing,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => "{\n}\n".to_owned(),
        Err(err) => return Err(format!("could not read {}: {err}", path.display())),
    };
    if text.contains("\"password-store\"") {
        return Ok(());
    }
    let Some(close) = text.rfind('}') else {
        return Ok(());
    };
    let before = text[..close].trim_end();
    let comma = if before.ends_with('{') || before.ends_with(',') { "" } else { "," };
    let updated = format!("{before}{comma}\n\t\"password-store\": \"gnome-libsecret\"\n}}\n");
    fs::write(&path, updated).map_err(|e| format!("could not write {}: {e}", path.display()))
}

fn stage_dir(dirs: &XdgDirs, id: &str) -> Result<PathBuf, String> {
    let dir = dirs.cache_dir().join("store-staging").join(id);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).map_err(|e| format!("could not create staging directory {}: {e}", dir.display()))?;
    Ok(dir)
}

fn install_claude_code(dirs: &XdgDirs) -> Result<(), String> {
    let version = fetch_text(&format!("{CLAUDE_BASE_URL}/latest"))?;
    let manifest = fetch_text(&format!("{CLAUDE_BASE_URL}/{}/manifest.json", version.trim()))?;
    let release = parse_claude_manifest(&version, &manifest)?;
    let stage = stage_dir(dirs, "claude-code")?;
    let payload = stage.join("claude");
    download_file(&release.url, &payload)?;
    verify_release_digests(&payload, &release)?;
    fs::set_permissions(&payload, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("could not mark claude executable: {e}"))?;
    let bin_dir = dirs.home.join(".local/bin");
    fs::create_dir_all(&bin_dir).map_err(|e| format!("could not create {}: {e}", bin_dir.display()))?;
    let dest = bin_dir.join("claude");
    fs::copy(&payload, &dest).map_err(|e| format!("could not install {}: {e}", dest.display()))?;
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("could not set permissions on {}: {e}", dest.display()))?;
    let _ = fs::remove_dir_all(&stage);
    Ok(())
}

fn install_antigravity(dirs: &XdgDirs) -> Result<(), String> {
    let manifest = fetch_text(ANTIGRAVITY_MANIFEST_URL)?;
    let release = parse_antigravity_manifest(&manifest)?;
    let stage = stage_dir(dirs, "antigravity")?;
    let archive = stage.join("agy.tar.gz");
    download_file(&release.url, &archive)?;
    verify_release_digests(&archive, &release)?;
    let extract = stage.join("extract");
    fs::create_dir_all(&extract).map_err(|e| format!("could not create extract dir: {e}"))?;
    let argv = [
        TAR.to_owned(),
        "-xzf".to_owned(),
        archive.to_string_lossy().into_owned(),
        "-C".to_owned(),
        extract.to_string_lossy().into_owned(),
    ];
    process::run(&argv, METADATA_TIMEOUT).map_err(|err| err.python_message(&argv, METADATA_TIMEOUT))?;
    let candidate = ["antigravity", "agy"]
        .into_iter()
        .map(|name| extract.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| "Antigravity archive did not contain the expected CLI binary".to_owned())?;
    let bin_dir = dirs.home.join(".local/bin");
    fs::create_dir_all(&bin_dir).map_err(|e| format!("could not create {}: {e}", bin_dir.display()))?;
    let dest = bin_dir.join("agy");
    fs::copy(&candidate, &dest).map_err(|e| format!("could not install {}: {e}", dest.display()))?;
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("could not set permissions on {}: {e}", dest.display()))?;
    let _ = fs::remove_dir_all(&stage);
    Ok(())
}

fn install_cursor(dirs: &XdgDirs) -> Result<(), String> {
    let manifest = fetch_text(CURSOR_API_URL)?;
    let release = parse_cursor_manifest(&manifest)?;
    let app_dir = dirs.data_home.join("neodesk/apps/cursor");
    fs::create_dir_all(&app_dir).map_err(|e| format!("could not create {}: {e}", app_dir.display()))?;
    let stage = stage_dir(dirs, "cursor")?;
    let staged = stage.join("Cursor.AppImage");
    download_file(&release.url, &staged)?;
    let dest = app_dir.join("Cursor.AppImage");
    fs::copy(&staged, &dest).map_err(|e| format!("could not install {}: {e}", dest.display()))?;
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("could not mark Cursor executable: {e}"))?;
    let bin_link = dirs.home.join(".local/bin/cursor");
    replace_symlink(&dest, &bin_link)?;
    write_desktop_entry(
        dirs,
        "cursor.desktop",
        "Cursor",
        &bin_link,
        "code",
        "AI-first code editor built on VS Code",
        "text/plain;inode/directory;x-scheme-handler/cursor;",
    )?;
    let _ = fs::remove_dir_all(&stage);
    Ok(())
}

fn install_vscode(dirs: &XdgDirs) -> Result<(), String> {
    let manifest = fetch_text(VSCODE_API_URL)?;
    let release = parse_vscode_manifest(&manifest)?;
    let stage = stage_dir(dirs, "vscode")?;
    let archive = stage.join("vscode.tar.gz");
    download_file(&release.url, &archive)?;
    verify_release_digests(&archive, &release)?;
    let app_dir = dirs.data_home.join("neodesk/apps/vscode");
    if app_dir.exists() {
        fs::remove_dir_all(&app_dir).map_err(|e| format!("could not refresh {}: {e}", app_dir.display()))?;
    }
    fs::create_dir_all(&app_dir).map_err(|e| format!("could not create {}: {e}", app_dir.display()))?;
    let argv = [
        TAR.to_owned(),
        "-xzf".to_owned(),
        archive.to_string_lossy().into_owned(),
        "--strip-components=1".to_owned(),
        "-C".to_owned(),
        app_dir.to_string_lossy().into_owned(),
    ];
    process::run(&argv, DOWNLOAD_TIMEOUT).map_err(|err| err.python_message(&argv, DOWNLOAD_TIMEOUT))?;
    let bin_target = app_dir.join("bin/code");
    let bin_link = dirs.home.join(".local/bin/vscode");
    replace_symlink(&bin_target, &bin_link)?;
    let _ = replace_symlink(&bin_target, &dirs.home.join(".local/bin/code"));
    let _ = ensure_vscode_keyring_config(&dirs.home);
    write_desktop_entry(
        dirs,
        "vscode.desktop",
        "Visual Studio Code",
        &bin_link,
        "code",
        "Official Microsoft Visual Studio Code",
        "text/plain;inode/directory;x-scheme-handler/vscode;",
    )?;
    let _ = fs::remove_dir_all(&stage);
    Ok(())
}

/// Download, cryptographically verify, and install an official vendor application into user XDG paths.
///
/// # Errors
/// Returns an error if the ID is unknown, the vendor manifest/origin/checksum check fails, or filesystem writes fail.
pub fn install_vendor_app(id: &str) -> Result<(), String> {
    let dirs = paths::resolve().map_err(|e| e.to_string())?;
    match id {
        "claude-code" => install_claude_code(&dirs),
        "antigravity" => install_antigravity(&dirs),
        "cursor" => install_cursor(&dirs),
        "vscode" => install_vscode(&dirs),
        other => Err(format!("'{other}' is not an allowlisted official vendor application")),
    }
}

/// Cleanly uninstall a previously installed official vendor application from user XDG paths.
///
/// # Errors
/// Returns an error if the ID is unknown or the user environment is unavailable.
pub fn uninstall_vendor_app(id: &str) -> Result<(), String> {
    let app = find_vendor_app(id).ok_or_else(|| format!("'{id}' is not an allowlisted official vendor application"))?;
    let dirs = paths::resolve().map_err(|e| e.to_string())?;
    let bin_path = dirs.home.join(".local/bin").join(app.bin_name);
    if bin_path.exists() || bin_path.symlink_metadata().is_ok() {
        fs::remove_file(&bin_path).map_err(|e| format!("could not remove {}: {e}", bin_path.display()))?;
    }
    let app_dir = dirs.data_home.join("neodesk/apps").join(app.id);
    if app_dir.exists() {
        fs::remove_dir_all(&app_dir).map_err(|e| format!("could not remove {}: {e}", app_dir.display()))?;
    }
    if let Some(desktop) = app.desktop_id {
        let desktop_path = dirs.applications_dir().join(desktop);
        if desktop_path.exists() {
            fs::remove_file(&desktop_path).map_err(|e| format!("could not remove {}: {e}", desktop_path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_vendor_manifests_and_rejects_hostile_origins_or_hashes() {
        let claude_json = r#"{
            "platforms": {
                "linux-x64": {
                    "binary": "claude",
                    "checksum": "7ed575937424744e244f16560d71438c1f4e77f3d1487b24d153d2750eb4baaa"
                }
            }
        }"#;
        let claude = parse_claude_manifest("2.1.341\n", claude_json).expect("valid claude manifest");
        assert_eq!(claude.version, "2.1.341");
        assert!(claude.url.starts_with("https://downloads.claude.ai/claude-code-releases/2.1.341/"));
        assert!(parse_claude_manifest("../evil", claude_json).is_err());

        let sha512 = "a".repeat(128);
        let agy_json = format!(
            r#"{{"version":"1.5.27","url":"https://storage.googleapis.com/antigravity-public/cli.tar.gz","sha512":"{sha512}"}}"#
        );
        let agy = parse_antigravity_manifest(&agy_json).expect("valid antigravity manifest");
        assert_eq!(agy.version, "1.5.27");
        assert_eq!(agy.sha512.as_deref(), Some(sha512.as_str()));
        let hostile_agy =
            format!(r#"{{"version":"1.5.27","url":"https://evil.example/cli.tar.gz","sha512":"{sha512}"}}"#);
        assert!(parse_antigravity_manifest(&hostile_agy).is_err());

        let cursor_json = r#"{"downloadUrl":"https://downloads.cursor.com/production/abc/linux/x64/Cursor-3.33.38-x86_64.AppImage","version":"3.33.38"}"#;
        let cursor = parse_cursor_manifest(cursor_json).expect("valid cursor manifest");
        assert_eq!(cursor.version, "3.33.38");
        assert!(parse_cursor_manifest(r#"{"downloadUrl":"https://evil.example/Cursor.AppImage"}"#).is_err());

        let sha256 = "b".repeat(64);
        let vscode_json = format!(
            r#"{{"productVersion":"1.150.0","url":"https://vscode.download.prss.microsoft.com/dbazure/code.tar.gz","sha256hash":"{sha256}"}}"#
        );
        let vscode = parse_vscode_manifest(&vscode_json).expect("valid vscode manifest");
        assert_eq!(vscode.version, "1.150.0");
        assert_eq!(vscode.sha256.as_deref(), Some(sha256.as_str()));
        let hostile_vs = format!(
            r#"{{"productVersion":"1.150.0","url":"https://evil.example/code.tar.gz","sha256hash":"{sha256}"}}"#
        );
        assert!(parse_vscode_manifest(&hostile_vs).is_err());
    }

    #[test]
    fn ensures_vscode_keyring_config_without_overwriting_existing_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        ensure_vscode_keyring_config(dir.path()).expect("create argv.json");
        let argv_path = dir.path().join(".vscode/argv.json");
        let created = fs::read_to_string(&argv_path).expect("read created");
        assert!(created.contains("\"password-store\": \"gnome-libsecret\""));

        fs::write(&argv_path, "{\n\t\"enable-crash-reporter\": false\n}\n").expect("seed existing");
        ensure_vscode_keyring_config(dir.path()).expect("append to argv.json");
        let appended = fs::read_to_string(&argv_path).expect("read appended");
        assert!(appended.contains("\"enable-crash-reporter\": false,"));
        assert!(appended.contains("\"password-store\": \"gnome-libsecret\""));

        ensure_vscode_keyring_config(dir.path()).expect("idempotent");
        assert_eq!(fs::read_to_string(&argv_path).expect("read idempotent"), appended);
    }
}
