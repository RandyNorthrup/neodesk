// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Direct-on-Linux macOS application installer, updater, launcher, and uninstaller (`#185`).
//!
//! Supports double-click installation of `.dmg`, `.pkg`, `.zip` (containing a `.app` bundle),
//! and `.app` bundles with zero translation-layer branding (Rule R8):
//! - Runs Darling's background server in its own user systemd unit (`neodesk-macos-runtime.service`)
//!   so closing one macOS app never terminates sibling macOS apps (`#185` point 2).
//! - Strips Linux toolkit environment variables (`QT_QPA_PLATFORM`, `GDK_BACKEND`, `GTK_*`, etc.)
//!   so Qt/GTK/Electron macOS apps never try to load Linux plugins (`#185` point 1).
//! - Automatically restarts Steam when it exits with code `42` after applying its self-update.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use neodesk_compat_core::macos::{
    InstalledMacApp, MacAppInfo, MacPackageKind, app_slug, clean_macos_env, desktop_entry_filename,
    extract_bundle_icon_png, inspect_app_bundle, render_desktop_entry, should_relaunch_on_exit,
};
use neodesk_core::paths::XdgDirs;

const DARLING_BIN: &str = "/usr/bin/darling";
const MACOS_RUNTIME_UNIT: &str = "neodesk-macos-runtime.service";

/// Full Linux path to an installed `.app` bundle inside the user's macOS prefix.
#[must_use]
pub fn host_bundle_path(dirs: &XdgDirs, app: &InstalledMacApp) -> PathBuf {
    macos_applications_dir(dirs).join(&app.bundle_dir_name)
}

/// Guest path to the executable inside the prefix (`/Applications/<App>.app/Contents/MacOS/<Exec>`).
#[must_use]
pub fn guest_executable_path(app: &InstalledMacApp) -> String {
    format!("/Applications/{}/Contents/MacOS/{}", app.bundle_dir_name, app.executable)
}

struct TempStageDir(PathBuf);

impl Drop for TempStageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Root directory for NeoDesk's macOS application prefix (`DPREFIX`).
#[must_use]
pub fn macos_prefix_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("neodesk/compat/macos/prefix")
}

/// Installed macOS `/Applications` folder inside the user prefix.
#[must_use]
pub fn macos_applications_dir(dirs: &XdgDirs) -> PathBuf {
    macos_prefix_dir(dirs).join("Applications")
}

fn macos_manifests_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("neodesk/compat/macos/apps")
}

fn macos_icons_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("neodesk/compat/macos/icons")
}

fn epoch_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Return true if a `.zip` file contains at least one macOS `.app/Contents/Info.plist` bundle.
///
/// Ordinary `.zip` archives without a macOS `.app` bundle return `false` so File Explorer continues
/// opening them as regular archives.
#[must_use]
pub fn zip_contains_macos_app(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(out) = Command::new("/usr/bin/bsdtar").arg("-tf").arg(path).output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let listing = String::from_utf8_lossy(&out.stdout);
    listing.lines().any(|line| {
        let trimmed = line.trim().trim_start_matches("./");
        !trimmed.starts_with("__MACOSX/")
            && trimmed.ends_with(".app/Contents/Info.plist")
            && !trimmed.contains(".app/Contents/Resources/")
            && !trimmed.contains(".app/Contents/Frameworks/")
    })
}

