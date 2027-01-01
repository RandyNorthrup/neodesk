// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic, zero-jargon on-demand runtime & console core provisioner for `neodesk-compat`.
//!
//! Ensures every Windows application (`.exe`, `.msi`, `.lnk`, `.bat`, `.cmd`) and every one of the
//! 43 supported console systems runs out of the box on a single click without ever sending users
//! to a terminal or telling them to install missing runtimes manually:
//! - Windows runtime: auto-provisions `umu-run`, SHA-512 verified GE-Proton, DXVK (D3D8/9/10/11),
//!   VKD3D-Proton (D3D12), `winetricks`, and required `RuntimePlan.runtime_verbs` into
//!   `$XDG_DATA_HOME/neodesk/compat/`.
//! - Console systems: auto-provisions `retroarch`, official Libretro buildbot `.so` cores into
//!   `$XDG_DATA_HOME/neodesk/compat/cores/`, joypad autoconfig profiles & slang shaders, official
//!   Arch standalone emulators via `neodesk-helper`, and Flathub Flatpak standalone emulators for
//!   modern 3D systems (PS2, PS3, Wii U, 3DS, Switch, Xbox).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use neodesk_compat_core::prefix::{
    APP_FONTS, APP_FONTS_DIRS, AppManifest, FONTS_KEY, WindowsEngine, app_fonts, read_registry_patch,
    resolve_windows_path_in, without_own_fonts, write_registry_patch,
};
use neodesk_compat_core::rom::{self, ConsoleSystem, RomLaunchPlan, RomSettings};
use neodesk_core::helper;
use neodesk_core::paths::{self, XdgDirs};

use crate::font_names::{FontNames, LOCAL_NAMES, with_names};

const GITHUB_UMU_LATEST: &str = "https://api.github.com/repos/Open-Wine-Components/umu-launcher/releases/latest";
const GITHUB_GE_PROTON_LATEST: &str = "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases/latest";
const GITHUB_DXVK_LATEST: &str = "https://api.github.com/repos/doitsujin/dxvk/releases/latest";
const GITHUB_VKD3D_LATEST: &str = "https://api.github.com/repos/HansKristian-Work/vkd3d-proton/releases/latest";
const GITHUB_XENIA_LATEST: &str = "https://api.github.com/repos/xenia-canary/xenia-canary-releases/releases/latest";
const GITHUB_RPCS3_LATEST: &str = "https://api.github.com/repos/RPCS3/rpcs3-binaries-linux/releases/latest";
const WINETRICKS_RAW_URL: &str = "https://raw.githubusercontent.com/Winetricks/winetricks/master/src/winetricks";
const VCREDIST_X64_URL: &str = "https://aka.ms/vs/17/release/vc_redist.x64.exe";
const VCREDIST_X86_URL: &str = "https://aka.ms/vs/17/release/vc_redist.x86.exe";
const LIBRETRO_AUTOCONFIG_ZIP: &str = "https://buildbot.libretro.com/assets/frontend/autoconfig.zip";
const LIBRETRO_SHADERS_ZIP: &str = "https://buildbot.libretro.com/assets/frontend/shaders_slang.zip";
const FLATHUB_REPO_URL: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";

/// Resolved executable command & optional environment additions for launching a Windows app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWindowsRunner {
    /// Executable path or command name (`umu-run` or `wine`).
    pub program: String,
    /// Optional extra environment variables (e.g. `PROTONPATH`, `GAMEID`).
    pub extra_env: HashMap<String, String>,
    /// True when the runner uses `umu-run` + `GE-Proton`.
    pub is_umu: bool,
}

/// Directory storing NeoDesk-managed compatibility runtimes (`$XDG_DATA_HOME/neodesk/compat/runners`).
#[must_use]
pub fn runners_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/runners")
}

/// Directory storing NeoDesk-managed DXVK releases (`$XDG_DATA_HOME/neodesk/compat/dxvk`).
#[must_use]
pub fn dxvk_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/dxvk")
}

/// Directory storing NeoDesk-managed VKD3D-Proton releases (`$XDG_DATA_HOME/neodesk/compat/vkd3d`).
#[must_use]
pub fn vkd3d_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/vkd3d")
}

/// Directory storing NeoDesk-managed Libretro `.so` cores (`$XDG_DATA_HOME/neodesk/compat/cores`).
#[must_use]
pub fn managed_cores_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join(rom::CORES_SUBDIR)
}

/// Directory storing NeoDesk-managed Libretro joypad autoconfig profiles.
#[must_use]
pub fn managed_autoconfig_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/autoconfig")
}

/// Directory storing NeoDesk-managed Libretro slang shaders (CRT / LCD filters).
#[must_use]
pub fn managed_shaders_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/shaders")
}

pub(crate) fn binary_in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

fn libretro_buildbot_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        _ => "x86_64",
    }
}

/// Build the official Libretro buildbot URL for a given core library stem (e.g. `"mesen_libretro"`).
#[must_use]
pub fn libretro_core_download_url(core_stem: &str) -> String {
    let arch = libretro_buildbot_arch();
    format!("https://buildbot.libretro.com/nightly/linux/{arch}/latest/{core_stem}.so.zip")
}

/// Map a console system to its preferred official Arch Linux package when a native standalone
/// emulator or `RetroArch` core is shipped directly in `[extra]`.
#[must_use]
pub const fn official_arch_emulator_pkg(system: ConsoleSystem) -> Option<&'static str> {
    match system {
        ConsoleSystem::GameCube | ConsoleSystem::Wii => Some("dolphin-emu"),
        ConsoleSystem::Psp => Some("ppsspp"),
        ConsoleSystem::GameBoy | ConsoleSystem::GameBoyColor | ConsoleSystem::GameBoyAdvance => Some("mgba-qt"),
        ConsoleSystem::NintendoDs => Some("desmume"),
        ConsoleSystem::Arcade => Some("mame"),
        ConsoleSystem::ScummVm => Some("scummvm"),
        ConsoleSystem::Dos => Some("dosbox"),
        _ => None,
    }
}

const USER_AGENT: &str = concat!("NeoDesk/", env!("CARGO_PKG_VERSION"));

fn log_warn(msg: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "neodesk-compat: {msg}");
}

#[derive(Debug, Clone)]
struct GitHubAsset {
    name: String,
    url: String,
    sha256: Option<String>,
}

pub(crate) fn curl_download(url: &str, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create download directory: {err}"))?;
    }
    // Use a per-process temp filename so concurrent launches never clobber each other's download (`M5`).
    let fname = dest.file_name().and_then(|n| n.to_str()).unwrap_or("download");
    let tmp = dest.with_file_name(format!(".{fname}.part.{}", std::process::id()));
    let status = Command::new("curl")
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "600", "-A", USER_AGENT, "-o"])
        .arg(&tmp)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("download failed to start: {err}"))?;
    if !status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(format!("could not download required runtime component from {url}"));
    }
    fs::rename(&tmp, dest).map_err(|err| format!("finalize downloaded file: {err}"))
}

fn fetch_github_release_assets(api_url: &str) -> Result<Vec<GitHubAsset>, String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "30", "-A", USER_AGENT, api_url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("query upstream release metadata: {err}"))?;
    if !out.status.success() {
        return Err("could not reach upstream release server (offline or rate-limited)".to_owned());
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|err| format!("invalid release metadata: {err}"))?;
    let assets = parsed
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "release metadata contained no assets".to_owned())?;
    let mut items = Vec::new();
    for item in assets {
        if let (Some(name), Some(url)) = (
            item.get("name").and_then(serde_json::Value::as_str),
            item.get("browser_download_url").and_then(serde_json::Value::as_str),
        ) {
            let sha256 = item
                .get("digest")
                .and_then(serde_json::Value::as_str)
                .and_then(|d| d.strip_prefix("sha256:"))
                .map(str::to_ascii_lowercase)
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            items.push(GitHubAsset { name: name.to_owned(), url: url.to_owned(), sha256 });
        }
    }
    Ok(items)
}

pub(crate) fn verify_sha256_hex(file: &Path, expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid SHA-256 integrity checksum format".to_owned());
    }
    let out = Command::new("sha256sum")
        .arg("--")
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("run sha256sum: {err}"))?;
    if !out.status.success() {
        return Err("SHA-256 verification failed".to_owned());
    }
    let actual =
        String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if actual != expected {
        return Err(format!("downloaded runtime failed SHA-256 integrity check (expected {expected}, got {actual})"));
    }
    Ok(())
}

pub(crate) fn verify_sha512_hex(file: &Path, expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 128 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid SHA-512 integrity checksum format".to_owned());
    }
    let out = Command::new("sha512sum")
        .arg("--")
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("run sha512sum: {err}"))?;
    if !out.status.success() {
        return Err("checksum verification failed".to_owned());
    }
    let actual =
        String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if actual != expected {
        return Err("downloaded runtime failed integrity verification".to_owned());
    }
    Ok(())
}

pub(crate) fn verify_sha512(file: &Path, sha512_file: &Path) -> Result<(), String> {
    let expected_raw = fs::read_to_string(sha512_file).map_err(|err| format!("read checksum file: {err}"))?;
    let expected = expected_raw
        .split_whitespace()
        .next()
        .ok_or_else(|| "checksum file was empty".to_owned())?
        .to_ascii_lowercase();
    verify_sha512_hex(file, &expected)
}

fn verify_github_asset_digest(file: &Path, asset: &GitHubAsset) -> Result<(), String> {
    if let Some(expected) = &asset.sha256 {
        verify_sha256_hex(file, expected)?;
    }
    Ok(())
}

fn parse_checksum_for_filename(manifest: &str, filename: &str) -> Option<String> {
    for line in manifest.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let clean = name.trim_start_matches('*');
        if clean.eq_ignore_ascii_case(filename) && hash.len() == 128 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn verify_dotnet_archive_sha512(version: &str, filename: &str, file: &Path) -> Result<(), String> {
    let sha_url = format!("https://builds.dotnet.microsoft.com/dotnet/checksums/{version}-sha.txt");
    let out = Command::new("curl")
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "30", "-A", USER_AGENT, &sha_url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("fetch .NET {version} checksum manifest: {err}"))?;
    if !out.status.success() {
        return Err(format!("could not fetch official Microsoft SHA-512 checksums for .NET {version}"));
    }
    let manifest = String::from_utf8_lossy(&out.stdout);
    let expected = parse_checksum_for_filename(&manifest, filename)
        .ok_or_else(|| format!("official Microsoft checksum manifest missing entry for {filename}"))?;
    verify_sha512_hex(file, &expected)
}

pub(crate) fn extract_tar(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|err| format!("create extraction dir: {err}"))?;
    let status = Command::new("tar")
        .args(["-xf"])
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("extract archive: {err}"))?;
    if !status.success() {
        return Err(format!("archive extraction failed for {}", archive.display()));
    }
    Ok(())
}

pub(crate) fn extract_zip(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|err| format!("create extraction dir: {err}"))?;
    let status = Command::new("unzip")
        .args(["-oq"])
        .arg(archive)
        .arg("-d")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("extract zip: {err}"))?;
    if !status.success() {
        return Err(format!("zip extraction failed for {}", archive.display()));
    }
    Ok(())
}

fn parse_ge_proton_version(name: &str) -> Option<(u32, u32)> {
    let rest = name.strip_prefix("GE-Proton")?;
    let (maj, min) = rest.split_once('-')?;
    let maj_num = maj.parse::<u32>().ok()?;
    let min_digits: String = min.chars().take_while(char::is_ascii_digit).collect();
    let min_num = min_digits.parse::<u32>().ok()?;
    Some((maj_num, min_num))
}

fn is_known_broken_ge_proton(name: &str) -> bool {
    // Upstream marked GE-Proton11-18 broken (shipped without lsteamclient, steam/umu helpers,
    // Wayland overlay controller focus, and NVIDIA descriptor-heap guard); replaced by 11-19.
    parse_ge_proton_version(name) == Some((11, 18))
}

pub(crate) fn find_ge_proton_dir(dirs: &XdgDirs) -> Option<PathBuf> {
    let search_roots = [
        runners_dir(dirs).join("ge-proton"),
        dirs.home.join(".steam/root/compatibilitytools.d"),
        dirs.data_home.join("Steam/compatibilitytools.d"),
        PathBuf::from("/usr/share/steam/compatibilitytools.d"),
    ];
    let mut found: Vec<(Option<(u32, u32)>, PathBuf)> = Vec::new();
    for root in search_roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir()
                && name.starts_with("GE-Proton")
                && !is_known_broken_ge_proton(&name)
                && path.join("proton").is_file()
            {
                found.push((parse_ge_proton_version(&name), path));
            }
        }
    }
    found.sort_by(|(va, pa), (vb, pb)| va.cmp(vb).then_with(|| pa.cmp(pb)));
    found.pop().map(|(_, p)| p)
}

pub(crate) fn find_umu_binary(dirs: &XdgDirs) -> Option<String> {
    if binary_in_path("umu-run") {
        return Some("umu-run".to_owned());
    }
    let managed = runners_dir(dirs).join("umu/umu-run");
    if managed.is_file() {
        return Some(managed.to_string_lossy().into_owned());
    }
    None
}

fn provision_umu_launcher(dirs: &XdgDirs) -> Result<String, String> {
    if let Some(existing) = find_umu_binary(dirs) {
        return Ok(existing);
    }
    let assets = fetch_github_release_assets(GITHUB_UMU_LATEST)?;
    let asset = assets
        .iter()
        .find(|a| {
            a.name.contains("zipapp")
                && Path::new(&a.name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("tar"))
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".tar.zst") || lower.ends_with(".tar.gz")
            })
        })
        .ok_or_else(|| "no compatible launcher package found upstream".to_owned())?;

    let umu_root = runners_dir(dirs).join("umu");
    fs::create_dir_all(&umu_root).map_err(|err| format!("create runner dir: {err}"))?;
    let archive = umu_root.join("umu-release.tar");
    curl_download(&asset.url, &archive)?;
    if let Err(err) = verify_github_asset_digest(&archive, asset) {
        let _ = fs::remove_file(&archive);
        return Err(err);
    }
    extract_tar(&archive, &umu_root)?;
    let _ = fs::remove_file(&archive);

    // Locate extracted `umu-run` anywhere inside `umu_root` and link/move to `umu_root/umu-run`.
    if let Some(found) = find_file_recursive(&umu_root, "umu-run", 4) {
        let dest = umu_root.join("umu-run");
        if found != dest {
            fs::copy(&found, &dest).map_err(|err| format!("install umu-run binary: {err}"))?;
        }
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))
            .map_err(|err| format!("chmod umu-run binary: {err}"))?;
        return Ok(dest.to_string_lossy().into_owned());
    }
    Err("could not locate launcher executable after extraction".to_owned())
}

fn provision_ge_proton(dirs: &XdgDirs) -> Result<PathBuf, String> {
    if let Some(existing) = find_ge_proton_dir(dirs) {
        return Ok(existing);
    }
    let assets = fetch_github_release_assets(GITHUB_GE_PROTON_LATEST)?;
    let tar_asset = assets
        .iter()
        .find(|a| a.name.starts_with("GE-Proton") && a.name.ends_with(".tar.gz"))
        .ok_or_else(|| "no high-performance runtime archive found upstream".to_owned())?;
    let sha_asset =
        assets.iter().find(|a| a.name.starts_with("GE-Proton") && a.name.ends_with(".sha512sum")).ok_or_else(|| {
            "upstream high-performance runtime release is missing its .sha512sum integrity file".to_owned()
        })?;

    let proton_root = runners_dir(dirs).join("ge-proton");
    fs::create_dir_all(&proton_root).map_err(|err| format!("create runtime dir: {err}"))?;
    let tar_path = proton_root.join(&tar_asset.name);
    curl_download(&tar_asset.url, &tar_path)?;

    let sha_path = proton_root.join(&sha_asset.name);
    curl_download(&sha_asset.url, &sha_path)?;
    let check = verify_sha512(&tar_path, &sha_path);
    let _ = fs::remove_file(&sha_path);
    if let Err(err) = check {
        let _ = fs::remove_file(&tar_path);
        return Err(err);
    }
    if let Err(err) = verify_github_asset_digest(&tar_path, tar_asset) {
        let _ = fs::remove_file(&tar_path);
        return Err(err);
    }

    extract_tar(&tar_path, &proton_root)?;
    let _ = fs::remove_file(&tar_path);
    find_ge_proton_dir(dirs).ok_or_else(|| "high-performance runtime extraction produced no runtime folder".to_owned())
}

