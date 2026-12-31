// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk Runner & Runtime Manager (replaces Lutris's Runner Manager & ProtonUp-Qt).
//!
//! Manages GE-Proton, Steam Proton, System Wine 11, DXVK, VKD3D-Proton, and `umu-run` directly
//! inside NeoDesk OS (`$XDG_DATA_HOME/neodesk/compat/`) with SHA-512 integrity verification,
//! per-game version pinning, and safe removal of managed runtimes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use neodesk_core::paths::XdgDirs;

use crate::provision::{self, curl_download, dxvk_dir, runners_dir, verify_sha512, vkd3d_dir};

const GITHUB_GE_PROTON_RELEASES: &str =
    "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases?per_page=10";

/// Classification of one installed compatibility runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerKind {
    /// NeoDesk-managed or Steam compatibilitytool GE-Proton build.
    GeProton,
    /// Valve Proton installed alongside Steam.
    SteamProton,
    /// System-wide Wine 11 binary (`/usr/bin/wine`).
    SystemWine,
    /// Cached DXVK (DirectX 8/9/10/11 → Vulkan) library bundle.
    Dxvk,
    /// Cached VKD3D-Proton (DirectX 12 → Vulkan) library bundle.
    Vkd3d,
    /// Unified Proton game launcher (`umu-run`).
    Umu,
}

impl RunnerKind {
    /// Human-readable category label shown in the Runners & Runtimes panel.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::GeProton => "Gaming Performance Engine",
            Self::SteamProton => "Steam Gaming Engine",
            Self::SystemWine => "Standard Desktop Engine",
            Self::Dxvk => "DirectX 8–11 Graphics",
            Self::Vkd3d => "DirectX 12 Graphics",
            Self::Umu => "Unified Game Engine",
        }
    }
}

/// One installed runtime component discovered on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRunner {
    /// Display name / version tag (e.g. `"GE-Proton10-32"`, `"dxvk-2.6.1"`).
    pub name: String,
    /// Runtime family.
    pub kind: RunnerKind,
    /// On-disk path.
    pub path: PathBuf,
    /// Approximate size in bytes (`0` for system binaries).
    pub size_bytes: u64,
    /// True when stored inside NeoDesk's user-managed runtime directory and safe to delete.
    pub removable: bool,
}

/// Serialize a slice of [`InstalledRunner`] rows to a JSON array for `--runners` CLI output.
#[must_use]
pub fn runners_to_json(list: &[InstalledRunner]) -> serde_json::Value {
    serde_json::Value::Array(
        list.iter()
            .map(|r| {
                serde_json::json!({
                    "name": r.name,
                    "kind": r.kind.label(),
                    "path": r.path,
                    "size_bytes": r.size_bytes,
                    "removable": r.removable,
                })
            })
            .collect(),
    )
}

/// One upstream GE-Proton release available for 1-click download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableRelease {
    /// Release tag (e.g. `"GE-Proton10-32"`).
    pub tag: String,
    /// Download URL for the `.tar.gz` archive.
    pub tar_url: String,
    /// Optional SHA-512 checksum file URL.
    pub sha512_url: Option<String>,
    /// ISO publication date prefix (`YYYY-MM-DD`).
    pub published_at: String,
}

/// Search roots for Proton / GE-Proton builds (NeoDesk-managed first, then Steam compat tools).
#[must_use]
pub fn proton_search_roots(dirs: &XdgDirs) -> Vec<(PathBuf, bool)> {
    vec![
        (runners_dir(dirs).join("ge-proton"), true),
        (dirs.home.join(".steam/root/compatibilitytools.d"), false),
        (dirs.data_home.join("Steam/compatibilitytools.d"), false),
        (PathBuf::from("/usr/share/steam/compatibilitytools.d"), false),
        (dirs.data_home.join("Steam/steamapps/common"), false),
    ]
}