/// Ensure the persistent macOS application runtime service is running in its own systemd scope
/// so closing the first app never stops sibling apps (`#185` point 2).
///
/// # Errors
/// Returns a clean user-facing error (zero translation-layer jargon) if the runtime is unavailable.
pub fn ensure_macos_runtime_ready(dirs: &XdgDirs) -> Result<(), String> {
    if !Path::new(DARLING_BIN).is_file() {
        return Err("macOS application support is not installed on this computer.".to_owned());
    }
    let prefix = macos_prefix_dir(dirs);
    fs::create_dir_all(&prefix).map_err(|e| format!("Failed to prepare application storage: {e}"))?;

    // Prefer the dedicated systemd user service so the background server has its own cgroup
    // independent of whichever macOS application opened first.
    if let Ok(status) =
        Command::new("/usr/bin/systemctl").args(["--user", "is-active", "--quiet", MACOS_RUNTIME_UNIT]).status()
        && status.success()
    {
        return Ok(());
    }
    if let Ok(status) = Command::new("/usr/bin/systemctl")
        .args(["--user", "start", MACOS_RUNTIME_UNIT])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        && status.success()
    {
        return Ok(());
    }

    // Fallback for non-systemd test environments: start the runtime via an isolated sanitized command.
    let mut cmd = Command::new(DARLING_BIN);
    cmd.env_clear();
    for (k, v) in clean_macos_env(std::env::vars()) {
        cmd.env(k, v);
    }
    cmd.env("DPREFIX", &prefix);
    cmd.args(["shell", "/usr/bin/true"]);
    let out = cmd.output().map_err(|e| format!("Failed to initialize macOS application support: {e}"))?;
    if !out.status.success() {
        return Err("Could not start macOS application support on this computer.".to_owned());
    }
    Ok(())
}

/// Extract `.app` bundles from a `.app` directory, `.dmg`, `.pkg`, or `.zip` into `stage`.
fn collect_app_bundles_from_source(source: &Path, stage: &Path) -> Result<Vec<PathBuf>, String> {
    let kind = MacPackageKind::from_path(source)
        .ok_or_else(|| format!("Unsupported macOS application package: {}", source.display()))?;

    match kind {
        MacPackageKind::AppBundle => {
            if !source.is_dir() || !source.join("Contents/Info.plist").is_file() {
                return Err(format!("{} is not a valid macOS application bundle.", source.display()));
            }
            Ok(vec![source.to_path_buf()])
        }
        MacPackageKind::Zip => {
            let out_dir = stage.join("zip");
            fs::create_dir_all(&out_dir).map_err(|e| format!("create staging directory: {e}"))?;
            extract_with_bsdtar(source, &out_dir)?;
            let found = find_top_level_app_bundles(&out_dir, 3);
            if found.is_empty() {
                return Err("No macOS application was found inside this archive.".to_owned());
            }
            Ok(found)
        }
        MacPackageKind::Dmg => {
            let out_dir = stage.join("dmg");
            fs::create_dir_all(&out_dir).map_err(|e| format!("create staging directory: {e}"))?;
            extract_dmg(source, &out_dir)?;
            let found = find_top_level_app_bundles(&out_dir, 4);
            if found.is_empty() {
                return Err("No macOS application was found inside this disk image.".to_owned());
            }
            Ok(found)
        }
        MacPackageKind::Pkg => {
            let xar_dir = stage.join("pkg-xar");
            let payload_root = stage.join("pkg-payload");
            fs::create_dir_all(&xar_dir).map_err(|e| format!("create staging directory: {e}"))?;
            fs::create_dir_all(&payload_root).map_err(|e| format!("create staging directory: {e}"))?;
            extract_with_bsdtar(source, &xar_dir)?;
            extract_pkg_payloads(&xar_dir, &payload_root)?;
            let found = find_top_level_app_bundles(&payload_root, 4);
            if found.is_empty() {
                return Err("No macOS application was found inside this installer package.".to_owned());
            }
            Ok(found)
        }
    }
}

fn extract_with_bsdtar(archive: &Path, dest: &Path) -> Result<(), String> {
    let status = Command::new("/usr/bin/bsdtar")
        .args(["-xf"])
        .arg(archive)
        .args(["--no-same-owner", "-C"])
        .arg(dest)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .map_err(|e| format!("Failed to unpack archive: {e}"))?;
    if !status.success() {
        return Err(format!("Failed to unpack {} cleanly.", archive.display()));
    }
    Ok(())
}

/// Ensure the bundle's main executable has user execute permission after archive/DMG extraction
/// and strip any unexpected setuid/setgid bits from copied Mach-O binaries.
fn normalize_bundle_executable_mode(bundle_dir: &Path, executable: &str) {
    use std::os::unix::fs::PermissionsExt;
    let exec_path = bundle_dir.join("Contents/MacOS").join(executable);
    if let Ok(meta) = fs::metadata(&exec_path) {
        let mode = (meta.permissions().mode() & !0o6000) | 0o700;
        let _ = fs::set_permissions(&exec_path, fs::Permissions::from_mode(mode));
    }
}