fn find_file_recursive(root: &Path, wanted: &str, max_depth: usize) -> Option<PathBuf> {
    if max_depth == 0 {
        return None;
    }
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|n| n.to_str()) == Some(wanted) {
            return Some(path);
        }
        if path.is_dir()
            && let Some(hit) = find_file_recursive(&path, wanted, max_depth - 1)
        {
            return Some(hit);
        }
    }
    None
}

fn parse_numeric_version_key(name: &str) -> Vec<u32> {
    name.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse::<u32>().ok()).collect()
}

fn find_subdir_matching(root: &Path, prefix: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix)))
        .collect();
    // Sort by numeric version tuple so `dxvk-2.10` ranks above `dxvk-2.9` (`M5`).
    dirs.sort_by(|a, b| {
        let ka = a.file_name().and_then(|n| n.to_str()).map_or_default(parse_numeric_version_key);
        let kb = b.file_name().and_then(|n| n.to_str()).map_or_default(parse_numeric_version_key);
        ka.cmp(&kb).then_with(|| a.cmp(b))
    });
    dirs.pop()
}

/// Extract a tarball into a sibling temp directory and atomically rename the extracted `prefix*`
/// subdirectory into `root` so interrupted extractions never leave half-populated caches (`M5`).
pub(crate) fn extract_tar_subdir_atomic(archive: &Path, root: &Path, prefix: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(root).map_err(|err| format!("create cache dir: {err}"))?;
    let staging = root.join(format!(".staging-{}-{}", prefix.trim_end_matches('-'), std::process::id()));
    let _ = paths::remove_tree(&staging);
    if let Err(err) = extract_tar(archive, &staging) {
        let _ = paths::remove_tree(&staging);
        return Err(err);
    }
    let Some(extracted) = find_subdir_matching(&staging, prefix) else {
        let _ = paths::remove_tree(&staging);
        return Err(format!("archive contained no '{prefix}*' directory"));
    };
    let Some(leaf) = extracted.file_name() else {
        let _ = paths::remove_tree(&staging);
        return Err("extracted directory missing name".to_owned());
    };
    let target = root.join(leaf);
    if target.exists() {
        // Replace any stale/half-extracted directory with the freshly verified extraction (`M5` follow-up).
        let backup = root.join(format!(".old-{}-{}", leaf.to_string_lossy(), std::process::id()));
        let _ = paths::remove_tree(&backup);
        if fs::rename(&target, &backup).is_ok() {
            match fs::rename(&extracted, &target) {
                Ok(()) => {
                    let _ = paths::remove_tree(&backup);
                    let _ = paths::remove_tree(&staging);
                    return Ok(target);
                }
                Err(err) => {
                    let _ = fs::rename(&backup, &target);
                    let _ = paths::remove_tree(&staging);
                    return Err(format!("commit extracted runtime: {err}"));
                }
            }
        }
        let _ = paths::remove_tree(&staging);
        return Ok(target);
    }
    let res = fs::rename(&extracted, &target).map_err(|err| format!("commit extracted runtime: {err}"));
    let _ = paths::remove_tree(&staging);
    res.map(|()| target)
}

pub(crate) fn ensure_dxvk_cached(dirs: &XdgDirs) -> Result<PathBuf, String> {
    let root = dxvk_dir(dirs);
    if let Some(existing) = find_subdir_matching(&root, "dxvk-") {
        return Ok(existing);
    }
    let assets = fetch_github_release_assets(GITHUB_DXVK_LATEST)?;
    let asset = assets
        .iter()
        .find(|a| a.name.starts_with("dxvk-") && a.name.ends_with(".tar.gz"))
        .ok_or_else(|| "no DirectX graphics package found upstream".to_owned())?;
    fs::create_dir_all(&root).map_err(|err| format!("create graphics cache dir: {err}"))?;
    let archive = root.join(format!(".{}.{}", asset.name, std::process::id()));
    curl_download(&asset.url, &archive)?;
    if let Err(err) = verify_github_asset_digest(&archive, asset) {
        let _ = fs::remove_file(&archive);
        return Err(err);
    }
    let res = extract_tar_subdir_atomic(&archive, &root, "dxvk-");
    let _ = fs::remove_file(&archive);
    res
}

pub(crate) fn ensure_vkd3d_cached(dirs: &XdgDirs) -> Result<PathBuf, String> {
    let root = vkd3d_dir(dirs);
    if let Some(existing) = find_subdir_matching(&root, "vkd3d-proton-") {
        return Ok(existing);
    }
    let assets = fetch_github_release_assets(GITHUB_VKD3D_LATEST)?;
    let asset = assets
        .iter()
        .find(|a| a.name.starts_with("vkd3d-proton-") && (a.name.ends_with(".tar.zst") || a.name.ends_with(".tar.gz")))
        .ok_or_else(|| "no DirectX 12 graphics package found upstream".to_owned())?;
    fs::create_dir_all(&root).map_err(|err| format!("create dx12 cache dir: {err}"))?;
    let archive = root.join(format!(".{}.{}", asset.name, std::process::id()));
    curl_download(&asset.url, &archive)?;
    if let Err(err) = verify_github_asset_digest(&archive, asset) {
        let _ = fs::remove_file(&archive);
        return Err(err);
    }
    let res = extract_tar_subdir_atomic(&archive, &root, "vkd3d-proton-");
    let _ = fs::remove_file(&archive);
    res
}

fn copy_dlls_into(src_dir: &Path, dst_dir: &Path, dlls: &[&str]) -> usize {
    if !src_dir.is_dir() || fs::create_dir_all(dst_dir).is_err() {
        return 0;
    }
    let mut copied = 0;
    for dll in dlls {
        let src = src_dir.join(dll);
        if src.is_file() && fs::copy(&src, dst_dir.join(dll)).is_ok() {
            copied += 1;
        }
    }
    copied
}

fn bundled_dll_fingerprint(dir: &Path, dlls: &[&str]) -> String {
    let mut fp = String::from("bundled-neodesk");
    for dll in dlls {
        if let Ok(meta) = fs::metadata(dir.join(dll)) {
            let secs = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            let _ = write!(fp, ":{dll}={}:{secs}", meta.len());
        }
    }
    fp
}

fn wine_prefix_dir(pfx_or_root: &Path) -> PathBuf {
    if pfx_or_root.join("drive_c").is_dir() { pfx_or_root.to_path_buf() } else { pfx_or_root.join("pfx") }
}

/// Stage bundled OS-native patched DXVK / `dxvk-dxgi` `DirectComposition` bridge & VKD3D-Proton
/// DLLs (from `/usr/lib/wine/{dxvk,vkd3d-proton}` when installed by `wine-neodesk`, falling back
/// to user-cached upstream releases) directly into an isolated prefix (`system32` + `syswow64`)
/// so DirectX 8/9/10/11/12 & `DirectComposition` applications run on native Vulkan with zero manual
/// setup or downloads.
pub fn stage_graphics_dlls_if_needed(dirs: &XdgDirs, pfx: &Path, verbs: &[String], progress: &mut dyn FnMut(&str)) {
    stage_graphics_dlls_with_system_root(dirs, pfx, verbs, Path::new("/usr/lib/wine"), progress);
}

pub(crate) fn stage_graphics_dlls_with_system_root(
    dirs: &XdgDirs,
    pfx: &Path,
    verbs: &[String],
    system_wine_lib: &Path,
    progress: &mut dyn FnMut(&str),
) {
    let wants_dxvk = verbs.iter().any(|v| v.eq_ignore_ascii_case("dxvk"));
    let wants_vkd3d = verbs.iter().any(|v| v.eq_ignore_ascii_case("vkd3d") || v.eq_ignore_ascii_case("vkd3d-proton"));
    let wine_pfx = wine_prefix_dir(pfx);
    let sys32 = wine_pfx.join("drive_c/windows/system32");
    let syswow64 = wine_pfx.join("drive_c/windows/syswow64");

    let bundled_dxvk_64 = system_wine_lib.join("dxvk/x86_64-windows");
    let bundled_dxvk_32 = system_wine_lib.join("dxvk/i386-windows");
    let bundled_vkd3d_64 = system_wine_lib.join("vkd3d-proton/x86_64-windows");
    let bundled_vkd3d_32 = system_wine_lib.join("vkd3d-proton/i386-windows");

    if wants_dxvk {
        let stamp = pfx.join(".dxvk-staged");
        let expected_stamp = bundled_dll_fingerprint(&bundled_dxvk_64, &["dxgi.dll", "d3d11.dll", "d3d9.dll"]);
        let stamp_is_bundled = fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == expected_stamp);
        if bundled_dxvk_64.is_dir() && !stamp_is_bundled {
            progress("Preparing DirectX graphics acceleration…");
            let dlls = ["d3d8.dll", "d3d9.dll", "d3d10core.dll", "d3d11.dll", "dxgi.dll"];
            let c64 = copy_dlls_into(&bundled_dxvk_64, &sys32, &dlls);
            let c32 = copy_dlls_into(&bundled_dxvk_32, &syswow64, &dlls);
            if c64 > 0 || c32 > 0 {
                let _ = fs::write(&stamp, format!("{expected_stamp}\n"));
            }
        } else if !stamp.exists() {
            progress("Preparing DirectX graphics acceleration…");
            if let Ok(cache) = ensure_dxvk_cached(dirs) {
                let dlls = ["d3d8.dll", "d3d9.dll", "d3d10core.dll", "d3d11.dll", "dxgi.dll"];
                let c64 = copy_dlls_into(&cache.join("x64"), &sys32, &dlls);
                let c32 = copy_dlls_into(&cache.join("x32"), &syswow64, &dlls);
                if c64 > 0 || c32 > 0 {
                    let _ = fs::write(&stamp, b"ok\n");
                }
            }
        }
    }
    if wants_vkd3d {
        let stamp = pfx.join(".vkd3d-staged");
        let expected_stamp = bundled_dll_fingerprint(&bundled_vkd3d_64, &["d3d12.dll", "d3d12core.dll"]);
        let stamp_is_bundled = fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == expected_stamp);
        if bundled_vkd3d_64.is_dir() && !stamp_is_bundled {
            progress("Preparing DirectX 12 graphics acceleration…");
            let dlls = ["d3d12.dll", "d3d12core.dll"];
            let c64 = copy_dlls_into(&bundled_vkd3d_64, &sys32, &dlls);
            let c32 = copy_dlls_into(&bundled_vkd3d_32, &syswow64, &dlls);
            if c64 > 0 || c32 > 0 {
                let _ = fs::write(&stamp, format!("{expected_stamp}\n"));
            }
        } else if !stamp.exists() {
            progress("Preparing DirectX 12 graphics acceleration…");
            if let Ok(cache) = ensure_vkd3d_cached(dirs) {
                let dlls = ["d3d12.dll", "d3d12core.dll"];
                let c64 = copy_dlls_into(&cache.join("x64"), &sys32, &dlls);
                let c32 = copy_dlls_into(&cache.join("x86"), &syswow64, &dlls);
                if c64 > 0 || c32 > 0 {
                    let _ = fs::write(&stamp, b"ok\n");
                }
            }
        }
    }
    stage_gpu_video_bridges_with_root(&wine_pfx, system_wine_lib);
}

fn has_drm_vendor(vendor_hex: &str) -> bool {
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return false;
    };
    entries.flatten().any(|entry| {
        let vendor = entry.path().join("device/vendor");
        fs::read_to_string(vendor).is_ok_and(|s| s.trim().eq_ignore_ascii_case(vendor_hex))
    })
}

/// Stage OS-bundled hardware video encode/decode & compute bridges from `wine-neodesk`:
/// - Intel Quick Sync / oneVPL (`libmfx64-gen.dll` into Intel `DriverStore` repository)
/// - AMD AMF (`amfrt64.dll` into `system32`)
/// - NVIDIA CUDA / NVENC / `OptiX` / NVAPI (when an NVIDIA GPU is present on the host)
pub(crate) fn stage_gpu_video_bridges_with_root(wine_root: &Path, system_wine_lib: &Path) {
    let sys32 = wine_root.join("drive_c/windows/system32");
    let syswow64 = wine_root.join("drive_c/windows/syswow64");
    let neutron_unix = system_wine_lib.join("neutron/x86_64-unix");

    let intel_vpl = neutron_unix.join("libmfx64-gen.dll");
    if intel_vpl.is_file() {
        let intel_store = sys32.join("DriverStore/FileRepository/iigd_dch.inf_amd64");
        if fs::create_dir_all(&intel_store).is_ok() {
            let dst = intel_store.join("libmfx64-gen.dll");
            if needs_copy(&intel_vpl, &dst) {
                let _ = fs::copy(&intel_vpl, &dst);
            }
        }
    }

    let amd_amf = neutron_unix.join("amfrt64.dll");
    if amd_amf.is_file() && fs::create_dir_all(&sys32).is_ok() {
        let dst = sys32.join("amfrt64.dll");
        if needs_copy(&amd_amf, &dst) {
            let _ = fs::copy(&amd_amf, &dst);
        }
    }

    if has_drm_vendor("0x10de") || Path::new("/dev/nvidiactl").exists() {
        let nv_dir_64 = system_wine_lib.join("nvapi/x86_64-windows");
        let nv_dir_32 = system_wine_lib.join("nvapi/i386-windows");
        let nv_unix = system_wine_lib.join("nvidia-libs/x86_64-unix");
        let _ = copy_dlls_into(&nv_dir_64, &sys32, &["nvapi64.dll"]);
        let _ = copy_dlls_into(&nv_dir_64, &sys32, &["nvofapi64.dll"]);
        let _ = copy_dlls_into(&nv_dir_32, &syswow64, &["nvapi.dll"]);
        let _ = copy_dlls_into(&nv_unix, &sys32, &["nvcuda.dll", "nvcuvid.dll", "nvencodeapi64.dll", "nvoptix.dll"]);
        let nv_cuda_src = nv_unix.join("nvcuda.dll");
        if nv_cuda_src.is_file() {
            let nv_store = sys32.join("DriverStore/FileRepository/nv_dispi.inf_amd64");
            if fs::create_dir_all(&nv_store).is_ok() {
                let dst = nv_store.join("nvcuda64.dll");
                if needs_copy(&nv_cuda_src, &dst) {
                    let _ = fs::copy(&nv_cuda_src, &dst);
                }
            }
        }
    }
}

fn ensure_winetricks_binary(dirs: &XdgDirs) -> Option<String> {
    if binary_in_path("winetricks") {
        return Some("winetricks".to_owned());
    }
    let managed = runners_dir(dirs).join("winetricks");
    if managed.is_file() {
        return Some(managed.to_string_lossy().into_owned());
    }
    if curl_download(WINETRICKS_RAW_URL, &managed).is_ok() {
        let _ = fs::set_permissions(&managed, fs::Permissions::from_mode(0o755));
        return Some(managed.to_string_lossy().into_owned());
    }
    None
}

fn parse_dotnet_desktop_major(verb: &str) -> Option<u8> {
    let lower = verb.to_ascii_lowercase();
    let suffix = lower.strip_prefix("dotnetdesktop")?;
    let major: u8 = suffix.parse().ok()?;
    (6..=10).contains(&major).then_some(major)
}

fn fetch_dotnet_latest_version(channel: &str, major: u8) -> Result<String, String> {
    let version_url = format!("https://builds.dotnet.microsoft.com/dotnet/{channel}/{major}.0/latest.version");
    let out = Command::new("curl")
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "30", "-A", USER_AGENT, &version_url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("query .NET {channel} version: {err}"))?;
    if !out.status.success() {
        return Err(format!("could not resolve latest .NET {major} {channel} release"));
    }
    let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err("invalid .NET runtime version metadata".to_owned());
    }
    Ok(version)
}