/// Resolve a pinned Proton / GE-Proton folder by its exact directory name (e.g. `"GE-Proton10-32"`).
#[must_use]
pub fn find_proton_dir_by_name(dirs: &XdgDirs, name: &str) -> Option<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains("..") {
        return None;
    }
    for (root, _) in proton_search_roots(dirs) {
        let candidate = root.join(trimmed);
        if candidate.is_dir() && candidate.join("proton").is_file() {
            return Some(candidate);
        }
    }
    None
}

/// List every installed Proton/GE-Proton, Wine, DXVK, VKD3D-Proton, and `umu-run` component.
#[must_use]
pub fn list_installed_runners(dirs: &XdgDirs) -> Vec<InstalledRunner> {
    let mut out = Vec::new();
    let mut seen_names = std::collections::HashSet::new();

    for (root, removable) in proton_search_roots(dirs) {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join("proton").is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !seen_names.insert(name.clone()) {
                continue;
            }
            let kind = if name.starts_with("GE-Proton") { RunnerKind::GeProton } else { RunnerKind::SteamProton };
            out.push(InstalledRunner { name, kind, size_bytes: dir_size_bounded(&path, 4), path, removable });
        }
    }

    if let Some(wine_path) = find_binary_path("wine") {
        let ver = Command::new(&wine_path)
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .and_then(|s| s.strip_prefix("wine-").map(str::to_owned))
            .filter(|s| !s.is_empty())
            .map_or_else(|| "Windows App Engine (Built-In)".to_owned(), |v| format!("Windows App Engine {v}"));
        out.push(InstalledRunner {
            name: ver,
            kind: RunnerKind::SystemWine,
            path: wine_path,
            size_bytes: 0,
            removable: false,
        });
    }

    if let Some(umu) = provision::find_umu_binary(dirs) {
        let path = PathBuf::from(&umu);
        let removable = path.starts_with(runners_dir(dirs));
        out.push(InstalledRunner {
            name: "Game Launch Engine".to_owned(),
            kind: RunnerKind::Umu,
            path,
            size_bytes: 0,
            removable,
        });
    }

    for (root, prefix, kind) in
        [(dxvk_dir(dirs), "dxvk-", RunnerKind::Dxvk), (vkd3d_dir(dirs), "vkd3d-proton-", RunnerKind::Vkd3d)]
    {
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() && name.starts_with(prefix) {
                    out.push(InstalledRunner {
                        name,
                        kind,
                        size_bytes: dir_size_bounded(&path, 3),
                        path,
                        removable: true,
                    });
                }
            }
        }
    }

    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// List selectable Proton/GE-Proton version names for the per-game Configure sheet.
#[must_use]
pub fn list_selectable_proton_names(dirs: &XdgDirs) -> Vec<String> {
    let mut names: Vec<String> = list_installed_runners(dirs)
        .into_iter()
        .filter(|r| matches!(r.kind, RunnerKind::GeProton | RunnerKind::SteamProton))
        .map(|r| r.name)
        .collect();
    names.sort();
    names.reverse();
    names
}

/// Query GitHub for recent GE-Proton releases available for 1-click download.
///
/// # Errors
/// Returns a user-facing error if offline or rate-limited.
pub fn fetch_ge_proton_releases() -> Result<Vec<AvailableRelease>, String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "15",
            "--max-time",
            "25",
            "-A",
            concat!("NeoDesk/", env!("CARGO_PKG_VERSION")),
            GITHUB_GE_PROTON_RELEASES,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("could not fetch runtime releases: {err}"))?;
    if !out.status.success() {
        return Err("could not reach upstream release server (offline or rate-limited)".to_owned());
    }
    parse_ge_proton_releases_json(&String::from_utf8_lossy(&out.stdout))
}