fn extract_dmg_via_darling_hdiutil(dmg: &Path, dest: &Path) -> bool {
    if !Path::new(DARLING_BIN).is_file() {
        return false;
    }
    let Ok(dmg_abs) = fs::canonicalize(dmg) else {
        return false;
    };
    let Ok(dest_abs) = fs::canonicalize(dest) else {
        return false;
    };
    let guest_dmg = format!("/Volumes/SystemRoot{}", dmg_abs.display());
    let guest_dest = format!("/Volumes/SystemRoot{}", dest_abs.display());
    // Attach, copy preserving real HFS+/APFS symlinks, and detach inside a single Darling mount
    // namespace invocation (`hdiutil` mounts are private to Darling's container namespace).
    let script = r#"
set -e
MNT="/tmp/nd-dmg-$$"
mkdir -p "$MNT"
trap 'rm -rf "$MNT"' EXIT
/usr/bin/hdiutil attach "$1" -mountpoint "$MNT" -nobrowse -readonly >/dev/null
trap '/usr/bin/hdiutil detach "$MNT" -force >/dev/null 2>&1 || true; rm -rf "$MNT"' EXIT
FOUND=0
for app in "$MNT"/*.app "$MNT"/*/*.app; do
    if [ -d "$app" ] && [ -f "$app/Contents/Info.plist" ]; then
        /bin/cp -a "$app" "$2/"
        FOUND=1
    fi
done
[ "$FOUND" -eq 1 ]
"#;
    let mut cmd = Command::new(DARLING_BIN);
    cmd.env_clear();
    for (k, v) in clean_macos_env(std::env::vars()) {
        cmd.env(k, v);
    }
    cmd.args(["shell", "/bin/sh", "-c", script, "nd-dmg-extract", &guest_dmg, &guest_dest])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.status().is_ok_and(|s| s.success()) && !find_top_level_app_bundles(dest, 3).is_empty()
}

fn extract_dmg(dmg: &Path, dest: &Path) -> Result<(), String> {
    // Prefer Darling's native `hdiutil attach` + `cp -a` so HFS+/APFS relative symlinks inside
    // `.app/Contents/Frameworks` (e.g. Audacity 4 QML plugins, LibreOffice `urelibs`) are preserved
    // as real symlinks rather than extracted as plain text files by `7z`.
    if extract_dmg_via_darling_hdiutil(dmg, dest) {
        return Ok(());
    }
    // Fallback to `7z` (handles UDIF HFS+/APFS/zlib/bzip2/xz/lzfse images when Darling is unavailable).
    for bin in ["/usr/bin/7z", "/usr/bin/7zz"] {
        if Path::new(bin).is_file() {
            let out_flag = format!("-o{}", dest.display());
            if let Ok(status) = Command::new(bin)
                .args(["x", "-y", &out_flag])
                .arg(dmg)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                && status.success()
                && !find_top_level_app_bundles(dest, 4).is_empty()
            {
                return Ok(());
            }
            // Some UDIF DMGs unpack to a nested `.hfs`/`.img` partition file — unpack that second layer too.
            if let Ok(entries) = fs::read_dir(dest) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                    if p.is_file() && matches!(ext.as_str(), "hfs" | "hfsx" | "img" | "apfs") {
                        let sub = dest.join("partition");
                        let _ = fs::create_dir_all(&sub);
                        let sub_flag = format!("-o{}", sub.display());
                        let _ = Command::new(bin)
                            .args(["x", "-y", &sub_flag])
                            .arg(&p)
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                }
                if !find_top_level_app_bundles(dest, 4).is_empty() {
                    return Ok(());
                }
            }
        }
    }
    extract_with_bsdtar(dmg, dest)
}

fn extract_pkg_payloads(xar_dir: &Path, payload_root: &Path) -> Result<(), String> {
    let mut payloads = Vec::new();
    collect_files_named(xar_dir, "Payload", 4, &mut payloads);
    if payloads.is_empty() {
        return Err("Installer package did not contain an application payload.".to_owned());
    }
    for (idx, payload) in payloads.iter().enumerate() {
        let sub = payload_root.join(format!("part-{idx}"));
        fs::create_dir_all(&sub).map_err(|e| format!("create payload dir: {e}"))?;
        let _ = extract_with_bsdtar(payload, &sub);
    }
    Ok(())
}