fn ensure_dotnet_desktop_root(dirs: &XdgDirs, major: u8) -> Result<PathBuf, String> {
    let root = runners_dir(dirs).join("dotnet/x64");
    let ready_stamp = root.join(format!(".desktop-{major}-ready"));
    if ready_stamp.is_file() {
        return Ok(root);
    }
    fs::create_dir_all(&root).map_err(|err| format!("create .NET runtime dir: {err}"))?;

    // Download, SHA-512 verify against official Microsoft checksums, and extract portable Microsoft
    // .NET Core + Desktop Runtime ZIP archives directly into the shared x64 runtime tree.
    let rt_ver = fetch_dotnet_latest_version("Runtime", major)?;
    let rt_name = format!("dotnet-runtime-{rt_ver}-win-x64.zip");
    let rt_zip = root.join(&rt_name);
    let rt_url = format!("https://builds.dotnet.microsoft.com/dotnet/Runtime/{rt_ver}/{rt_name}");
    curl_download(&rt_url, &rt_zip)?;
    if let Err(err) = verify_dotnet_archive_sha512(&rt_ver, &rt_name, &rt_zip) {
        let _ = fs::remove_file(&rt_zip);
        return Err(err);
    }
    let rt_res = extract_zip(&rt_zip, &root);
    let _ = fs::remove_file(&rt_zip);
    rt_res?;

    let desk_ver = fetch_dotnet_latest_version("WindowsDesktop", major)?;
    let desk_name = format!("windowsdesktop-runtime-{desk_ver}-win-x64.zip");
    let desk_zip = root.join(&desk_name);
    let desk_url = format!("https://builds.dotnet.microsoft.com/dotnet/WindowsDesktop/{desk_ver}/{desk_name}");
    curl_download(&desk_url, &desk_zip)?;
    if let Err(err) = verify_dotnet_archive_sha512(&desk_ver, &desk_name, &desk_zip) {
        let _ = fs::remove_file(&desk_zip);
        return Err(err);
    }
    let desk_res = extract_zip(&desk_zip, &root);
    let _ = fs::remove_file(&desk_zip);
    desk_res?;

    // Best-effort ASP.NET Core Runtime (`Microsoft.AspNetCore.App`) for modern .NET desktop apps
    // that embed a local web server or Blazor/SignalR host (e.g. ColorControl, media managers).
    if let Ok(asp_ver) = fetch_dotnet_latest_version("aspnetcore/Runtime", major) {
        let asp_name = format!("aspnetcore-runtime-{asp_ver}-win-x64.zip");
        let asp_zip = root.join(&asp_name);
        let asp_url = format!("https://builds.dotnet.microsoft.com/dotnet/aspnetcore/Runtime/{asp_ver}/{asp_name}");
        if let Ok(()) = curl_download(&asp_url, &asp_zip) {
            if let Err(err) =
                verify_dotnet_archive_sha512(&asp_ver, &asp_name, &asp_zip).and_then(|()| extract_zip(&asp_zip, &root))
            {
                log_warn(&format!("optional ASP.NET Core {asp_ver} runtime skipped: {err}"));
            }
            let _ = fs::remove_file(&asp_zip);
        }
    }

    fs::write(&ready_stamp, format!("{rt_ver}\n{desk_ver}\n"))
        .map_err(|err| format!("write .NET {major} ready stamp: {err}"))?;
    Ok(root)
}

fn install_dotnet_desktop_if_needed(dirs: &XdgDirs, pfx: &Path, major: u8, progress: &mut dyn FnMut(&str)) {
    let link_path = wine_prefix_dir(pfx).join("drive_c/Program Files/dotnet");
    let stamp = pfx.join(format!(".dotnetdesktop{major}-installed"));
    if stamp.exists() && link_path.exists() {
        return;
    }
    progress(&format!("Preparing .NET {major} Desktop Runtime…"));
    let shared_root = match ensure_dotnet_desktop_root(dirs, major) {
        Ok(root) => root,
        Err(err) => {
            log_warn(&format!(".NET {major} Desktop Runtime setup failed: {err}"));
            return;
        }
    };
    if let Some(parent) = link_path.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        log_warn(&format!("could not create {}: {err}", parent.display()));
        return;
    }
    match link_path.symlink_metadata() {
        Ok(_) => {}
        Err(_) => {
            if let Err(err) = std::os::unix::fs::symlink(&shared_root, &link_path) {
                log_warn(&format!("could not link .NET runtime into prefix: {err}"));
                return;
            }
        }
    }
    if let Err(err) = fs::write(&stamp, b"ok\n") {
        log_warn(&format!("could not write .NET stamp {}: {err}", stamp.display()));
    }
}

const TEMURIN_JRE21_API: &str =
    "https://api.adoptium.net/v3/assets/latest/21/hotspot?architecture=x64&image_type=jre&os=windows&vendor=eclipse";

const JAVASOFT_REGISTRY_PATCH: &str = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\JavaSoft\\Java Runtime Environment]\r\n\
\"CurrentVersion\"=\"1.8\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\JavaSoft\\Java Runtime Environment\\1.8]\r\n\
\"JavaHome\"=\"C:\\\\Program Files\\\\Java\\\\jre\"\r\n\
\"RuntimeLib\"=\"C:\\\\Program Files\\\\Java\\\\jre\\\\bin\\\\server\\\\jvm.dll\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\JavaSoft\\JRE]\r\n\
\"CurrentVersion\"=\"21\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\JavaSoft\\JRE\\21]\r\n\
\"JavaHome\"=\"C:\\\\Program Files\\\\Java\\\\jre\"\r\n\
\"RuntimeLib\"=\"C:\\\\Program Files\\\\Java\\\\jre\\\\bin\\\\server\\\\jvm.dll\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\JavaSoft\\Java Runtime Environment]\r\n\
\"CurrentVersion\"=\"1.8\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\JavaSoft\\Java Runtime Environment\\1.8]\r\n\
\"JavaHome\"=\"C:\\\\Program Files\\\\Java\\\\jre\"\r\n\
\"RuntimeLib\"=\"C:\\\\Program Files\\\\Java\\\\jre\\\\bin\\\\server\\\\jvm.dll\"\r\n";

fn fetch_temurin_jre21_asset() -> Result<(String, String), String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "30", "-A", USER_AGENT, TEMURIN_JRE21_API])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("query Eclipse Adoptium JRE 21 metadata: {err}"))?;
    if !out.status.success() {
        return Err("could not reach Eclipse Adoptium release API".to_owned());
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|err| format!("invalid Adoptium metadata: {err}"))?;
    let pkg = parsed
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("binary"))
        .and_then(|bin| bin.get("package"))
        .ok_or_else(|| "Adoptium metadata contained no Windows x64 JRE package".to_owned())?;
    let link = pkg
        .get("link")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "Adoptium metadata contained no Windows x64 JRE link".to_owned())?;
    let checksum = pkg
        .get("checksum")
        .and_then(serde_json::Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "Adoptium metadata contained no valid SHA-256 checksum".to_owned())?;
    Ok((link, checksum))
}