/// Parse GitHub releases array JSON into [`AvailableRelease`] rows.
///
/// # Errors
/// Returns an error if the JSON is malformed.
pub fn parse_ge_proton_releases_json(raw: &str) -> Result<Vec<AvailableRelease>, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(raw).map_err(|err| format!("invalid release list metadata: {err}"))?;
    let arr = parsed.as_array().ok_or_else(|| "release list was not an array".to_owned())?;
    let mut releases = Vec::new();
    for item in arr {
        let Some(tag) = item.get("tag_name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(assets) = item.get("assets").and_then(serde_json::Value::as_array) else {
            continue;
        };
        let mut tar_url = None;
        let mut sha512_url = None;
        for asset in assets {
            let (Some(name), Some(url)) = (
                asset.get("name").and_then(serde_json::Value::as_str),
                asset.get("browser_download_url").and_then(serde_json::Value::as_str),
            ) else {
                continue;
            };
            if name.starts_with("GE-Proton") && name.ends_with(".tar.gz") {
                tar_url = Some(url.to_owned());
            } else if name.starts_with("GE-Proton") && name.ends_with(".sha512sum") {
                sha512_url = Some(url.to_owned());
            }
        }
        if let Some(url) = tar_url {
            let published_at = item
                .get("published_at")
                .and_then(serde_json::Value::as_str)
                .map_or_default(|s| s.chars().take(10).collect());
            releases.push(AvailableRelease { tag: tag.to_owned(), tar_url: url, sha512_url, published_at });
        }
    }
    Ok(releases)
}

/// Download, SHA-512 verify, and install a specific GE-Proton release into NeoDesk's runner directory.
///
/// # Errors
/// Returns a descriptive error if download, checksum verification, or extraction fails.
pub fn install_ge_proton_release(
    dirs: &XdgDirs,
    release: &AvailableRelease,
    progress: &mut dyn FnMut(&str),
) -> Result<PathBuf, String> {
    // Reject empty tags, path separators, or traversal components from upstream metadata (`L7`).
    if release.tag.is_empty()
        || release.tag.contains('/')
        || release.tag.contains('\\')
        || release.tag.contains("..")
        || release.tag.contains('\0')
    {
        return Err(format!("invalid release tag {:?}", release.tag));
    }
    let proton_root = runners_dir(dirs).join("ge-proton");
    let expected_dir = proton_root.join(&release.tag);
    if expected_dir.join("proton").is_file() {
        return Ok(expected_dir);
    }
    fs::create_dir_all(&proton_root).map_err(|err| format!("create runner dir: {err}"))?;
    let tar_path = proton_root.join(format!(".{}.{}.tar.gz", release.tag, std::process::id()));
    progress(&format!("Downloading {}…", release.tag));
    curl_download(&release.tar_url, &tar_path)?;

    if let Some(ref sha_url) = release.sha512_url {
        progress(&format!("Verifying SHA-512 checksum for {}…", release.tag));
        let sha_path = proton_root.join(format!(".{}.{}.sha512sum", release.tag, std::process::id()));
        curl_download(sha_url, &sha_path)?;
        let res = verify_sha512(&tar_path, &sha_path);
        let _ = fs::remove_file(&sha_path);
        if let Err(err) = res {
            let _ = fs::remove_file(&tar_path);
            return Err(err);
        }
    }

    progress(&format!("Extracting {}…", release.tag));
    let extract_res = provision::extract_tar_subdir_atomic(&tar_path, &proton_root, "GE-Proton");
    let _ = fs::remove_file(&tar_path);
    let installed_dir = extract_res?;

    if expected_dir.join("proton").is_file() {
        Ok(expected_dir)
    } else if installed_dir.join("proton").is_file() {
        Ok(installed_dir)
    } else {
        provision::find_ge_proton_dir(dirs)
            .ok_or_else(|| "extracted runner archive contained no proton binary".to_owned())
    }
}

/// Download & cache the latest official DXVK release into NeoDesk's runtime store.
///
/// # Errors
/// Returns an error if the upstream release cannot be downloaded or extracted.
pub fn install_latest_dxvk(dirs: &XdgDirs, progress: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    progress("Downloading latest DirectX 8–11 Vulkan graphics layer…");
    provision::ensure_dxvk_cached(dirs)
}