fn collect_files_named(dir: &Path, target_name: &str, max_depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && entry.file_name().to_str() == Some(target_name) {
            out.push(path);
        } else if max_depth > 0 && path.is_dir() {
            collect_files_named(&path, target_name, max_depth - 1, out);
        }
    }
}

fn find_top_level_app_bundles(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    collect_app_bundles_rec(root, max_depth, &mut found);
    found.sort();
    found
}

fn collect_app_bundles_rec(dir: &Path, max_depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "__MACOSX" || name_str.starts_with("._") {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() || path.is_symlink() {
            continue;
        }
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) && path.join("Contents/Info.plist").is_file()
        {
            // Do not descend into an `.app` bundle (avoids picking up embedded helper `.app`s).
            out.push(path);
            continue;
        }
        if max_depth > 0 {
            collect_app_bundles_rec(&path, max_depth - 1, out);
        }
    }
}

fn copy_bundle_preserving_links(src: &Path, dst: &Path) -> Result<(), String> {
    let status = Command::new("/usr/bin/cp")
        .args(["-a", "--"])
        .arg(src)
        .arg(dst)
        .status()
        .map_err(|e| format!("Failed to copy application bundle: {e}"))?;
    if !status.success() {
        return Err(format!("Failed to install application bundle to {}.", dst.display()));
    }
    Ok(())
}

/// Install or update a macOS application from `.dmg`, `.pkg`, `.zip`, or `.app` cleanly without
/// deleting existing user data on updates.
///
/// # Errors
/// Returns a user-facing error (zero translation-layer jargon) if extraction, inspection,
/// architecture validation, or installation fails.
pub fn install_macos_package_only(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<InstalledMacApp, String> {
    let tmp_root = dirs.cache_home.join(format!("neodesk/compat/macos-stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    fs::create_dir_all(&tmp_root).map_err(|e| format!("Failed to prepare temporary directory: {e}"))?;
    let stage = TempStageDir(tmp_root);

    on_status("Inspecting application package…");
    let bundles = collect_app_bundles_from_source(package_path, &stage.0)?;
    let src_bundle = &bundles[0];
    let info = inspect_app_bundle(src_bundle)?;

    if let Some(reason) = info.incompatibility_reason(std::env::consts::ARCH) {
        return Err(reason);
    }

    install_inspected_bundle(dirs, &info, src_bundle, on_status)
}

fn install_inspected_bundle(
    dirs: &XdgDirs,
    info: &MacAppInfo,
    src_bundle: &Path,
    on_status: &dyn Fn(&str),
) -> Result<InstalledMacApp, String> {
    on_status(&format!("Installing {}…", info.app_name));

    let apps_root = macos_applications_dir(dirs);
    fs::create_dir_all(&apps_root).map_err(|e| format!("Failed to create Applications folder: {e}"))?;

    let bundle_dir_name = src_bundle
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.to_ascii_lowercase().ends_with(".app"))
        .map_or_else(|| format!("{}.app", info.app_name), str::to_owned);

    let dest_bundle = apps_root.join(&bundle_dir_name);
    let stage_bundle = apps_root.join(format!(".{bundle_dir_name}.staging"));
    let backup_bundle = apps_root.join(format!(".{bundle_dir_name}.backup"));
    let _ = fs::remove_dir_all(&stage_bundle);
    let _ = fs::remove_dir_all(&backup_bundle);

    copy_bundle_preserving_links(src_bundle, &stage_bundle)?;
    normalize_bundle_executable_mode(&stage_bundle, &info.executable);

    let had_existing = dest_bundle.exists();
    if had_existing {
        fs::rename(&dest_bundle, &backup_bundle).map_err(|e| format!("Failed to update existing app: {e}"))?;
    }
    if let Err(err) = fs::rename(&stage_bundle, &dest_bundle) {
        let _ = fs::remove_dir_all(&stage_bundle);
        if had_existing {
            let _ = fs::rename(&backup_bundle, &dest_bundle);
        }
        return Err(format!("Failed to activate updated app: {err}"));
    }
    if had_existing {
        let _ = fs::remove_dir_all(&backup_bundle);
    }

    // Extract icon PNG (best resolution from `.icns` or PNG resource).
    let slug = app_slug(&info.bundle_id);
    let icons_dir = macos_icons_dir(dirs);
    let _ = fs::create_dir_all(&icons_dir);
    let icon_path = extract_bundle_icon_png(&dest_bundle, info.icon_name.as_deref()).and_then(|png| {
        let dest = icons_dir.join(format!("{slug}.png"));
        fs::write(&dest, png).ok().map(|()| dest)
    });

    // Write zero-jargon `.desktop` entry.
    let desktop_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&desktop_dir).map_err(|e| format!("Failed to create applications directory: {e}"))?;
    let desktop_entry = desktop_dir.join(desktop_entry_filename(&info.bundle_id));
    let desktop_body = render_desktop_entry(info, icon_path.as_deref());
    fs::write(&desktop_entry, desktop_body).map_err(|e| format!("Failed to write application launcher: {e}"))?;
    let _ = Command::new("/usr/bin/update-desktop-database").arg("-q").arg(&desktop_dir).status();

    let record = InstalledMacApp {
        bundle_id: info.bundle_id.clone(),
        app_name: info.app_name.clone(),
        bundle_dir_name,
        executable: info.executable.clone(),
        version: info.version.clone(),
        icon_path,
        desktop_entry,
        installed_epoch: epoch_now(),
    };

    let manifests_dir = macos_manifests_dir(dirs);
    fs::create_dir_all(&manifests_dir).map_err(|e| format!("Failed to create app registry: {e}"))?;
    let manifest_path = manifests_dir.join(format!("{slug}.toml"));
    record.save_to_file(&manifest_path)?;

    Ok(record)
}

/// List all installed macOS applications sorted alphabetically by display name.
#[must_use]
pub fn list_installed_macos_apps(dirs: &XdgDirs) -> Vec<InstalledMacApp> {
    let manifests_dir = macos_manifests_dir(dirs);
    let Ok(entries) = fs::read_dir(&manifests_dir) else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        if let Ok(rec) = InstalledMacApp::load_from_file(&path)
            && host_bundle_path(dirs, &rec).is_dir()
        {
            apps.push(rec);
        }
    }
    apps.sort_by_key(|a| a.app_name.to_ascii_lowercase());
    apps
}