fn ensure_windows_jre_root(dirs: &XdgDirs) -> Result<PathBuf, String> {
    let root = runners_dir(dirs).join("jre/x64");
    if root.join("bin/java.exe").is_file() {
        return Ok(root);
    }
    fs::create_dir_all(&root).map_err(|err| format!("create Windows JRE dir: {err}"))?;
    let (url, expected_sha256) = fetch_temurin_jre21_asset()?;
    let tmp_dir = runners_dir(dirs).join("jre/.unpack");
    let _ = paths::remove_tree(&tmp_dir);
    let zip_path = runners_dir(dirs).join("jre/temurin-jre21-win-x64.zip");
    curl_download(&url, &zip_path)?;
    if let Err(err) = verify_sha256_hex(&zip_path, &expected_sha256) {
        let _ = fs::remove_file(&zip_path);
        return Err(err);
    }
    let extract_res = extract_zip(&zip_path, &tmp_dir);
    let _ = fs::remove_file(&zip_path);
    extract_res?;
    let extracted_root = fs::read_dir(&tmp_dir)
        .ok()
        .and_then(|mut it| it.find_map(|e| e.ok().map(|e| e.path()).filter(|p| p.join("bin/java.exe").is_file())))
        .unwrap_or_else(|| tmp_dir.clone());
    if extracted_root != root {
        let _ = paths::remove_tree(&root);
        if fs::rename(&extracted_root, &root).is_err() {
            copy_dir_recursive(&extracted_root, &root).map_err(|err| format!("stage Windows JRE: {err}"))?;
        }
    }
    let _ = paths::remove_tree(&tmp_dir);
    if root.join("bin/java.exe").is_file() {
        Ok(root)
    } else {
        Err("extracted Windows JRE did not contain bin/java.exe".to_owned())
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn install_windows_jre_if_needed<S: std::hash::BuildHasher>(
    dirs: &XdgDirs,
    pfx: &Path,
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) {
    let link_path = wine_prefix_dir(pfx).join("drive_c/Program Files/Java/jre");
    let stamp = pfx.join(".jre21-installed");
    if stamp.exists() && link_path.exists() {
        return;
    }
    progress("Preparing Java Runtime Environment…");
    let shared_root = match ensure_windows_jre_root(dirs) {
        Ok(root) => root,
        Err(err) => {
            log_warn(&format!("Windows JRE setup failed: {err}"));
            return;
        }
    };
    if let Some(parent) = link_path.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        log_warn(&format!("could not create {}: {err}", parent.display()));
        return;
    }
    if link_path.symlink_metadata().is_err()
        && let Err(err) = std::os::unix::fs::symlink(&shared_root, &link_path)
    {
        log_warn(&format!("could not link Windows JRE into prefix: {err}"));
        return;
    }
    let reg_path = pfx.join("javasoft-jre.reg");
    if let Err(err) = fs::write(&reg_path, JAVASOFT_REGISTRY_PATCH) {
        log_warn(&format!("could not write Java registry patch: {err}"));
        return;
    }
    let headless = crate::headless_wine_env(env);
    let reg_ok = Command::new("wine")
        .args(["regedit", "/S"])
        .arg(&reg_path)
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    crate::run_wineserver_wait(&headless);
    if !reg_ok {
        log_warn("wine regedit failed for JavaSoft keys; will retry on next launch");
        return;
    }
    if let Err(err) = fs::write(&stamp, b"ok\n") {
        log_warn(&format!("could not write JRE ready stamp: {err}"));
    }
}

const WEBVIEW2_X64_URL: &str = "https://go.microsoft.com/fwlink/?linkid=2124701";

const SHIM_DLLS: [&str; 8] = [
    "ole32.dll",
    "ole32_wine.dll",
    "neodesk_compat_shim.dll",
    "sppc.dll",
    "neodesk_uia.dll",
    "webauthn.dll",
    "winget.exe",
    "choco.exe",
];

fn file_mtime_token(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// Compute a lightweight fingerprint for `/usr/share/neodesk/compat/shims` and `/usr/lib/wine/neutron`
/// so warm launches skip scanning 8 system font directories (~100+ `stat` syscalls) whenever
/// NeoDesk shims and bridges have not changed (`H146`).
fn shims_and_fonts_fingerprint(shim_dir: &Path, neutron_unix: &Path) -> String {
    let mut fp = String::from("v4");
    for dll in SHIM_DLLS {
        let p = shim_dir.join(dll);
        let len = fs::metadata(&p).map_or(0, |m| m.len());
        let mt = file_mtime_token(&p);
        let _ = std::fmt::Write::write_fmt(&mut fp, format_args!("|{dll}:{len}:{mt}"));
    }
    let _ = std::fmt::Write::write_fmt(&mut fp, format_args!("|n:{}", file_mtime_token(neutron_unix)));
    let win_font_dir = Path::new(APP_FONTS_DIRS[0]).join("NeoDeskUI.ttf");
    let _ = std::fmt::Write::write_fmt(&mut fp, format_args!("|wf:{}", file_mtime_token(&win_font_dir)));
    let mut names = DefaultHasher::new();
    (APP_FONTS, LOCAL_NAMES).hash(&mut names);
    let _ = std::fmt::Write::write_fmt(&mut fp, format_args!("|wn:{:x}", names.finish()));
    fp
}

/// The maker's mark of a font file (`achVendID` in its `OS/2` table).
fn font_vendor(path: &Path) -> Option<[u8; 4]> {
    let mut file = fs::File::open(path).ok()?;
    let mut head = [0_u8; 16];
    file.read_exact(&mut head).ok()?;
    if head.starts_with(b"ttcf") {
        file.seek(SeekFrom::Start(u64::from(u32::from_be_bytes([head[12], head[13], head[14], head[15]])))).ok()?;
        file.read_exact(&mut head[..12]).ok()?;
    } else {
        file.seek(SeekFrom::Start(12)).ok()?;
    }
    for _ in 0..u16::from_be_bytes([head[4], head[5]]) {
        let mut table = [0_u8; 16];
        file.read_exact(&mut table).ok()?;
        if table.starts_with(b"OS/2") {
            let start = u32::from_be_bytes([table[8], table[9], table[10], table[11]]);
            let mut vendor = [0_u8; 4];
            file.seek(SeekFrom::Start(u64::from(start) + 58)).ok()?;
            file.read_exact(&mut vendor).ok()?;
            return Some(vendor);
        }
    }
    None
}

/// Whether a file in an app's `C:\Windows\Fonts` came from NeoDesk or Wine and not from the user or an installer: NeoDesk's
/// fonts, Wine's own, and those that Wine makes from Liberation (Arial, Times New Roman, Courier New) and `WenQuanYi` (`YaHei`).
/// Everything else with the name of a Windows font is a real one and stays.
pub(crate) fn is_stand_in_font(path: &Path) -> bool {
    font_vendor(path).is_some_and(|vendor| [b"NEOD", b"Wine", b"1ASC", b"WQYF"].contains(&&vendor))
}

/// Whether an app's registry lists a font with a real file, wherever it is: one from the user, an installer, or a package of
/// Linux, and not a stand-in or a file that is gone.
fn is_own_font_file(wine_root: &Path, file: &str) -> bool {
    let found = match file.split_once(':') {
        Some((drive, rest)) => {
            resolve_windows_path_in(&wine_root.join("dosdevices").join(format!("{}:", drive.to_lowercase())), rest)
        }
        None => resolve_windows_path_in(&wine_root.join("drive_c/windows/Fonts"), file),
    };
    found.is_some_and(|path| {
        fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() > 0) && !is_stand_in_font(&path)
    })
}

/// Run `regedit` or `reg` for an app without a window, and tell whether it worked.
fn run_registry_tool(program: &str, args: &[&str], headless: &HashMap<String, String>) -> bool {
    Command::new("wine")
        .arg(program)
        .args(args)
        .env_clear()
        .envs(headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Import `neodesk.reg` into an app's registry. The entries of fonts that are really there stay: a program that looks for the
/// file of Arial in the registry gets the one that was installed, and Wine finds fonts outside its folder only that way.
pub(crate) fn apply_registry_patch(pfx: &Path, headless: &HashMap<String, String>) -> bool {
    let reg = pfx.join("neodesk.reg");
    let wine_root = if pfx.join("pfx").is_dir() { pfx.join("pfx") } else { pfx.to_path_buf() };
    let listed = pfx.join(".listed-fonts.reg");
    let mut import = reg.clone();
    if run_registry_tool(
        "reg",
        &["export", FONTS_KEY, &crate::unix_to_wine_path(&listed.to_string_lossy()), "/y"],
        headless,
    ) && let (Ok(patch), Ok(exported)) = (read_registry_patch(&reg), read_registry_patch(&listed))
    {
        let without = without_own_fonts(&patch, &exported, |file| is_own_font_file(&wine_root, file));
        if without != patch && write_registry_patch(&listed, &without).is_ok() {
            import.clone_from(&listed);
        }
    }
    let applied = run_registry_tool("regedit", &["/s", &crate::unix_to_wine_path(&import.to_string_lossy())], headless);
    let _ = fs::remove_file(&listed);
    applied
}

/// Wine's versions of Arial, Times New Roman, Courier New, and `YaHei`. They have no bold and italic (#153) and would take the
/// place of NeoDesk's fonts, which have.
const WINES_VERSIONS: [&str; 4] = ["arial.ttf", "times.ttf", "cour.ttf", "msyh.ttf"];

/// Whether NeoDesk up to 0.2.12 put a file of this name into an app's `C:\Windows\Fonts` that has its Windows name now.
fn is_former_font(name: &str) -> bool {
    app_fonts().any(|font| font.file == name && font.file != font.file_for_apps())
}

/// Whether to copy a file from Wine's folder of fonts to `dst`. Wine's fonts are only for what is missing: never instead of a
/// real font or of one from [`stage_app_fonts`]. An older Wine package also has the files that [`is_former_font`] knows.
fn wants_wines_font(name: &str, dst: &Path) -> bool {
    let is = |other: &str| name.eq_ignore_ascii_case(other);
    if WINES_VERSIONS.into_iter().any(is) || is_former_font(name) {
        return false;
    }
    if ["symbol.ttf", "marlett.ttf"].into_iter().any(is) {
        return !dst.is_file() || is_stand_in_font(dst);
    }
    !dst.is_file() || !app_fonts().any(|font| is(font.windows_file))
}

/// Remove what NeoDesk up to 0.2.12 put into an app's `C:\Windows\Fonts` and what would come before the fonts that belong
/// there now: copies under NeoDesk's own file names, and [`WINES_VERSIONS`].
fn purge_former_fonts(fonts_dst: &Path) {
    let Ok(entries) = fs::read_dir(fonts_dst) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if is_former_font(name)
            || (WINES_VERSIONS.iter().any(|old| name.eq_ignore_ascii_case(old))
                && font_vendor(&entry.path()).is_some_and(|vendor| [b"1ASC", b"WQYF"].contains(&&vendor)))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Copy the stand-ins for the fonts of Windows from `sources` to `shared`, with the file names and the names inside that they
/// have on Windows: many programs open the file instead of asking for the font (#263), or look for the name in it (#264).
/// All apps of the user share these copies. They are made again when the fonts or the names change; nobody else writes or
/// uses them as long as the returned file is open.
fn name_app_fonts(sources: &[&Path], shared: &Path) -> std::io::Result<fs::File> {
    fs::create_dir_all(shared)?;
    let in_use = fs::File::create(shared.join(".lock"))?;
    in_use.lock()?;
    let find =
        |name: &str| sources.iter().map(|folder| folder.join(name)).find(|file| file.is_file()).unwrap_or_default();
    let mut wanted = format!("{APP_FONTS}{LOCAL_NAMES:?}\n");
    for font in app_fonts() {
        let file = find(font.file);
        let _ = writeln!(wanted, "{} {}", fs::metadata(&file).map_or(0, |meta| meta.len()), file_mtime_token(&file));
    }
    let made_from = shared.join(".made-from");
    if fs::read_to_string(&made_from).is_ok_and(|made| made == wanted) {
        return Ok(in_use);
    }
    for old in fs::read_dir(shared)?.flatten().filter(|old| old.file_name() != ".lock") {
        fs::remove_file(old.path())?;
    }
    for font in app_fonts() {
        let Ok(data) = fs::read(find(font.file)) else { continue };
        let names = FontNames {
            family: font.stands_for,
            style: font.style,
            full_name: font.full_name,
            post_script_name: font.post_script_name,
            typographic_family: font.typographic_family,
            typographic_style: font.typographic_style,
            listed_family: font.listed_family,
            listed_style: font.listed_style,
        };
        fs::write(shared.join(font.file_for_apps()), with_names(&data, &names).unwrap_or(data))?;
    }
    fs::write(&made_from, wanted)?;
    Ok(in_use)
}

/// Put the stand-ins for the fonts of Windows from the folder of [`name_app_fonts`] into an app's `C:\Windows\Fonts`. A font
/// that the user installed stays.
fn stage_app_fonts(shared: &Path, fonts_dst: &Path) -> std::io::Result<()> {
    let there: HashMap<String, PathBuf> = fs::read_dir(fonts_dst)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| (entry.file_name().to_string_lossy().to_lowercase(), entry.path()))
        .collect();
    for font in app_fonts() {
        let name = font.file_for_apps();
        let src = shared.join(name);
        let dst = there.get(&name.to_lowercase()).cloned().unwrap_or_else(|| fonts_dst.join(name));
        let users = fs::metadata(&dst).is_ok_and(|meta| meta.len() > 0) && !is_stand_in_font(&dst);
        if src.is_file() && !users && needs_copy(&src, &dst) {
            // Programs that run keep the old file.
            let _ = fs::remove_file(&dst);
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Stage NeoDesk OS universal Windows compatibility shims (`ole32.dll`, `ole32_wine.dll`,
/// `neodesk_compat_shim.dll`, `sppc.dll`, `neodesk_uia.dll`), the stand-ins for the fonts of Windows
/// (`app-fonts-neodesk`), and other document fonts (`Selawik`, `Carlito`, `Caladea`, `Liberation`) into `pfx`.
///
/// Idempotent and fast: uses a `.shims-fonts-staged` mtime/size fingerprint inside `pfx/pfx/` so
/// warm launches and cloned base prefixes skip redundant directory walks in `< 0.1 ms`, while any
/// upgraded shim DLL still propagates automatically on the very next launch.
pub fn stage_universal_shims_and_fonts(pfx: &Path) {
    stage_universal_shims_and_fonts_with_roots(
        pfx,
        Path::new("/usr/share/neodesk/compat/shims"),
        Path::new("/usr/lib/wine"),
    );
}

pub(crate) fn stage_universal_shims_and_fonts_with_roots(pfx: &Path, shim_dir: &Path, system_wine_lib: &Path) {
    let wine_root = if pfx.join("pfx").is_dir() { pfx.join("pfx") } else { pfx.to_path_buf() };
    let sys32 = wine_root.join("drive_c/windows/system32");
    let fonts_dst = wine_root.join("drive_c/windows/Fonts");
    let stamp = wine_root.join(".shims-fonts-staged");
    let neutron_unix = system_wine_lib.join("neutron/x86_64-unix");
    let fingerprint = shims_and_fonts_fingerprint(shim_dir, &neutron_unix);

    let has_nvidia = has_drm_vendor("0x10de") || Path::new("/dev/nvidiactl").exists();
    let nvidia_bridges_ready = !has_nvidia
        || !system_wine_lib.join("nvidia-libs/x86_64-unix/nvcuda.dll").is_file()
        || (sys32.join("nvcuda.dll").is_file()
            && sys32.join("nvencodeapi64.dll").is_file()
            && sys32.join("nvapi64.dll").is_file());

    // Promote genuine Microsoft `d3dcompiler_47.dll` (e.g. from Edge WebView2) over Wine's
    // builtin stub so Direct3D HLSL compilers (Photoshop GPU compositing, Camera Raw, Lightroom)
    // pass GPU compute self-tests cleanly.
    promote_genuine_d3dcompiler_47(&wine_root, shim_dir);

    if fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == fingerprint)
        && nvidia_bridges_ready
        && (!shim_dir.join("neodesk_compat_shim.dll").is_file() || sys32.join("neodesk_compat_shim.dll").is_file())
        && (!Path::new(APP_FONTS_DIRS[0]).join("NeoDeskUI.ttf").is_file() || fonts_dst.join("segoeui.ttf").is_file())
        && (!Path::new("/usr/share/fonts/neodesk-selawik/selawk.ttf").is_file()
            || fonts_dst.join("selawk.ttf").is_file())
    {
        return;
    }

    if shim_dir.is_dir() && fs::create_dir_all(&sys32).is_ok() {
        for dll in SHIM_DLLS {
            let src = shim_dir.join(dll);
            let dst = sys32.join(dll);
            if src.is_file() && needs_copy(&src, &dst) {
                let _ = fs::remove_file(&dst);
                let _ = fs::copy(&src, &dst);
            }
        }
    }

    stage_gpu_video_bridges_with_root(&wine_root, system_wine_lib);

    // Without the stamp the next start tries again, for instance after the disk was full.
    let mut fonts_ready = true;
    if fs::create_dir_all(&fonts_dst).is_ok() {
        purge_former_fonts(&fonts_dst);
        if Path::new(APP_FONTS_DIRS[0]).is_dir() {
            let shared = pfx.parent().unwrap_or(pfx).join(".app-fonts");
            fonts_ready = name_app_fonts(&APP_FONTS_DIRS.map(Path::new), &shared)
                .and_then(|_in_use| stage_app_fonts(&shared, &fonts_dst))
                .is_ok();
        }
        for font_dir in [
            Path::new("/usr/share/fonts/neodesk-selawik"),
            Path::new("/usr/share/fonts/neodesk-emoji"),
            Path::new("/usr/share/neodesk/explorer/fonts"),
            Path::new("/usr/share/wine/fonts"),
            Path::new("/usr/share/fonts/carlito"),
            Path::new("/usr/share/fonts/caladea"),
            Path::new("/usr/share/fonts/crosextra"),
            Path::new("/usr/share/fonts/liberation"),
        ] {
            let Ok(entries) = fs::read_dir(font_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
                    && let Some(name) = path.file_name()
                {
                    let dst = fonts_dst.join(name);
                    if font_dir == Path::new("/usr/share/wine/fonts")
                        && !name.to_str().is_some_and(|name| wants_wines_font(name, &dst))
                    {
                        continue;
                    }
                    if needs_copy(&path, &dst) {
                        let _ = fs::copy(&path, &dst);
                    }
                }
            }
        }
    }
    if fonts_ready {
        let _ = fs::write(&stamp, format!("{fingerprint}\n"));
    }
}

fn needs_copy(src: &Path, dst: &Path) -> bool {
    let Ok(s_meta) = fs::metadata(src) else {
        return false;
    };
    let Ok(d_meta) = fs::symlink_metadata(dst) else {
        return true;
    };
    if d_meta.file_type().is_symlink() {
        return true;
    }
    if s_meta.len() != d_meta.len() {
        return true;
    }
    match (s_meta.modified(), d_meta.modified()) {
        (Ok(s_t), Ok(d_t)) => s_t > d_t,
        _ => false,
    }
}

fn find_webview2_version(edge_webview_root: &Path) -> Option<String> {
    let app_dir = edge_webview_root.join("Application");
    let entries = fs::read_dir(&app_dir).ok()?;
    let mut versions: Vec<String> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("msedgewebview2.exe").is_file())
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .collect();
    versions.sort();
    versions.pop()
}

/// Build the official Microsoft Edge `WebView2` `EdgeUpdate\Clients` registry markers for both
/// 64-bit and `WOW6432Node` views so `pywebview`, `.NET` `Microsoft.Web.WebView2`, Tauri, and C++
/// `WebView2Loader.dll` hosts detect the shared runtime cleanly via the Windows Registry.
#[must_use]
pub(crate) fn render_webview2_registry_patch(version: &str) -> String {
    format!(
        "Windows Registry Editor Version 5.00\r\n\r\n\
         [HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}}]\r\n\
         \"pv\"=\"{version}\"\r\n\
         \"name\"=\"Microsoft Edge WebView2 Runtime\"\r\n\r\n\
         [HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}}]\r\n\
         \"pv\"=\"{version}\"\r\n\
         \"name\"=\"Microsoft Edge WebView2 Runtime\"\r\n\r\n\
         [HKEY_LOCAL_MACHINE\\System\\CurrentControlSet\\Services\\edgeupdate]\r\n\
         \"Start\"=dword:00000004\r\n\r\n\
         [HKEY_LOCAL_MACHINE\\System\\CurrentControlSet\\Services\\edgeupdatem]\r\n\
         \"Start\"=dword:00000004\r\n"
    )
}

fn sync_webview2_registry_if_needed<S: std::hash::BuildHasher>(
    pfx: &Path,
    version: &str,
    env: &HashMap<String, String, S>,
) {
    let stamp = pfx.join(".webview2-reg-v1");
    if fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == version) {
        return;
    }
    if !binary_in_path("wine") {
        return;
    }
    let reg_path = pfx.join("webview2-clients.reg");
    if fs::write(&reg_path, render_webview2_registry_patch(version)).is_err() {
        return;
    }
    let wine_root = wine_prefix_dir(pfx);
    let had_running = crate::any_wine_process_in_prefix(&wine_root);
    let headless = crate::headless_wine_env(env);
    let ok = Command::new("wine")
        .args(["regedit", "/s"])
        .arg(crate::unix_to_wine_path(&reg_path.to_string_lossy()))
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !had_running {
        crate::run_wineserver_wait(&headless);
    }
    if ok {
        let _ = fs::write(&stamp, format!("{version}\n"));
    }
}

fn install_webview2_if_needed<S: std::hash::BuildHasher>(
    dirs: &XdgDirs,
    pfx: &Path,
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) {
    let wine_root = wine_prefix_dir(pfx);
    let wv_root = wine_root.join("drive_c/Program Files (x86)/Microsoft/EdgeWebView");
    if let Some(ver) = find_webview2_version(&wv_root) {
        sync_webview2_registry_if_needed(pfx, &ver, env);
        return;
    }

    // Fast path: symlink the shared cached EdgeWebView2 runtime (`< 1 ms`, zero 400 MB duplication)
    // and stamp the official EdgeUpdate Clients registry keys so every WebView2 app works instantly.
    let shared_wv = runners_dir(dirs).join("webview2/EdgeWebView");
    if let Some(ver) = find_webview2_version(&shared_wv)
        && let Some(parent) = wv_root.parent()
        && fs::create_dir_all(parent).is_ok()
    {
        if wv_root.symlink_metadata().is_err() {
            let _ = std::os::unix::fs::symlink(&shared_wv, &wv_root);
        }
        if find_webview2_version(&wv_root).is_some() {
            sync_webview2_registry_if_needed(pfx, &ver, env);
            return;
        }
    }

    progress("Installing Microsoft Edge WebView2 Runtime…");
    let dest = runners_dir(dirs).join("webview2/MicrosoftEdgeWebView2RuntimeInstallerX64.exe");
    if !dest.is_file() && curl_download(WEBVIEW2_X64_URL, &dest).is_err() {
        return;
    }
    // Edge WebView2 standalone installer is a 32-bit PE32 bootstrapper that needs an active
    // display session (Wayland or X11) AND clean Wine builtin DLL overrides so app-specific
    // 64-bit-only overrides (e.g. `ole32=native` or DXVK) never prevent it from running.
    let had_running = crate::any_wine_process_in_prefix(&wine_root);
    let mut wv_env: HashMap<String, String> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    wv_env.insert("WINEDLLOVERRIDES".to_owned(), "winemenubuilder.exe=d;mscoree=d;mshtml=d".to_owned());
    if !wv_env.contains_key("WAYLAND_DISPLAY")
        && !wv_env.contains_key("DISPLAY")
        && Path::new("/tmp/.X11-unix/X0").exists()
    {
        wv_env.insert("DISPLAY".to_owned(), ":0".to_owned());
    }
    let _ = Command::new("wine")
        .arg(&dest)
        .args(["/silent", "/install"])
        .env_clear()
        .envs(&wv_env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let headless = crate::headless_wine_env(&wv_env);
    // Shut down any lingering MicrosoftEdgeUpdate.exe /c background service left by the installer
    // without terminating any user app that was already active in the same prefix.
    if had_running {
        let _ = Command::new("wine")
            .args(["taskkill", "/F", "/IM", "MicrosoftEdgeUpdate.exe"])
            .env_clear()
            .envs(&headless)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    } else {
        let _ = Command::new("wineserver")
            .arg("-k")
            .env_clear()
            .envs(&headless)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if let Some(ver) = find_webview2_version(&wv_root) {
        // Promote first installed EdgeWebView2 tree into the shared cache so future apps symlink it instantly.
        if !shared_wv.exists()
            && !wv_root.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())
            && shared_wv.parent().is_some_and(|p| fs::create_dir_all(p).is_ok())
            && fs::rename(&wv_root, &shared_wv).is_ok()
        {
            let _ = std::os::unix::fs::symlink(&shared_wv, &wv_root);
        }
        sync_webview2_registry_if_needed(pfx, &ver, env);
    }
}

fn is_wine_builtin_dll(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return true;
    };
    bytes.windows(16).any(|w| w == b"Wine builtin DLL") || bytes.len() < 64
}

fn pe_machine_type(path: &Path) -> Option<u16> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes(bytes[0x3c..0x40].try_into().ok()?) as usize;
    if bytes.len() < pe_off + 6 || &bytes[pe_off..pe_off + 4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes(bytes[pe_off + 4..pe_off + 6].try_into().ok()?))
}

fn is_genuine_d3dcompiler_47(path: &Path, expected_machine: u16) -> bool {
    const MIN_GENUINE_BYTES: u64 = 1_500_000;
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() >= MIN_GENUINE_BYTES)
        && !is_wine_builtin_dll(path)
        && pe_machine_type(path) == Some(expected_machine)
}

fn find_genuine_d3dcompiler_47(wine_root: &Path, shim_dir: &Path, expected_machine: u16) -> Option<PathBuf> {
    let direct_candidates = [
        shim_dir.join(if expected_machine == 0x8664 { "d3dcompiler_47.dll" } else { "d3dcompiler_47_x86.dll" }),
        wine_root.join("drive_c/Program Files/Microsoft/EdgeWebView/d3dcompiler_47.dll"),
    ];
    for cand in direct_candidates {
        if is_genuine_d3dcompiler_47(&cand, expected_machine) {
            return Some(cand);
        }
    }
    // Check Microsoft Edge WebView2 version directories (`EdgeWebView/Application/<ver>/d3dcompiler_47.dll`).
    for base in [
        wine_root.join("drive_c/Program Files (x86)/Microsoft/EdgeWebView/Application"),
        wine_root.join("drive_c/Program Files/Microsoft/EdgeWebView/Application"),
    ] {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path().join("d3dcompiler_47.dll");
            if is_genuine_d3dcompiler_47(&p, expected_machine) {
                return Some(p);
            }
        }
    }
    None
}

/// Automatically promote a genuine Microsoft `d3dcompiler_47.dll` into `system32` (x64) and
/// `syswow64` (x86) whenever Wine's builtin stub is still present (`H174`).
pub(crate) fn promote_genuine_d3dcompiler_47(wine_root: &Path, shim_dir: &Path) {
    const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;

    for (subdir, machine) in
        [("drive_c/windows/system32", IMAGE_FILE_MACHINE_AMD64), ("drive_c/windows/syswow64", IMAGE_FILE_MACHINE_I386)]
    {
        let dir = wine_root.join(subdir);
        let dst = dir.join("d3dcompiler_47.dll");
        if is_genuine_d3dcompiler_47(&dst, machine) {
            continue;
        }
        if let Some(src) = find_genuine_d3dcompiler_47(wine_root, shim_dir, machine)
            && fs::create_dir_all(&dir).is_ok()
        {
            let _ = fs::remove_file(&dst);
            let _ = fs::copy(&src, &dst);
        }
    }
}

fn extract_vcredist_dlls_via_cabextract(installer: &Path, dest_dir: &Path) -> bool {
    if !binary_in_path("cabextract") || fs::create_dir_all(dest_dir).is_err() {
        return false;
    }
    // Keep CAB extraction strictly on disk alongside the cache rather than RAM-backed `/tmp` tmpfs (`H195`).
    let tmp = dest_dir.parent().unwrap_or(dest_dir).join(format!(".neodesk-vcr-tmp-{}", std::process::id()));
    let _ = paths::remove_tree(&tmp);
    let out_dir = tmp.join("out");
    if fs::create_dir_all(&out_dir).is_err() {
        return false;
    }
    let _ = Command::new("cabextract")
        .args(["-q", "-d"])
        .arg(&tmp)
        .arg(installer)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Ok(entries) = fs::read_dir(&tmp) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('a')) {
                let _ = Command::new("cabextract")
                    .args(["-q", "-d"])
                    .arg(&out_dir)
                    .arg(&p)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
    let mut copied = 0usize;
    if let Ok(entries) = fs::read_dir(&out_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let normalized = lower.trim_end_matches("_amd64").trim_end_matches("_x86");
            if Path::new(normalized).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
                && fs::copy(&p, dest_dir.join(normalized)).is_ok()
            {
                copied += 1;
            }
        }
    }
    let _ = paths::remove_tree(&tmp);
    copied > 0
}