/// Download & cache the latest official VKD3D-Proton release into NeoDesk's runtime store.
///
/// # Errors
/// Returns an error if the upstream release cannot be downloaded or extracted.
pub fn install_latest_vkd3d(dirs: &XdgDirs, progress: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    progress("Downloading latest DirectX 12 Vulkan graphics layer…");
    provision::ensure_vkd3d_cached(dirs)
}

/// Safely remove a NeoDesk-managed runtime directory (`runners/ge-proton/*`, `dxvk/*`, `vkd3d/*`).
/// Refuses to delete anything outside NeoDesk's managed runtime roots.
///
/// # Errors
/// Returns an error if `target` is outside the managed runtime directories or cannot be removed.
pub fn remove_managed_runner(dirs: &XdgDirs, target: &Path) -> Result<(), String> {
    let allowed_roots = [runners_dir(dirs).join("ge-proton"), dxvk_dir(dirs), vkd3d_dir(dirs)];
    let canonical = fs::canonicalize(target).map_err(|err| format!("resolve runner path: {err}"))?;
    let permitted = allowed_roots.iter().any(|root| {
        fs::canonicalize(root).is_ok_and(|canon_root| canonical.starts_with(&canon_root) && canonical != canon_root)
    });
    if !permitted {
        return Err("refused to remove system or non-NeoDesk runtime path".to_owned());
    }
    fs::remove_dir_all(&canonical).map_err(|err| format!("remove runner: {err}"))
}

fn find_binary_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn dir_size_bounded(dir: &Path, depth: usize) -> u64 {
    if depth == 0 {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                total = total.saturating_add(dir_size_bounded(&path, depth - 1));
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ge_proton_release_feed_and_enforces_removal_containment() {
        let sample = r#"[
            {
                "tag_name": "GE-Proton10-32",
                "published_at": "2026-12-01T12:00:00Z",
                "assets": [
                    {"name": "GE-Proton10-32.tar.gz", "browser_download_url": "https://example.invalid/GE-Proton10-32.tar.gz"},
                    {"name": "GE-Proton10-32.sha512sum", "browser_download_url": "https://example.invalid/GE-Proton10-32.sha512sum"}
                ]
            }
        ]"#;
        let rels = parse_ge_proton_releases_json(sample).expect("parse releases");
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].tag, "GE-Proton10-32");
        assert_eq!(rels[0].published_at, "2026-12-01");
        assert!(rels[0].sha512_url.is_some());

        let td = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: td.path().to_path_buf(),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            state_home: td.path().join("state"),
            cache_home: td.path().join("cache"),
            runtime_dir: None,
        };
        let managed = runners_dir(&dirs).join("ge-proton/GE-Proton10-32");
        fs::create_dir_all(&managed).expect("mkdir managed");
        fs::write(managed.join("proton"), b"#!/bin/sh\n").expect("write proton");

        assert_eq!(find_proton_dir_by_name(&dirs, "GE-Proton10-32"), Some(managed.clone()));
        assert!(find_proton_dir_by_name(&dirs, "../etc").is_none());

        let outside = td.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir outside");
        assert!(remove_managed_runner(&dirs, &outside).is_err());
        remove_managed_runner(&dirs, &managed).expect("remove managed");
        assert!(!managed.exists());
    }

    #[test]
    fn runner_ui_labels_contain_no_compat_layer_jargon() {
        const FORBIDDEN: &[&str] =
            &["wine", "proton", "waydroid", "android-translation-layer", "winetricks", "dxvk", "vkd3d", "umu"];
        for kind in [
            RunnerKind::GeProton,
            RunnerKind::SteamProton,
            RunnerKind::SystemWine,
            RunnerKind::Dxvk,
            RunnerKind::Vkd3d,
            RunnerKind::Umu,
        ] {
            let lbl = kind.label().to_ascii_lowercase();
            for term in FORBIDDEN {
                assert!(!lbl.contains(term), "RunnerKind::{kind:?} label '{}' contains '{term}'", kind.label());
            }
        }
    }
}