/// Find an installed macOS application by bundle ID, slug, or display name (case-insensitive).
#[must_use]
pub fn find_installed_macos_app(dirs: &XdgDirs, query: &str) -> Option<InstalledMacApp> {
    let q = query.trim();
    let q_slug = app_slug(q);
    list_installed_macos_apps(dirs).into_iter().find(|app| {
        app.bundle_id.eq_ignore_ascii_case(q)
            || app_slug(&app.bundle_id) == q_slug
            || app.app_name.eq_ignore_ascii_case(q)
    })
}

/// Translate a Linux file path or URI for passing into a macOS application.
#[must_use]
pub fn translate_open_arg(arg: &str) -> String {
    if let Some(rest) = arg.strip_prefix("file://") {
        return format!("/Volumes/SystemRoot{rest}");
    }
    if arg.contains("://") {
        return arg.to_owned();
    }
    let p = Path::new(arg);
    if p.is_absolute() {
        format!("/Volumes/SystemRoot{arg}")
    } else if let Ok(canon) = fs::canonicalize(p) {
        format!("/Volumes/SystemRoot{}", canon.display())
    } else {
        arg.to_owned()
    }
}

/// Launch an installed macOS application with a sanitized environment and Steam exit-42 auto-relaunch.
///
/// # Errors
/// Returns a clean user-facing error if the application is not installed or fails to launch.
pub fn launch_macos_app(dirs: &XdgDirs, query: &str, open_args: &[String]) -> Result<(), String> {
    let app =
        find_installed_macos_app(dirs, query).ok_or_else(|| format!("Application '{query}' is not installed."))?;
    let host_bundle = host_bundle_path(dirs, &app);
    if let Ok(info) = inspect_app_bundle(&host_bundle)
        && let Some(reason) = info.incompatibility_reason(std::env::consts::ARCH)
    {
        return Err(reason);
    }

    ensure_macos_runtime_ready(dirs)?;

    let prefix = macos_prefix_dir(dirs);
    let guest_exec = guest_executable_path(&app);
    let translated_args: Vec<String> = open_args.iter().map(|a| translate_open_arg(a)).collect();
    let clean_env = clean_macos_env(std::env::vars());

    let mut relaunches = 0u32;
    loop {
        let mut cmd = Command::new(DARLING_BIN);
        cmd.env_clear();
        for (k, v) in &clean_env {
            cmd.env(k, v);
        }
        cmd.env("DPREFIX", &prefix);
        cmd.arg("shell").arg(&guest_exec).args(&translated_args);

        let status = cmd.status().map_err(|e| format!("Failed to open {}: {e}", app.app_name))?;
        let code = status.code().unwrap_or(0);
        if should_relaunch_on_exit(&app.bundle_id, code, relaunches) {
            relaunches += 1;
            continue;
        }
        if !status.success() {
            return Err(format!("{} closed unexpectedly (code {code}).", app.app_name));
        }
        return Ok(());
    }
}