const VCRUN2022_REGISTRY_PATCH: &str = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x64]\r\n\
\"Installed\"=dword:00000001\r\n\
\"Major\"=dword:0000000e\r\n\
\"Minor\"=dword:0000002c\r\n\
\"Bld\"=dword:0000898b\r\n\
\"Version\"=\"v14.44.35211.00\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x86]\r\n\
\"Installed\"=dword:00000001\r\n\
\"Major\"=dword:0000000e\r\n\
\"Minor\"=dword:0000002c\r\n\
\"Bld\"=dword:0000898b\r\n\
\"Version\"=\"v14.44.35211.00\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x64]\r\n\
\"Installed\"=dword:00000001\r\n\
\"Major\"=dword:0000000e\r\n\
\"Minor\"=dword:0000002c\r\n\
\"Bld\"=dword:0000898b\r\n\
\"Version\"=\"v14.44.35211.00\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x86]\r\n\
\"Installed\"=dword:00000001\r\n\
\"Major\"=dword:0000000e\r\n\
\"Minor\"=dword:0000002c\r\n\
\"Bld\"=dword:0000898b\r\n\
\"Version\"=\"v14.44.35211.00\"\r\n";

/// Standard Windows `.NET Framework 2.0/3.0/3.5/4.8` registry markers in both 64-bit and
/// `WOW6432Node` views so `InstallAware` / MSI prerequisites (e.g. Q-SYS Designer 9.10) recognize
/// the installed CLR instead of hanging on `dism.exe /FeatureName:NetFx3`.
const DOTNET_PREREQ_REGISTRY_PATCH: &str = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v2.0.50727]\r\n\
\"Install\"=dword:00000001\r\n\
\"SP\"=dword:00000002\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v3.0]\r\n\
\"Install\"=dword:00000001\r\n\
\"SP\"=dword:00000002\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v3.5]\r\n\
\"Install\"=dword:00000001\r\n\
\"SP\"=dword:00000001\r\n\
\"Version\"=\"3.5.30729.4926\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v4\\Full]\r\n\
\"Install\"=dword:00000001\r\n\
\"Release\"=dword:00080eb8\r\n\
\"Version\"=\"4.8.03761\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\NET Framework Setup\\NDP\\v2.0.50727]\r\n\
\"Install\"=dword:00000001\r\n\
\"SP\"=dword:00000002\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\NET Framework Setup\\NDP\\v3.0]\r\n\
\"Install\"=dword:00000001\r\n\
\"SP\"=dword:00000002\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\NET Framework Setup\\NDP\\v3.5]\r\n\
\"Install\"=dword:00000001\r\n\
\"SP\"=dword:00000001\r\n\
\"Version\"=\"3.5.30729.4926\"\r\n\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\NET Framework Setup\\NDP\\v4\\Full]\r\n\
\"Install\"=dword:00000001\r\n\
\"Release\"=dword:00080eb8\r\n\
\"Version\"=\"4.8.03761\"\r\n";

fn copy_all_dlls_in_dir(src_dir: &Path, dst_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(src_dir) else {
        return 0;
    };
    if fs::create_dir_all(dst_dir).is_err() {
        return 0;
    }
    let mut copied = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
            && let Some(name) = path.file_name()
        {
            let dst = dst_dir.join(name);
            if needs_copy(&path, &dst) {
                let _ = fs::remove_file(&dst);
                if fs::copy(&path, &dst).is_ok() {
                    copied += 1;
                }
            } else {
                copied += 1;
            }
        }
    }
    copied
}

fn ensure_vcredist_extracted_cache(dirs: &XdgDirs, url: &str, exe_name: &str, arch_tag: &str) -> Option<PathBuf> {
    let cache_dir = runners_dir(dirs).join("vcredist/extracted").join(arch_tag);
    if !is_wine_builtin_dll(&cache_dir.join("msvcp140.dll")) && cache_dir.join("mfc140u.dll").is_file() {
        return Some(cache_dir);
    }
    let installer = runners_dir(dirs).join("vcredist").join(exe_name);
    if !installer.is_file() && curl_download(url, &installer).is_err() {
        return None;
    }
    if extract_vcredist_dlls_via_cabextract(&installer, &cache_dir)
        && !is_wine_builtin_dll(&cache_dir.join("msvcp140.dll"))
    {
        return Some(cache_dir);
    }
    None
}

/// Universally stage genuine Microsoft VC++ 2015–2022 & MFC 140 DLLs (`vcruntime140`, `msvcp140`,
/// `mfc140u`, `mfc140`, `concrt140`, `vcomp140`, etc.) into `pfx` for both x64 and x86 so EVERY
/// Windows application and installer — known or unknown to recipes — runs out of the box without
/// `STATUS_DLL_NOT_FOUND` (`rc=53`) crashes (`H195`).
#[must_use]
pub fn stage_universal_vcredist(dirs: &XdgDirs, pfx: &Path, allow_download: bool) -> bool {
    let wine_pfx = wine_prefix_dir(pfx);
    let sys32 = wine_pfx.join("drive_c/windows/system32");
    let syswow64 = wine_pfx.join("drive_c/windows/syswow64");
    let x64_ready = !is_wine_builtin_dll(&sys32.join("msvcp140.dll")) && sys32.join("mfc140u.dll").is_file();
    let x86_ready = !is_wine_builtin_dll(&syswow64.join("msvcp140.dll")) && syswow64.join("mfc140u.dll").is_file();
    if x64_ready && x86_ready {
        return true;
    }
    let mut staged_all = true;
    for (url, exe_name, arch_tag, dst, ready) in [
        (VCREDIST_X64_URL, "vc_redist.x64.exe", "x64", &sys32, x64_ready),
        (VCREDIST_X86_URL, "vc_redist.x86.exe", "x86", &syswow64, x86_ready),
    ] {
        if ready {
            continue;
        }
        let cache_dir = runners_dir(dirs).join("vcredist/extracted").join(arch_tag);
        let src = if !is_wine_builtin_dll(&cache_dir.join("msvcp140.dll")) && cache_dir.join("mfc140u.dll").is_file() {
            Some(cache_dir)
        } else if allow_download {
            ensure_vcredist_extracted_cache(dirs, url, exe_name, arch_tag)
        } else {
            None
        };
        if let Some(src_dir) = src {
            let copied = copy_all_dlls_in_dir(&src_dir, dst);
            staged_all &= copied > 0 && !is_wine_builtin_dll(&dst.join("msvcp140.dll"));
        } else {
            staged_all = false;
        }
    }
    if staged_all && let Err(err) = fs::write(pfx.join(".vcrun2022-installed"), b"ok\n") {
        log_warn(&format!("could not write .vcrun2022-installed stamp: {err}"));
    }
    staged_all
}

fn install_vcrun2022_if_needed<S: std::hash::BuildHasher>(
    dirs: &XdgDirs,
    pfx: &Path,
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) {
    let wine_pfx = wine_prefix_dir(pfx);
    let sys32 = wine_pfx.join("drive_c/windows/system32");
    let syswow64 = wine_pfx.join("drive_c/windows/syswow64");
    let stamp = pfx.join(".vcrun2022-installed");
    // Re-check native Microsoft msvcp140.dll in both system32 and syswow64 so Wine version
    // upgrades (`wineboot -u`) can never silently leave Wine builtin stubs behind.
    let need_x64 = is_wine_builtin_dll(&sys32.join("msvcp140.dll")) || !sys32.join("mfc140u.dll").is_file();
    let need_x86 = is_wine_builtin_dll(&syswow64.join("msvcp140.dll")) || !syswow64.join("mfc140u.dll").is_file();
    if stamp.exists() && !need_x64 && !need_x86 {
        return;
    }
    progress("Preparing Microsoft Visual C++ Runtime…");
    let headless = crate::headless_wine_env(env);
    let mut ok = true;
    let mut fast_staged = false;
    for (url, name, arch_tag, dest_dir, needed) in [
        (VCREDIST_X64_URL, "vc_redist.x64.exe", "x64", &sys32, need_x64 || !stamp.exists()),
        (VCREDIST_X86_URL, "vc_redist.x86.exe", "x86", &syswow64, need_x86 || !stamp.exists()),
    ] {
        if !needed {
            continue;
        }
        // Fast path (`H146`): extract the signed Microsoft CAB DLLs once into a shared host cache
        // and stage them directly (~15 ms instead of ~35 s running two WiX/MSI setup bootstrappers).
        if let Some(cached) = ensure_vcredist_extracted_cache(dirs, url, name, arch_tag)
            && copy_all_dlls_in_dir(&cached, dest_dir) > 0
            && !is_wine_builtin_dll(&dest_dir.join("msvcp140.dll"))
        {
            fast_staged = true;
            continue;
        }
        let dest = runners_dir(dirs).join("vcredist").join(name);
        if !dest.is_file() && curl_download(url, &dest).is_err() {
            ok = false;
            continue;
        }
        let installed = Command::new("wine")
            .arg(&dest)
            .args(["/install", "/quiet", "/norestart"])
            .env_clear()
            .envs(&headless)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        crate::run_wineserver_wait(&headless);
        if !installed || is_wine_builtin_dll(&dest_dir.join("msvcp140.dll")) {
            ok &= extract_vcredist_dlls_via_cabextract(&dest, dest_dir);
        }
    }
    if fast_staged && binary_in_path("wine") {
        let vc_reg = pfx.join("vcrun2022.reg");
        if fs::write(&vc_reg, VCRUN2022_REGISTRY_PATCH).is_ok() {
            let had_running = crate::any_wine_process_in_prefix(&wine_pfx);
            let _ = Command::new("wine")
                .args(["regedit", "/s"])
                .arg(crate::unix_to_wine_path(&vc_reg.to_string_lossy()))
                .env_clear()
                .envs(&headless)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if !had_running {
                crate::run_wineserver_wait(&headless);
            }
        }
    }
    if ok
        && !is_wine_builtin_dll(&sys32.join("msvcp140.dll"))
        && !is_wine_builtin_dll(&syswow64.join("msvcp140.dll"))
        && let Err(err) = fs::write(&stamp, b"ok\n")
    {
        log_warn(&format!("could not write {}: {err}", stamp.display()));
    }
}

fn install_wineasio_if_needed<S: std::hash::BuildHasher>(
    pfx: &Path,
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) {
    let wine_pfx = wine_prefix_dir(pfx);
    let sys32 = wine_pfx.join("drive_c/windows/system32");
    let src_dll = Path::new("/usr/lib/wine/x86_64-windows/wineasio64.dll");
    let dst_dll = sys32.join("wineasio64.dll");
    let stamp = pfx.join(".wineasio-installed");
    if !src_dll.is_file() {
        return;
    }
    if stamp.exists() && dst_dll.is_file() {
        return;
    }
    progress("Configuring low-latency PipeWire ASIO audio driver…");
    if fs::create_dir_all(&sys32).is_err() || fs::copy(src_dll, &dst_dll).is_err() {
        return;
    }
    let headless = crate::headless_wine_env(env);
    let ok = Command::new("wine")
        .args(["regsvr32", "/s", "wineasio64.dll"])
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    crate::run_wineserver_wait(&headless);
    if ok && let Err(err) = fs::write(&stamp, b"ok\n") {
        log_warn(&format!("could not write {}: {err}", stamp.display()));
    }
}

/// Build a strictly headless environment for `winetricks -q <verb>` invocations.
///
/// Unlike [`crate::headless_wine_env`], this preserves `mscoree` and `mshtml` so `.NET Framework`
/// (`dotnet48`) and XML/COM installers (`msxml6`) execute normally instead of aborting with
/// disabled CLR/MSHTML shims, while still stripping all display variables and silencing
/// `winemenubuilder.exe`.
pub(crate) fn winetricks_wine_env<S: std::hash::BuildHasher>(
    env: &HashMap<String, String, S>,
) -> HashMap<String, String> {
    let mut wt_env: HashMap<String, String> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    wt_env.remove("DISPLAY");
    wt_env.remove("WAYLAND_DISPLAY");
    wt_env.remove("WAYLAND_SOCKET");
    wt_env.insert("WINEDLLOVERRIDES".to_owned(), "winemenubuilder.exe=d".to_owned());
    wt_env.insert("WINEDEBUG".to_owned(), "-all".to_owned());
    wt_env
}

fn verb_stamp_path(pfx: &Path, verb: &str) -> PathBuf {
    let clean: String = verb
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '_' })
        .collect();
    pfx.join(format!(".verb-{clean}.applied"))
}

/// Verify on-disk runtime artifacts for critical `winetricks` verbs (`msxml6`, `dotnet48`) so
/// previously half-installed prefixes self-heal automatically and benign non-zero installer exit
/// codes (such as `dotnet48` returning reboot-requested `194`/`3010`) still register completion.
fn verb_artifacts_present(pfx: &Path, verb: &str) -> Option<bool> {
    let wine_pfx = wine_prefix_dir(pfx);
    if verb.eq_ignore_ascii_case("msxml6") {
        let sys32 = wine_pfx.join("drive_c/windows/system32/msxml6.dll");
        let syswow64 = wine_pfx.join("drive_c/windows/syswow64/msxml6.dll");
        return Some(!is_wine_builtin_dll(&sys32) && !is_wine_builtin_dll(&syswow64));
    }
    if verb.eq_ignore_ascii_case("dotnet48") {
        let mscorlib = wine_pfx.join("drive_c/windows/Microsoft.NET/Framework/v4.0.30319/mscorlib.dll");
        return Some(fs::metadata(&mscorlib).is_ok_and(|m| m.len() >= 4_000_000));
    }
    None
}

fn verb_already_installed(pfx: &Path, verb: &str) -> bool {
    if let Some(present) = verb_artifacts_present(pfx, verb) {
        return present && (verb_stamp_path(pfx, verb).is_file() || pfx.join(".verbs-applied").is_file());
    }
    if verb_stamp_path(pfx, verb).is_file() {
        return true;
    }
    fs::read_to_string(pfx.join(".verbs-applied"))
        .is_ok_and(|s| s.lines().any(|line| line.trim().eq_ignore_ascii_case(verb)))
}