/// Uninstall a macOS application completely (removing its `.app` bundle, `.desktop` launcher,
/// extracted icon, and registry entry while leaving user documents untouched).
///
/// # Errors
/// Returns an error if the application is not installed.
pub fn uninstall_macos_app(dirs: &XdgDirs, query: &str) -> Result<InstalledMacApp, String> {
    let app =
        find_installed_macos_app(dirs, query).ok_or_else(|| format!("Application '{query}' is not installed."))?;
    let bundle_path = host_bundle_path(dirs, &app);
    if bundle_path.exists() {
        let _ = fs::remove_dir_all(&bundle_path);
    }
    if app.desktop_entry.is_file() {
        let _ = fs::remove_file(&app.desktop_entry);
    }
    if let Some(icon) = &app.icon_path
        && icon.is_file()
    {
        let _ = fs::remove_file(icon);
    }
    let manifest_path = macos_manifests_dir(dirs).join(format!("{}.toml", app_slug(&app.bundle_id)));
    if manifest_path.is_file() {
        let _ = fs::remove_file(&manifest_path);
    }
    let _ =
        Command::new("/usr/bin/update-desktop-database").arg("-q").arg(dirs.data_home.join("applications")).status();
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_app(root: &Path, name: &str, bundle_id: &str, version: &str) -> PathBuf {
        let app = root.join(format!("{name}.app"));
        fs::create_dir_all(app.join("Contents/MacOS")).expect("mkdir macos");
        fs::create_dir_all(app.join("Contents/Resources")).expect("mkdir res");

        // Thin x86_64 Mach-O header (`MH_CIGAM_64` + `CPU_TYPE_X86_64`).
        let mut macho = Vec::new();
        macho.extend_from_slice(&0xcffa_edfe_u32.to_be_bytes());
        macho.extend_from_slice(&0x0100_0007_u32.to_le_bytes());
        macho.extend_from_slice(&[0u8; 24]);
        fs::write(app.join("Contents/MacOS").join(name), &macho).expect("write macho");

        // Minimal valid `.icns` wrapping a PNG header chunk (`ic08`).
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(b"fake-png-body");
        let mut icns = Vec::new();
        icns.extend_from_slice(b"icns");
        icns.extend_from_slice(&u32::try_from(16 + png.len()).expect("u32").to_be_bytes());
        icns.extend_from_slice(b"ic08");
        icns.extend_from_slice(&u32::try_from(8 + png.len()).expect("u32").to_be_bytes());
        icns.extend_from_slice(&png);
        fs::write(app.join("Contents/Resources/AppIcon.icns"), &icns).expect("write icns");

        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>{bundle_id}</string>
  <key>CFBundleDisplayName</key><string>{name}</string>
  <key>CFBundleExecutable</key><string>{name}</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict>
</plist>"#
        );
        fs::write(app.join("Contents/Info.plist"), plist).expect("write plist");
        app
    }

    #[test]
    fn install_update_list_and_uninstall_macos_app_preserves_user_data_and_hides_internals() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };

        // Install v1 from `.zip` archive containing `.app` bundle.
        let src_v1 = tmp.path().join("src-v1");
        let app_v1 = make_synthetic_app(&src_v1, "DemoEditor", "org.example.demoeditor", "1.0.0");
        let zip_v1 = tmp.path().join("DemoEditor-1.0.0.zip");
        let status = Command::new("/usr/bin/bsdtar")
            .args(["--format", "zip", "-cf"])
            .arg(&zip_v1)
            .args(["-C"])
            .arg(&src_v1)
            .arg(app_v1.file_name().expect("file_name"))
            .status()
            .expect("create zip");
        assert!(status.success());
        assert!(zip_contains_macos_app(&zip_v1));

        let rec_v1 = install_macos_package_only(&dirs, &zip_v1, &|_| {}).expect("install v1");
        assert_eq!(rec_v1.version.as_deref(), Some("1.0.0"));
        assert!(rec_v1.desktop_entry.is_file());
        assert!(rec_v1.icon_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(host_bundle_path(&dirs, &rec_v1).join("Contents/Info.plist").is_file());
        {
            use std::os::unix::fs::PermissionsExt;
            let exec_mode = fs::metadata(host_bundle_path(&dirs, &rec_v1).join("Contents/MacOS/DemoEditor"))
                .expect("stat")
                .permissions()
                .mode();
            assert_ne!(exec_mode & 0o100, 0, "installed macOS executable must be executable");
            assert_eq!(exec_mode & 0o6000, 0, "installed macOS executable must not have suid/sgid");
        }

        // Verify zero translation-layer jargon in desktop launcher.
        let desktop_text = fs::read_to_string(&rec_v1.desktop_entry).expect("read desktop");
        assert!(!desktop_text.to_ascii_lowercase().contains("darling"));
        assert!(desktop_text.contains("Name=DemoEditor\n"));
        assert!(desktop_text.contains("Categories=Development;\n"));

        // Simulate user application data inside prefix ~/Library/Application Support.
        let user_data = macos_prefix_dir(&dirs).join("Users/user/Library/Application Support/DemoEditor/prefs.json");
        fs::create_dir_all(user_data.parent().expect("parent")).expect("mkdir user data");
        fs::write(&user_data, r#"{"theme":"dark"}"#).expect("write user data");

        // Update to v2 directly from `.app` bundle; user data MUST survive intact.
        let src_v2 = tmp.path().join("src-v2");
        let app_v2 = make_synthetic_app(&src_v2, "DemoEditor", "org.example.demoeditor", "2.0.0");
        let rec_v2 = install_macos_package_only(&dirs, &app_v2, &|_| {}).expect("install v2");
        assert_eq!(rec_v2.version.as_deref(), Some("2.0.0"));
        assert_eq!(fs::read_to_string(&user_data).expect("user data survived"), r#"{"theme":"dark"}"#);

        // List & lookup.
        let listed = list_installed_macos_apps(&dirs);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].bundle_id, "org.example.demoeditor");

        // Uninstall removes app bundle, launcher, icon, and registry entry.
        uninstall_macos_app(&dirs, "org.example.demoeditor").expect("uninstall");
        assert_eq!(list_installed_macos_apps(&dirs), Vec::<InstalledMacApp>::new());
        assert!(!rec_v2.desktop_entry.exists());
        assert!(!host_bundle_path(&dirs, &rec_v2).exists());
        assert!(user_data.is_file(), "uninstall must not delete user documents/preferences");
    }

    #[test]
    fn translate_open_arg_maps_linux_paths_and_preserves_urls() {
        assert_eq!(translate_open_arg("/home/alice/notes.md"), "/Volumes/SystemRoot/home/alice/notes.md");
        assert_eq!(translate_open_arg("file:///tmp/photo.png"), "/Volumes/SystemRoot/tmp/photo.png");
        assert_eq!(translate_open_arg("https://neodesk.org"), "https://neodesk.org");
        assert_eq!(translate_open_arg("obsidian://open?vault=work"), "obsidian://open?vault=work");
    }
}