/// Restore NeoDesk's Windows 10/11 registry settings after `winetricks dotnet4*` switches the
/// prefix to `win7`, and seed `.NET 2.0/3.0/3.5/4.8` prerequisite registry markers.
fn restore_post_dotnet4_registry<S: std::hash::BuildHasher>(pfx: &Path, env: &HashMap<String, String, S>) {
    if !binary_in_path("wine") {
        return;
    }
    let headless = crate::headless_wine_env(env);
    if pfx.join("neodesk.reg").is_file() {
        apply_registry_patch(pfx, &headless);
        crate::run_wineserver_wait(&headless);
    }
    let ndp_reg = pfx.join("dotnet-prereqs.reg");
    if fs::write(&ndp_reg, DOTNET_PREREQ_REGISTRY_PATCH).is_ok() {
        let _ = Command::new("wine")
            .args(["regedit", "/s"])
            .arg(crate::unix_to_wine_path(&ndp_reg.to_string_lossy()))
            .env_clear()
            .envs(&headless)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        crate::run_wineserver_wait(&headless);
    }
}

/// Apply all required runtime components (`RuntimePlan.runtime_verbs`) to `pfx`:
/// - DirectX graphics (`dxvk`, `vkd3d`) are staged directly from cached official releases.
/// - Modern `.NET Desktop Runtime` (`dotnetdesktop6..10`), `vcrun2022`, and `wineasio` are
///   installed headlessly with zero user prompts.
/// - Classic `.NET Framework` (`dotnet48`) uses local system `wine-mono` automatically unless a
///   curated profile explicitly overrides `mscoree=native`.
/// - Any remaining specialized libraries are applied individually via headless `winetricks -q`
///   with `mscoree`/`mshtml` preserved, restoring `neodesk.reg` (Windows 10/11 version + DPI)
///   after `.NET 4.x` verbs that temporarily switch Wine to `win7`.
pub fn apply_runtime_components<S: std::hash::BuildHasher>(
    dirs: &XdgDirs,
    pfx: &Path,
    verbs: &[String],
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) {
    if verbs.is_empty() {
        return;
    }
    stage_graphics_dlls_if_needed(dirs, pfx, verbs, progress);

    for verb in verbs {
        if let Some(major) = parse_dotnet_desktop_major(verb) {
            install_dotnet_desktop_if_needed(dirs, pfx, major, progress);
        } else if verb.eq_ignore_ascii_case("jre") || verb.eq_ignore_ascii_case("java") {
            install_windows_jre_if_needed(dirs, pfx, env, progress);
        } else if verb.eq_ignore_ascii_case("vcrun2022") {
            install_vcrun2022_if_needed(dirs, pfx, env, progress);
        } else if verb.eq_ignore_ascii_case("webview2") {
            install_webview2_if_needed(dirs, pfx, env, progress);
        } else if verb.eq_ignore_ascii_case("wineasio") {
            install_wineasio_if_needed(pfx, env, progress);
        }
    }

    let has_system_fonts = Path::new("/usr/share/fonts/liberation").is_dir();
    let local_mono_covers_dotnet48 = neodesk_compat_core::prefix::has_local_wine_mono()
        && !env.get("WINEDLLOVERRIDES").is_some_and(|ov| ov.contains("mscoree=native"));
    let remaining: Vec<&str> = verbs
        .iter()
        .map(String::as_str)
        .filter(|v| {
            !(v.eq_ignore_ascii_case("dxvk")
                || v.eq_ignore_ascii_case("vkd3d")
                || v.eq_ignore_ascii_case("vkd3d-proton")
                || v.eq_ignore_ascii_case("vcrun2022")
                || v.eq_ignore_ascii_case("webview2")
                || v.eq_ignore_ascii_case("wineasio")
                || v.eq_ignore_ascii_case("jre")
                || v.eq_ignore_ascii_case("java")
                || parse_dotnet_desktop_major(v).is_some()
                || (local_mono_covers_dotnet48 && v.eq_ignore_ascii_case("dotnet48"))
                || (has_system_fonts && v.eq_ignore_ascii_case("corefonts")))
        })
        .collect();
    if remaining.is_empty() {
        return;
    }
    let pending: Vec<&str> = remaining.iter().copied().filter(|v| !verb_already_installed(pfx, v)).collect();
    if pending.is_empty() {
        return;
    }
    let Some(wt_bin) = ensure_winetricks_binary(dirs) else {
        return;
    };
    progress("Installing required Windows components…");
    let wt_env = winetricks_wine_env(env);
    let mut ran_dotnet4 = false;
    let mut all_ok = true;
    for verb in &pending {
        let status_ok = Command::new(&wt_bin)
            .args(["-q", verb])
            .env_clear()
            .envs(&wt_env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        crate::run_wineserver_wait(&wt_env);
        let done = match verb_artifacts_present(pfx, verb) {
            Some(present) => present,
            None => status_ok,
        };
        if done {
            if let Err(err) = fs::write(verb_stamp_path(pfx, verb), format!("{verb}\n")) {
                log_warn(&format!("could not write verb stamp for {verb}: {err}"));
            }
        } else {
            all_ok = false;
        }
        if verb.to_ascii_lowercase().starts_with("dotnet4") {
            ran_dotnet4 = true;
        }
    }
    if ran_dotnet4 {
        restore_post_dotnet4_registry(pfx, env);
    }
    if all_ok && let Err(err) = fs::write(pfx.join(".verbs-applied"), remaining.join("\n")) {
        log_warn(&format!("could not write .verbs-applied stamp: {err}"));
    }
}

/// Resolve and automatically provision the Windows app runner for `manifest`.
///
/// Never exposes internal compatibility-layer names in progress messages or errors.
///
/// # Errors
/// Returns a clear user-facing error only if neither native runtime nor automatic installation
/// can succeed.
pub fn ensure_windows_runtime(
    dirs: &XdgDirs,
    manifest: &AppManifest,
    progress: &mut dyn FnMut(&str),
) -> Result<ResolvedWindowsRunner, String> {
    if manifest.engine == WindowsEngine::GeProton {
        let umu = find_umu_binary(dirs).or_else(|| {
            progress("Preparing high-performance app engine…");
            provision_umu_launcher(dirs).ok()
        });
        let pinned_proton = manifest
            .runner_version
            .as_deref()
            .filter(|v| !v.is_empty())
            .and_then(|name| crate::runners::find_proton_dir_by_name(dirs, name));
        let proton = pinned_proton.or_else(|| find_ge_proton_dir(dirs)).or_else(|| {
            if umu.is_some() {
                progress("Downloading high-performance graphics runtime…");
                provision_ge_proton(dirs).ok()
            } else {
                None
            }
        });
        if let (Some(umu_bin), Some(proton_dir)) = (umu, proton) {
            let mut extra_env = HashMap::new();
            extra_env.insert("PROTONPATH".to_owned(), proton_dir.to_string_lossy().into_owned());
            if let Some(id) = &manifest.umu_id {
                extra_env.insert("GAMEID".to_owned(), id.clone());
            } else {
                extra_env.insert("GAMEID".to_owned(), "0".to_owned());
            }
            return Ok(ResolvedWindowsRunner { program: umu_bin, extra_env, is_umu: true });
        }
    }

    if !binary_in_path("wine") {
        progress("Installing NeoDesk Windows App Runtime…");
        // Always install `wine-neodesk` (with NeoDesk hardware/DComp/zero-dialog patches, `L2`).
        if let Err(err) =
            helper::ask(&["install-package", "wine-neodesk"], "install Windows app runtime", &helper::run_status)
        {
            log_warn(&format!("wine-neodesk helper install returned error: {err}"));
        }
    }
    if binary_in_path("wine") {
        return Ok(ResolvedWindowsRunner { program: "wine".to_owned(), extra_env: HashMap::new(), is_umu: false });
    }
    Err("Could not install the Windows app runtime automatically. Check your internet connection and try again."
        .to_owned())
}

/// Download and cache official Libretro joypad autoconfig profiles & slang shaders (once per user)
/// so plug-and-play controllers and CRT/LCD display filters work immediately out of the box.
/// Skips downloading whenever the system already provides those asset directories.
pub fn ensure_console_assets(dirs: &XdgDirs, progress: &mut dyn FnMut(&str)) {
    let sys_autoconfig = Path::new("/usr/share/libretro/autoconfig").is_dir();
    let autoconfig = managed_autoconfig_dir(dirs);
    if !sys_autoconfig && !autoconfig.join(".ready").exists() {
        progress("Setting up plug-and-play controller profiles…");
        let zip_path = dirs.cache_home.join(paths::APP_NAME).join("autoconfig.zip");
        if curl_download(LIBRETRO_AUTOCONFIG_ZIP, &zip_path).is_ok()
            && extract_zip(&zip_path, &autoconfig).is_ok()
            && let Err(err) = fs::write(autoconfig.join(".ready"), b"ok\n")
        {
            log_warn(&format!("could not write autoconfig .ready stamp: {err}"));
        }
        let _ = fs::remove_file(&zip_path);
    }

    let sys_shaders = Path::new("/usr/share/libretro/shaders/shaders_slang").is_dir();
    let shaders = managed_shaders_dir(dirs);
    if !sys_shaders && !shaders.join(".ready").exists() {
        progress("Setting up CRT & handheld display filters…");
        let zip_path = dirs.cache_home.join(paths::APP_NAME).join("shaders_slang.zip");
        if curl_download(LIBRETRO_SHADERS_ZIP, &zip_path).is_ok()
            && extract_zip(&zip_path, &shaders).is_ok()
            && let Err(err) = fs::write(shaders.join(".ready"), b"ok\n")
        {
            log_warn(&format!("could not write shaders .ready stamp: {err}"));
        }
        let _ = fs::remove_file(&zip_path);
    }
}

fn download_libretro_core(dirs: &XdgDirs, core_stem: &str) -> Result<PathBuf, String> {
    let cores_dir = managed_cores_dir(dirs);
    fs::create_dir_all(&cores_dir).map_err(|err| format!("create console core dir: {err}"))?;
    let expected_so = cores_dir.join(format!("{core_stem}.so"));
    if expected_so.is_file() {
        return Ok(expected_so);
    }
    let url = libretro_core_download_url(core_stem);
    let zip_path = cores_dir.join(format!("{core_stem}.so.zip"));
    curl_download(&url, &zip_path)?;
    extract_zip(&zip_path, &cores_dir)?;
    let _ = fs::remove_file(&zip_path);
    if expected_so.is_file() {
        let _ = fs::set_permissions(&expected_so, fs::Permissions::from_mode(0o755));
        return Ok(expected_so);
    }
    Err(format!("console core archive did not contain {core_stem}.so"))
}

fn ensure_flatpak_app(app_id: &str) -> Result<(), String> {
    if !binary_in_path("flatpak")
        && let Err(err) = helper::ask(&["install-package", "flatpak"], "install Flatpak", &helper::run_status)
    {
        return Err(format!("could not install Flatpak automatically: {err}"));
    }
    if !binary_in_path("flatpak") {
        return Err("Flatpak is not available on this system".to_owned());
    }
    let remote_status = Command::new("flatpak")
        .args(["remote-add", "--user", "--if-not-exists", "flathub", FLATHUB_REPO_URL])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("configure Flathub repository: {err}"))?;
    if !remote_status.success() {
        return Err("could not configure Flathub repository".to_owned());
    }
    let status = Command::new("flatpak")
        .args(["install", "--user", "-y", "--noninteractive", "flathub", app_id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("install console app: {err}"))?;
    if status.success() { Ok(()) } else { Err(format!("could not install {app_id} from Flathub")) }
}

fn provision_xenia_canary(dirs: &XdgDirs) -> Result<PathBuf, String> {
    let xenia_dir = runners_dir(dirs).join("xenia");
    let dest = xenia_dir.join("xenia_canary");
    if dest.is_file() {
        return Ok(dest);
    }
    let assets = fetch_github_release_assets(GITHUB_XENIA_LATEST)?;
    let asset = assets
        .iter()
        .find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.contains("linux") && (low.ends_with(".tar.xz") || low.ends_with(".tar_.xz") || low.ends_with(".tar.gz"))
        })
        .ok_or_else(|| "no Linux Xbox 360 runtime archive found upstream".to_owned())?;
    fs::create_dir_all(&xenia_dir).map_err(|err| format!("create xenia dir: {err}"))?;
    let archive = xenia_dir.join(&asset.name);
    curl_download(&asset.url, &archive)?;
    if let Err(err) = verify_github_asset_digest(&archive, asset) {
        let _ = fs::remove_file(&archive);
        return Err(err);
    }
    extract_tar(&archive, &xenia_dir)?;
    let _ = fs::remove_file(&archive);
    if let Some(found) = find_file_recursive(&xenia_dir, "xenia_canary", 6) {
        if found != dest {
            fs::copy(&found, &dest).map_err(|err| format!("install xenia_canary binary: {err}"))?;
        }
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))
            .map_err(|err| format!("chmod xenia_canary binary: {err}"))?;
        return Ok(dest);
    }
    Err("Xbox 360 runtime extraction produced no xenia_canary executable".to_owned())
}

fn provision_rpcs3_official(dirs: &XdgDirs) -> Result<PathBuf, String> {
    let rpcs3_dir = runners_dir(dirs).join("rpcs3");
    let dest = rpcs3_dir.join("rpcs3");
    if dest.is_file() {
        return Ok(dest);
    }
    let assets = fetch_github_release_assets(GITHUB_RPCS3_LATEST)?;
    let asset = assets
        .iter()
        .find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.contains("linux64") && low.ends_with(".appimage")
        })
        .ok_or_else(|| "no official Linux PlayStation 3 AppImage found upstream".to_owned())?;
    fs::create_dir_all(&rpcs3_dir).map_err(|err| format!("create rpcs3 dir: {err}"))?;
    let tmp = rpcs3_dir.join("rpcs3.AppImage.part");
    curl_download(&asset.url, &tmp)?;
    if let Err(err) = verify_github_asset_digest(&tmp, asset) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).map_err(|err| format!("chmod rpcs3: {err}"))?;
    fs::rename(&tmp, &dest).map_err(|err| format!("install rpcs3 AppImage: {err}"))?;
    Ok(dest)
}

fn pick_ps2_bios_filename(bios_dir: &Path) -> Option<String> {
    let mut bins: Vec<String> = fs::read_dir(bios_dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| Path::new(n).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bin")))
        .collect();
    bins.sort();
    // Prefer a standard 4 MiB SCPH BIOS (e.g. scph39001.bin) over auxiliary rom1.bin dumps.
    bins.iter()
        .find(|n| n.eq_ignore_ascii_case("scph39001.bin"))
        .or_else(|| bins.iter().find(|n| n.to_ascii_lowercase().starts_with("scph")))
        .or_else(|| bins.iter().find(|n| !n.eq_ignore_ascii_case("rom1.bin")))
        .or_else(|| bins.first())
        .cloned()
}

/// Ensure PCSX2 has a clean initial `PCSX2.ini` (skipping the interactive first-run setup wizard)
/// when BIOS files have already been imported into NeoDesk's firmware vault.
fn ensure_pcsx2_ready_config(dirs: &XdgDirs) {
    let roots = [dirs.config_home.join("PCSX2"), dirs.home.join(".var/app/net.pcsx2.PCSX2/config/PCSX2")];
    for root in roots {
        let bios_dir = root.join("bios");
        if !bios_dir.is_dir() {
            continue;
        }
        let ini_dir = root.join("inis");
        let ini_path = ini_dir.join("PCSX2.ini");
        if ini_path.is_file() {
            continue;
        }
        if fs::create_dir_all(&ini_dir).is_ok() {
            let bios_line = pick_ps2_bios_filename(&bios_dir)
                .map_or_else(String::new, |name| format!("\n[Filenames]\nBIOS = {name}\n"));
            let content = format!(
                "[UI]\nSettingsVersion = 1\nSetupWizardIncomplete = false\nConfirmShutdown = false\nStartFullscreen = false\n\n[Folders]\nBios = bios\n{bios_line}\n[EmuCore]\nEnableFastBoot = true\n"
            );
            let _ = fs::write(&ini_path, content);
        }
    }
}

/// Automatically install Sony's imported `PS3UPDAT.PUP` into RPCS3's `dev_flash` once so PS3 titles
/// launch on the very first click with zero manual setup menus.
fn ensure_rpcs3_firmware_installed(dirs: &XdgDirs, plan: &RomLaunchPlan, progress: &mut dyn FnMut(&str)) {
    let is_flatpak = plan.engine_kind == "rpcs3-flatpak";
    let cfg_root = if is_flatpak {
        dirs.home.join(".var/app/net.rpcs3.RPCS3/config/rpcs3")
    } else {
        dirs.config_home.join("rpcs3")
    };
    let cache_root =
        if is_flatpak { dirs.home.join(".var/app/net.rpcs3.RPCS3/cache/rpcs3") } else { dirs.cache_home.join("rpcs3") };

    // Disable RPCS3's first-run welcome dialog so PS3 games launch straight into gameplay.
    let gui_cfg = cfg_root.join("GuiConfigs/CurrentSettings.ini");
    if !gui_cfg.is_file()
        && let Some(parent) = gui_cfg.parent()
        && fs::create_dir_all(parent).is_ok()
    {
        let _ = fs::write(
            &gui_cfg,
            "[main_window]\ninfoBoxEnabledWelcome=false\nconfirmationBoxExitGame=false\n\n[Meta]\nshowWelcomeScreen=false\ncheckUpdateStart=false\ncurrentStylesheet=\"Darker Style by TheMitoSan\"\n",
        );
    }

    // Clear stale `RPCS3.buf` lockfile if no `rpcs3` process is currently running.
    let lock_buf = cache_root.join("RPCS3.buf");
    if lock_buf.is_file() {
        let running = Command::new("pgrep")
            .args(["-x", "rpcs3"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !running {
            let _ = fs::remove_file(&lock_buf);
        }
    }

    let vault_pup = rom::firmware_vault_dir(dirs).join("ps3/PS3UPDAT.PUP");
    if !vault_pup.is_file() {
        return;
    }
    let version_txt = cfg_root.join("dev_flash/vsh/etc/version.txt");
    if version_txt.is_file() {
        return;
    }
    progress("Installing PlayStation 3 System Software…");
    let mut cmd = if is_flatpak {
        let mut c = Command::new("flatpak");
        if std::env::var_os("FLATPAK_USER_DIR").is_none()
            && !dirs.data_home.join("flatpak/app").is_dir()
            && dirs.home.join(".local/share/flatpak/app").is_dir()
        {
            c.env("FLATPAK_USER_DIR", dirs.home.join(".local/share/flatpak"));
        }
        c.args(["run", "--nosocket=x11", "--nosocket=wayland"]);
        if let Some(parent) = vault_pup.parent() {
            c.arg(format!("--filesystem={}:ro", parent.display()));
        }
        c.args(["--env=QT_QPA_PLATFORM=offscreen", "net.rpcs3.RPCS3", "--headless", "--installfw"]).arg(&vault_pup);
        c
    } else {
        let mut c = Command::new("rpcs3");
        c.env("QT_QPA_PLATFORM", "offscreen").args(["--headless", "--installfw"]).arg(&vault_pup);
        c
    };
    let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    // Clean up any teardown lockfile before booting the game.
    let _ = fs::remove_file(&lock_buf);
}

/// Ensure a playable console runtime exists for `settings.system`, automatically installing
/// `retroarch` + official Libretro buildbot `.so` cores OR the official Arch/Flathub standalone
/// emulator on demand so every one of the 43 systems runs in 1 click!
///
/// # Errors
/// Returns a clear user-facing error only if all automatic provisioning routes fail (e.g. offline).
pub fn ensure_rom_runtime(
    dirs: &XdgDirs,
    settings: &RomSettings,
    progress: &mut dyn FnMut(&str),
) -> Result<RomLaunchPlan, String> {
    // Always sync NeoDesk's firmware vault (PS1 aliases, PS2/RPCS3/Ryujinx/Dolphin Sys) before launching!
    rom::sync_firmware_for_system(dirs, settings.system);
    if settings.system == ConsoleSystem::PlayStation2 {
        ensure_pcsx2_ready_config(dirs);
    }

    // Fast path: already installed locally -> zero network, launches in <1 ms!
    if let Ok(plan) = rom::resolve_rom_runtime(dirs, settings) {
        if plan.engine_kind == "retroarch" {
            ensure_console_assets(dirs, progress);
        } else if settings.system == ConsoleSystem::PlayStation3 {
            ensure_rpcs3_firmware_installed(dirs, &plan, progress);
        }
        return Ok(plan);
    }

    let spec = rom::system_spec(settings.system);

    // 0. Native Linux Xenia Canary for Xbox 360
    if settings.system == ConsoleSystem::Xbox360 {
        progress("Setting up Xbox 360 native runtime…");
        if provision_xenia_canary(dirs).is_ok()
            && let Ok(plan) = rom::resolve_rom_runtime(dirs, settings)
        {
            return Ok(plan);
        }
    }

    // 0a. Official upstream Linux AppImage for PlayStation 3 (avoids Flathub's "unofficial build" red warning popup)
    if settings.system == ConsoleSystem::PlayStation3 {
        progress("Setting up official PlayStation 3 runtime…");
        if provision_rpcs3_official(dirs).is_ok()
            && let Ok(plan) = rom::resolve_rom_runtime(dirs, settings)
        {
            ensure_rpcs3_firmware_installed(dirs, &plan, progress);
            return Ok(plan);
        }
    }

    // 0b. Prefer Flathub PCSX2 for PlayStation 2 before falling back to experimental libretro cores
    if settings.system == ConsoleSystem::PlayStation2
        && let Some(fp_id) = spec.flatpak_id
    {
        progress(&format!("Installing {} support…", spec.name));
        if ensure_flatpak_app(fp_id).is_ok() {
            rom::sync_firmware_for_system(dirs, settings.system);
            ensure_pcsx2_ready_config(dirs);
            if let Ok(plan) = rom::resolve_rom_runtime(dirs, settings) {
                return Ok(plan);
            }
        }
    }

    // 1. Libretro-backed systems (35+ classic, handheld, 3D, arcade & computer consoles):
    //    Ensure `retroarch` is installed, download the exact `.so` core directly from buildbot,
    //    and ensure plug-and-play controller profiles & CRT/LCD shaders are cached.
    if !spec.libretro_cores.is_empty() {
        if !binary_in_path("retroarch") {
            progress(&format!("Installing NeoDesk Console Engine for {}…", spec.name));
            let _ = helper::ask(&["install-package", "retroarch"], "install console engine", &helper::run_status);
        }
        if binary_in_path("retroarch") {
            progress(&format!("Setting up {} support…", spec.name));
            for core_stem in spec.libretro_cores {
                if download_libretro_core(dirs, core_stem).is_ok() {
                    ensure_console_assets(dirs, progress);
                    if let Ok(plan) = rom::resolve_rom_runtime(dirs, settings) {
                        return Ok(plan);
                    }
                }
            }
        }
    }

    // 2. Official Arch standalone emulator package (Dolphin, PPSSPP, mGBA, MAME, ScummVM, DOSBox, DeSmuME)
    if let Some(pkg) = official_arch_emulator_pkg(settings.system) {
        progress(&format!("Setting up {} support…", spec.name));
        if helper::ask(&["install-package", pkg], "install console emulator", &helper::run_status).is_ok()
            && let Ok(plan) = rom::resolve_rom_runtime(dirs, settings)
        {
            return Ok(plan);
        }
    }

    // 3. Flathub Flatpak standalone emulator (PCSX2, RPCS3, Cemu, Azahar, DuckStation, melonDS, xemu, Ryujinx)
    if let Some(fp_id) = spec.flatpak_id {
        progress(&format!("Installing {} support…", spec.name));
        if ensure_flatpak_app(fp_id).is_ok() {
            rom::sync_firmware_for_system(dirs, settings.system);
            if let Ok(plan) = rom::resolve_rom_runtime(dirs, settings) {
                if settings.system == ConsoleSystem::PlayStation3 {
                    ensure_rpcs3_firmware_installed(dirs, &plan, progress);
                }
                return Ok(plan);
            }
        }
    }

    Err(format!("Could not set up {} support automatically. Check your internet connection and try again.", spec.name))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn test_dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.to_path_buf(),
            config_home: root.join("config"),
            data_home: root.join("data"),
            state_home: root.join("state"),
            cache_home: root.join("cache"),
            runtime_dir: Some(root.join("run")),
        }
    }

    #[test]
    fn builds_valid_libretro_buildbot_url_and_managed_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let url = libretro_core_download_url("mupen64plus_next_libretro");
        assert!(url.starts_with("https://buildbot.libretro.com/nightly/linux/"));
        assert!(url.ends_with("/latest/mupen64plus_next_libretro.so.zip"));
        assert!(managed_cores_dir(&dirs).ends_with("neodesk/compat/cores"));
        assert!(runners_dir(&dirs).ends_with("neodesk/compat/runners"));
    }

    #[test]
    fn stages_cached_dxvk_and_vkd3d_dlls_into_prefix_system_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let pfx = tmp.path().join("pfx");
        fs::create_dir_all(pfx.join("drive_c/windows/system32")).expect("sys32");
        fs::create_dir_all(pfx.join("drive_c/windows/syswow64")).expect("syswow64");

        let dxvk_cache = dxvk_dir(&dirs).join("dxvk-2.5");
        fs::create_dir_all(dxvk_cache.join("x64")).expect("x64");
        fs::create_dir_all(dxvk_cache.join("x32")).expect("x32");
        fs::write(dxvk_cache.join("x64/d3d11.dll"), b"dxvk64").expect("write d3d11");
        fs::write(dxvk_cache.join("x32/d3d11.dll"), b"dxvk32").expect("write d3d11 32");

        let vkd3d_cache = vkd3d_dir(&dirs).join("vkd3d-proton-2.14");
        fs::create_dir_all(vkd3d_cache.join("x64")).expect("x64");
        fs::create_dir_all(vkd3d_cache.join("x86")).expect("x86");
        fs::write(vkd3d_cache.join("x64/d3d12.dll"), b"vkd3d64").expect("write d3d12");
        fs::write(vkd3d_cache.join("x86/d3d12.dll"), b"vkd3d32").expect("write d3d12 32");

        let mut messages = Vec::new();
        let empty_system = tmp.path().join("no-system-wine");
        stage_graphics_dlls_with_system_root(
            &dirs,
            &pfx,
            &["dxvk".to_owned(), "vkd3d".to_owned()],
            &empty_system,
            &mut |msg| {
                messages.push(msg.to_owned());
            },
        );
        assert_eq!(fs::read(pfx.join("drive_c/windows/system32/d3d11.dll")).expect("sys32 d3d11"), b"dxvk64");
        assert_eq!(fs::read(pfx.join("drive_c/windows/syswow64/d3d11.dll")).expect("syswow64 d3d11"), b"dxvk32");
        assert_eq!(fs::read(pfx.join("drive_c/windows/system32/d3d12.dll")).expect("sys32 d3d12"), b"vkd3d64");
        assert_eq!(fs::read(pfx.join("drive_c/windows/syswow64/d3d12.dll")).expect("syswow64 d3d12"), b"vkd3d32");
        assert!(pfx.join(".dxvk-staged").is_file());
        assert!(pfx.join(".vkd3d-staged").is_file());

        // Bundled OS-native patched DXVK / VKD3D / Intel QSV / AMD AMF take priority and upgrade
        // older user-cached prefixes seamlessly without requiring internet access.
        let bundled = tmp.path().join("system-wine");
        fs::create_dir_all(bundled.join("dxvk/x86_64-windows")).expect("b dxvk64");
        fs::create_dir_all(bundled.join("dxvk/i386-windows")).expect("b dxvk32");
        fs::create_dir_all(bundled.join("vkd3d-proton/x86_64-windows")).expect("b vkd3d64");
        fs::create_dir_all(bundled.join("neutron/x86_64-unix")).expect("b neutron");
        fs::write(bundled.join("dxvk/x86_64-windows/dxgi.dll"), b"patched-dxgi").expect("b dxgi");
        fs::write(bundled.join("dxvk/i386-windows/dxgi.dll"), b"patched-dxgi32").expect("b dxgi32");
        fs::write(bundled.join("vkd3d-proton/x86_64-windows/d3d12.dll"), b"patched-vkd3d").expect("b d3d12");
        fs::write(bundled.join("neutron/x86_64-unix/libmfx64-gen.dll"), b"intel-vpl").expect("b qsv");
        fs::write(bundled.join("neutron/x86_64-unix/amfrt64.dll"), b"amd-amf").expect("b amf");
        stage_graphics_dlls_with_system_root(
            &dirs,
            &pfx,
            &["dxvk".to_owned(), "vkd3d".to_owned()],
            &bundled,
            &mut |msg| messages.push(msg.to_owned()),
        );
        assert_eq!(fs::read(pfx.join("drive_c/windows/system32/dxgi.dll")).expect("b sys32 dxgi"), b"patched-dxgi");
        assert_eq!(
            fs::read(pfx.join("drive_c/windows/syswow64/dxgi.dll")).expect("b syswow64 dxgi"),
            b"patched-dxgi32"
        );
        assert_eq!(fs::read(pfx.join("drive_c/windows/system32/d3d12.dll")).expect("b sys32 d3d12"), b"patched-vkd3d");
        assert_eq!(
            fs::read(
                pfx.join("drive_c/windows/system32/DriverStore/FileRepository/iigd_dch.inf_amd64/libmfx64-gen.dll")
            )
            .expect("b qsv"),
            b"intel-vpl"
        );
        assert_eq!(fs::read(pfx.join("drive_c/windows/system32/amfrt64.dll")).expect("b amf"), b"amd-amf");
        for m in &messages {
            let lower = m.to_ascii_lowercase();
            assert!(!lower.contains("dxvk") && !lower.contains("vkd3d") && !lower.contains("wine"));
        }
    }

    #[test]
    fn finds_managed_ge_proton_newest_version() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let p9 = runners_dir(&dirs).join("ge-proton/GE-Proton9-20");
        let p10 = runners_dir(&dirs).join("ge-proton/GE-Proton9-25");
        fs::create_dir_all(&p9).expect("p9");
        fs::create_dir_all(&p10).expect("p10");
        fs::write(p9.join("proton"), b"#!/bin/sh\n").expect("p9 bin");
        fs::write(p10.join("proton"), b"#!/bin/sh\n").expect("p10 bin");
        assert_eq!(find_ge_proton_dir(&dirs), Some(p10));
    }

    #[test]
    fn needs_copy_detects_newer_mtime_with_identical_pe_size() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("src.dll");
        let dst = tmp.path().join("dst.dll");
        fs::write(&dst, b"aaaa").expect("write dst");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&src, b"bbbb").expect("write src");
        assert!(needs_copy(&src, &dst), "same-size newer shim DLL must overwrite stale prefix copy");
        fs::copy(&src, &dst).expect("copy");
        assert!(!needs_copy(&src, &dst), "up-to-date identical copy must not re-copy");
    }

    #[test]
    fn shims_staging_stamp_skips_unchanged_and_re_stages_when_shim_updates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shims = tmp.path().join("shims");
        let wine_lib = tmp.path().join("wine");
        let pfx = tmp.path().join("app");
        fs::create_dir_all(&shims).expect("shims");
        fs::create_dir_all(&wine_lib).expect("wine");
        fs::create_dir_all(pfx.join("pfx/drive_c/windows/system32")).expect("sys32");
        fs::write(shims.join("neodesk_compat_shim.dll"), b"v1-shim-bytes").expect("v1");

        stage_universal_shims_and_fonts_with_roots(&pfx, &shims, &wine_lib);
        assert_eq!(
            fs::read(pfx.join("pfx/drive_c/windows/system32/neodesk_compat_shim.dll")).expect("read v1"),
            b"v1-shim-bytes"
        );
        assert!(pfx.join("pfx/.shims-fonts-staged").is_file());

        // Upgrading a shim DLL (even with a newer mtime and different size) invalidates the stamp.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(shims.join("neodesk_compat_shim.dll"), b"v2-upgraded-shim").expect("v2");
        stage_universal_shims_and_fonts_with_roots(&pfx, &shims, &wine_lib);
        assert_eq!(
            fs::read(pfx.join("pfx/drive_c/windows/system32/neodesk_compat_shim.dll")).expect("read v2"),
            b"v2-upgraded-shim"
        );
    }

    #[test]
    fn cached_vcredist_copy_stages_signed_dlls_fast_and_ignores_non_dlls() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("vcredist-x64");
        let dst = tmp.path().join("system32");
        fs::create_dir_all(&src).expect("src");
        let fake_native = vec![0x4d_u8; 128];
        fs::write(src.join("msvcp140.dll"), &fake_native).expect("msvcp140");
        fs::write(src.join("vcruntime140.dll"), &fake_native).expect("vcruntime140");
        fs::write(src.join("readme.txt"), b"ignore").expect("txt");

        assert_eq!(copy_all_dlls_in_dir(&src, &dst), 2);
        assert!(!is_wine_builtin_dll(&dst.join("msvcp140.dll")));
        assert!(!dst.join("readme.txt").exists());
        assert!(VCRUN2022_REGISTRY_PATCH.contains("VC\\Runtimes\\x64"));
        assert!(VCRUN2022_REGISTRY_PATCH.contains("\"Version\"=\"v14.44.35211.00\""));
        assert!(VCRUN2022_REGISTRY_PATCH.contains("WOW6432Node\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x86"));
        assert!(JAVASOFT_REGISTRY_PATCH.contains("JavaSoft\\Java Runtime Environment\\1.8"));
        assert!(JAVASOFT_REGISTRY_PATCH.contains("JavaSoft\\JRE\\21"));
        let wv_reg = render_webview2_registry_patch("159.0.4402.55");
        assert!(wv_reg.contains("WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"));
        assert!(wv_reg.contains("SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"));
        assert!(wv_reg.contains("\"pv\"=\"159.0.4402.55\""));
    }

    #[test]
    fn bundled_dll_fingerprint_changes_when_dll_updates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        fs::write(dir.join("dxgi.dll"), b"dxgi-v1").expect("dxgi v1");
        fs::write(dir.join("d3d11.dll"), b"d3d11-v1").expect("d3d11 v1");
        let fp1 = bundled_dll_fingerprint(dir, &["dxgi.dll", "d3d11.dll"]);
        assert!(fp1.starts_with("bundled-neodesk:dxgi.dll=7:"));
        assert!(fp1.contains(":d3d11.dll=8:"));

        fs::write(dir.join("dxgi.dll"), b"dxgi-v2-upgraded").expect("dxgi v2");
        let fp2 = bundled_dll_fingerprint(dir, &["dxgi.dll", "d3d11.dll"]);
        assert_ne!(fp1, fp2, "upgraded bundled DXVK DLL must invalidate prefix stamp");
    }

    #[test]
    fn winetricks_env_stays_headless_without_disabling_mscoree_or_mshtml() {
        let mut base = HashMap::new();
        base.insert("DISPLAY".to_owned(), ":0".to_owned());
        base.insert("WAYLAND_DISPLAY".to_owned(), "wayland-1".to_owned());
        base.insert("WAYLAND_SOCKET".to_owned(), "5".to_owned());
        base.insert("WINEPREFIX".to_owned(), "/tmp/pfx".to_owned());
        base.insert("WINEDLLOVERRIDES".to_owned(), "mscoree=d;mshtml=d".to_owned());

        let wt = winetricks_wine_env(&base);
        assert!(!wt.contains_key("DISPLAY"));
        assert!(!wt.contains_key("WAYLAND_DISPLAY"));
        assert!(!wt.contains_key("WAYLAND_SOCKET"));
        assert_eq!(wt.get("WINEPREFIX").map(String::as_str), Some("/tmp/pfx"));
        assert_eq!(wt.get("WINEDEBUG").map(String::as_str), Some("-all"));
        let overrides = wt.get("WINEDLLOVERRIDES").map_or("", String::as_str);
        assert!(overrides.contains("winemenubuilder.exe=d"));
        assert!(!overrides.contains("mscoree"), "dotnet48 requires mscoree enabled during winetricks");
        assert!(!overrides.contains("mshtml"), "msxml/dotnet installers must not disable mshtml");
    }

    #[test]
    fn verb_artifacts_detect_real_msxml6_and_dotnet48_and_reject_wine_builtins() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pfx = tmp.path();
        let sys32 = pfx.join("pfx/drive_c/windows/system32");
        let syswow64 = pfx.join("pfx/drive_c/windows/syswow64");
        let net4 = pfx.join("pfx/drive_c/windows/Microsoft.NET/Framework/v4.0.30319");
        fs::create_dir_all(&sys32).expect("sys32");
        fs::create_dir_all(&syswow64).expect("syswow64");
        fs::create_dir_all(&net4).expect("net4");

        // Wine builtin stubs must NOT satisfy msxml6 even if a stale .verbs-applied stamp exists.
        fs::write(pfx.join(".verbs-applied"), b"dotnet48\nmsxml6\n").expect("stale stamp");
        fs::write(sys32.join("msxml6.dll"), b"MZ...Wine builtin DLL...padding...").expect("builtin 64");
        fs::write(syswow64.join("msxml6.dll"), b"MZ...Wine builtin DLL...padding...").expect("builtin 32");
        assert_eq!(verb_artifacts_present(pfx, "msxml6"), Some(false));
        assert!(!verb_already_installed(pfx, "msxml6"));
        assert_eq!(verb_artifacts_present(pfx, "dotnet48"), Some(false));
        assert!(!verb_already_installed(pfx, "dotnet48"));

        // Native Microsoft msxml6 DLLs in both system32 & syswow64 satisfy msxml6.
        let native_dll = vec![0x4d_u8; 256];
        fs::write(sys32.join("msxml6.dll"), &native_dll).expect("native 64");
        fs::write(syswow64.join("msxml6.dll"), &native_dll).expect("native 32");
        assert_eq!(verb_artifacts_present(pfx, "msxml6"), Some(true));
        assert!(verb_already_installed(pfx, "msxml6"));

        // Real .NET 4.8 mscorlib.dll (>= 4 MB) satisfies dotnet48.
        let mscorlib = fs::File::create(net4.join("mscorlib.dll")).expect("mscorlib");
        mscorlib.set_len(5_600_000).expect("set len");
        assert_eq!(verb_artifacts_present(pfx, "dotnet48"), Some(true));
        assert!(verb_already_installed(pfx, "dotnet48"));
    }

    #[test]
    fn ge_proton_discovery_sorts_numerically_and_skips_broken_11_18() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("config"),
            data_home: tmp.path().join("data"),
            state_home: tmp.path().join("state"),
            cache_home: tmp.path().join("cache"),
            runtime_dir: None,
        };
        let proton_root = runners_dir(&dirs).join("ge-proton");
        for ver in ["GE-Proton11-9", "GE-Proton11-18", "GE-Proton11-17"] {
            let d = proton_root.join(ver);
            fs::create_dir_all(&d).expect("mkdir");
            fs::write(d.join("proton"), b"#!/bin/sh\n").expect("proton");
        }
        // Broken 11-18 must be skipped, and 11-17 must sort above 11-9 numerically.
        let picked = find_ge_proton_dir(&dirs).expect("picked proton");
        assert_eq!(picked.file_name().and_then(|n| n.to_str()), Some("GE-Proton11-17"));

        let d19 = proton_root.join("GE-Proton11-19");
        fs::create_dir_all(&d19).expect("mkdir 19");
        fs::write(d19.join("proton"), b"#!/bin/sh\n").expect("proton 19");
        let picked2 = find_ge_proton_dir(&dirs).expect("picked 19");
        assert_eq!(picked2.file_name().and_then(|n| n.to_str()), Some("GE-Proton11-19"));
    }

    #[test]
    fn vkd3d_staging_invalidates_stamp_when_bundled_d3d12core_upgrades() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("config"),
            data_home: tmp.path().join("data"),
            state_home: tmp.path().join("state"),
            cache_home: tmp.path().join("cache"),
            runtime_dir: None,
        };
        let wine_lib = tmp.path().join("wine");
        let vkd64 = wine_lib.join("vkd3d-proton/x86_64-windows");
        let pfx = tmp.path().join("app");
        fs::create_dir_all(&vkd64).expect("vkd64");
        fs::create_dir_all(pfx.join("pfx/drive_c/windows/system32")).expect("sys32");
        fs::write(vkd64.join("d3d12.dll"), b"d3d12-v1").expect("d3d12");
        fs::write(vkd64.join("d3d12core.dll"), b"d3d12core-v1").expect("d3d12core");

        let verbs = vec!["vkd3d".to_owned()];
        stage_graphics_dlls_with_system_root(&dirs, &pfx, &verbs, &wine_lib, &mut |_| {});
        assert_eq!(fs::read(pfx.join("pfx/drive_c/windows/system32/d3d12core.dll")).expect("v1"), b"d3d12core-v1");

        // Upgrading bundled d3d12core.dll (e.g. DirectML FL_1_0_CORE fix in wine-neodesk 11.10.269)
        // must automatically re-stage into existing user prefixes.
        fs::write(vkd64.join("d3d12core.dll"), b"d3d12core-v2-directml-fl10core").expect("v2");
        stage_graphics_dlls_with_system_root(&dirs, &pfx, &verbs, &wine_lib, &mut |_| {});
        assert_eq!(
            fs::read(pfx.join("pfx/drive_c/windows/system32/d3d12core.dll")).expect("v2"),
            b"d3d12core-v2-directml-fl10core"
        );
    }

    #[test]
    fn checksum_helpers_verify_sha256_and_parse_dotnet_sha512_manifests() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sample = tmp.path().join("payload.bin");
        fs::write(&sample, b"neodesk-integrity-check").expect("write");
        let out = Command::new("sha256sum").arg(&sample).output().expect("sha256sum");
        let digest = String::from_utf8_lossy(&out.stdout).split_whitespace().next().expect("hex").to_owned();
        assert!(verify_sha256_hex(&sample, &digest).is_ok());
        assert!(verify_sha256_hex(&sample, &"0".repeat(64)).is_err());
        assert!(verify_sha256_hex(&sample, "not-a-hash").is_err());

        let fake_sha512 = "a".repeat(128);
        let manifest = format!("{fake_sha512}  dotnet-runtime-8.0.34-win-x64.zip\n");
        assert_eq!(parse_checksum_for_filename(&manifest, "dotnet-runtime-8.0.34-win-x64.zip"), Some(fake_sha512));
        assert_eq!(parse_checksum_for_filename(&manifest, "other.zip"), None);
    }

    /// A font file with nothing but the maker's mark, `more` bytes longer than needed.
    pub(crate) fn fake_font(vendor: [u8; 4], more: usize) -> Vec<u8> {
        let mut font = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        font.extend(*b"OS/2\0\0\0\0\0\0\0\x1c\0\0\0\x60");
        font.extend([0; 58]);
        font.extend(vendor);
        font.extend(vec![0; more]);
        font
    }

    #[test]
    fn only_real_font_files_count_as_installed_wherever_they_are() {
        let root = tempfile::tempdir().expect("tempdir");
        let (fonts, app, linux) = ("drive_c/windows/Fonts", "drive_c/App/Fonts", "linux/fonts");
        for folder in [fonts, app, linux, "dosdevices"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        std::os::unix::fs::symlink("../drive_c", root.path().join("dosdevices/c:")).unwrap();
        std::os::unix::fs::symlink("../linux", root.path().join("dosdevices/z:")).unwrap();
        for (file, vendor) in [
            (format!("{fonts}/real.ttf"), *b"MONO"),
            (format!("{fonts}/arial.ttf"), *b"NEOD"),
            (format!("{app}/Custom.ttf"), *b"MONO"),
            (format!("{app}/wine.ttf"), *b"Wine"),
            (format!("{linux}/arial.ttf"), *b"MONO"),
        ] {
            fs::write(root.path().join(file), fake_font(vendor, 50)).unwrap();
        }
        fs::write(root.path().join(app).join("empty.ttf"), "").unwrap();
        for (file, own) in [
            ("REAL.TTF", true),
            ("arial.ttf", false),
            ("gone.ttf", false),
            ("C:\\App\\Fonts\\custom.ttf", true),
            ("c:/app/fonts/custom.ttf", true),
            ("C:\\App\\Fonts\\wine.ttf", false),
            ("C:\\App\\Fonts\\empty.ttf", false),
            ("C:\\App\\Fonts", false),
            ("Z:\\fonts\\arial.ttf", true),
            ("Q:\\fonts\\arial.ttf", false),
            ("", false),
        ] {
            assert_eq!(is_own_font_file(root.path(), file), own, "{file}");
        }
    }

    #[test]
    fn app_fonts_get_their_windows_file_names_and_never_replace_a_real_font() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let [package, emoji, shared, fonts] =
            ["package", "emoji", ".app-fonts", "Fonts"].map(|name| tmp.path().join(name));
        fs::create_dir_all(&package).unwrap();
        fs::create_dir_all(&emoji).unwrap();
        fs::create_dir_all(&fonts).unwrap();
        for file in [
            "NeoDeskSans.ttf",
            "NeoDeskSansBold.ttf",
            "NeoDeskUI.ttf",
            "NeoDeskSerif.ttf",
            "NeoDeskPaperMath.ttf",
            "tahoma.ttf",
        ] {
            fs::write(package.join(file), fake_font(*b"NEOD", 100)).unwrap();
        }
        fs::write(emoji.join("NeoDeskUIEmoji.ttf"), fake_font(*b"NEOD", 100)).unwrap();
        let package_folders = [package.as_path(), emoji.as_path()];
        let stage =
            || name_app_fonts(&package_folders, &shared).and_then(|_in_use| stage_app_fonts(&shared, &fonts)).unwrap();
        // What an app set up by an older NeoDesk has: Wine's fonts, copies under NeoDesk's names, and the user's own fonts.
        fs::write(fonts.join("times.ttf"), fake_font(*b"1ASC", 50)).unwrap();
        fs::write(fonts.join("msyh.ttf"), fake_font(*b"WQYF", 50)).unwrap();
        fs::write(fonts.join("tahoma.ttf"), fake_font(*b"Wine", 50)).unwrap();
        fs::write(fonts.join("NeoDeskSans.ttf"), fake_font(*b"1ASC", 50)).unwrap();
        fs::write(fonts.join("ARIAL.TTF"), fake_font(*b"MONO", 50)).unwrap();
        fs::write(fonts.join("other.ttf"), fake_font(*b"MS  ", 50)).unwrap();

        purge_former_fonts(&fonts);
        stage();

        let mut names: Vec<String> =
            fs::read_dir(&fonts).unwrap().flatten().map(|entry| entry.file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(
            names,
            [
                "ARIAL.TTF",
                "NeoDeskPaperMath.ttf",
                "arialbd.ttf",
                "other.ttf",
                "segoeui.ttf",
                "seguiemj.ttf",
                "tahoma.ttf",
                "times.ttf"
            ]
        );
        assert_eq!(font_vendor(&fonts.join("ARIAL.TTF")), Some(*b"MONO"), "the user's Arial stays");
        for file in ["arialbd.ttf", "segoeui.ttf", "tahoma.ttf", "times.ttf"] {
            assert_eq!(font_vendor(&fonts.join(file)), Some(*b"NEOD"), "{file}");
        }

        // A new version of the package comes through, a real font that was installed meanwhile stays.
        fs::write(package.join("NeoDeskUI.ttf"), fake_font(*b"NEOD", 200)).unwrap();
        fs::write(package.join("NeoDeskSerif.ttf"), fake_font(*b"NEOD", 200)).unwrap();
        fs::write(fonts.join("times.ttf"), fake_font(*b"MONO", 50)).unwrap();
        stage();
        assert_eq!(fs::metadata(fonts.join("segoeui.ttf")).unwrap().len(), fake_font(*b"NEOD", 200).len() as u64);
        assert_eq!(font_vendor(&fonts.join("times.ttf")), Some(*b"MONO"));
        assert_eq!(font_vendor(&tmp.path().join("none.ttf")), None);

        // Fonts of the package that are gone don't stay in the folder for all apps.
        fs::remove_file(package.join("NeoDeskPaperMath.ttf")).unwrap();
        drop(name_app_fonts(&package_folders, &shared).unwrap());
        assert!(!shared.join("NeoDeskPaperMath.ttf").exists() && shared.join("segoeui.ttf").is_file());

        // From Wine's folder comes only what is missing.
        fs::write(fonts.join("symbol.ttf"), fake_font(*b"MONO", 50)).unwrap();
        fs::write(fonts.join("marlett.ttf"), fake_font(*b"Wine", 50)).unwrap();
        for (name, wanted) in [
            ("symbol.ttf", false),
            ("marlett.ttf", true),
            ("NeoDeskEmoji.ttf", true),
            ("NeoDeskSans.ttf", false),
            ("times.ttf", false),
            ("msyh.ttf", false),
            ("tahoma.ttf", false),
            ("tahomabd.ttf", true),
        ] {
            assert_eq!(wants_wines_font(name, &fonts.join(name)), wanted, "{name}");
        }
    }
}
