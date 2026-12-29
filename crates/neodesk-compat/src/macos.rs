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
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use neodesk_compat_core::macos::{
    InstalledMacApp, MacAppInfo, MacPackageKind, app_slug, clean_macos_env, desktop_entry_filename,
    extract_bundle_icon_png, find_missing_macos_libraries, format_macos_unexpected_exit, inspect_app_bundle,
    is_normal_macos_exit, missing_libraries_incompatibility_reason, render_desktop_entry, should_relaunch_on_exit,
};
use neodesk_core::compositor::{self, Window as CompositorWindow};
use neodesk_core::paths::XdgDirs;
use neodesk_core::restrictions::{AccountRestrictions, AppRestrictionMode};
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, Uid};

const DARLING_BIN: &str = "/usr/bin/darling";
const DARLING_ROOTFS_DIR: &str = "/usr/libexec/darling";
const DARLING_DYLD_PATH: &str = "/usr/libexec/darling/usr/lib/dyld";
const DARLING_RUNTIME_VERSION_FILE: &str = "/usr/libexec/darling/.neodesk-runtime-version";
const PREFIX_RUNTIME_VERSION_FILE: &str = ".neodesk-runtime-version";
const MACOS_RUNTIME_UNIT: &str = "neodesk-macos-runtime.service";

/// Full Linux path to an installed `.app` bundle inside the user's macOS prefix (host backing path).
#[must_use]
pub fn host_bundle_path(dirs: &XdgDirs, app: &InstalledMacApp) -> PathBuf {
    macos_applications_dir(dirs).join(&app.bundle_dir_name)
}

/// Live overlay-aware path to an installed `.app` bundle: resolves through the running runtime
/// server's mounted overlay view (`/proc/<pid>/root/<prefix>/Applications/...`) whenever active
/// so updates, uninstalls, and reinstalls stay coherent with the mounted overlayfs (`#185`).
#[must_use]
pub fn host_bundle_io_path(dirs: &XdgDirs, app: &InstalledMacApp) -> PathBuf {
    macos_applications_io_dir(dirs).join(&app.bundle_dir_name)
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

/// Installed macOS `/Applications` folder inside the user prefix (host backing path).
#[must_use]
pub fn macos_applications_dir(dirs: &XdgDirs) -> PathBuf {
    macos_prefix_dir(dirs).join("Applications")
}

/// Overlay-aware `/Applications` folder for reading/writing bundles while the runtime is active.
#[must_use]
pub fn macos_applications_io_dir(dirs: &XdgDirs) -> PathBuf {
    prefix_io_root(&macos_prefix_dir(dirs)).join("Applications")
}

fn collect_prefix_variants(prefix: &Path) -> Vec<String> {
    let mut variants = vec![prefix.to_string_lossy().into_owned()];
    if let Ok(canon) = fs::canonicalize(prefix) {
        let s = canon.to_string_lossy().into_owned();
        if !variants.contains(&s) {
            variants.push(s);
        }
    }
    variants
}

/// Locate the live `darlingserver` PID currently serving `prefix` for the current user, if any.
fn find_darlingserver_pid_for_prefix(prefix: &Path) -> Option<u32> {
    let owner_uid = Uid::current().as_raw();
    let prefix_variants = collect_prefix_variants(prefix);
    let entries = fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let proc_dir = entry.path();
        let Ok(meta) = fs::metadata(&proc_dir) else {
            continue;
        };
        if meta.uid() != owner_uid || proc_is_zombie(&proc_dir) {
            continue;
        }
        let Ok(comm) = fs::read_to_string(proc_dir.join("comm")) else {
            continue;
        };
        if comm.trim() != "darlingserver" {
            continue;
        }
        if let Ok(raw_cmd) = fs::read(proc_dir.join("cmdline")) {
            let cmd_hit = raw_cmd.split(|&b| b == 0).filter(|s| !s.is_empty()).any(|arg| {
                let s = String::from_utf8_lossy(arg);
                prefix_variants.iter().any(|p| p == s.as_ref())
            });
            if cmd_hit {
                return Some(pid);
            }
        }
        if proc_matches_prefix(&proc_dir, &prefix_variants) {
            return Some(pid);
        }
    }
    None
}

/// Resolve the live writable root of `prefix`.
///
/// Linux overlayfs has undefined behavior when files are modified directly in the backing upperdir
/// while mounted. Whenever the user's `darlingserver` has `prefix` mounted, this returns
/// `/proc/<darlingserver_pid>/root/<prefix>` so every install, update, overwrite, preference write,
/// and uninstall goes through the mounted overlay view cleanly without restarting the runtime.
#[must_use]
pub fn prefix_io_root(prefix: &Path) -> PathBuf {
    if let Some(pid) = find_darlingserver_pid_for_prefix(prefix) {
        let canonical = fs::canonicalize(prefix).unwrap_or_else(|_| prefix.to_path_buf());
        let rel = canonical.strip_prefix("/").unwrap_or(&canonical);
        let mounted_view = PathBuf::from(format!("/proc/{pid}/root")).join(rel);
        if mounted_view.is_dir()
            && (mounted_view.join(".darling-prefix").exists() || mounted_view.join("Applications").is_dir())
        {
            return mounted_view;
        }
    }
    prefix.to_path_buf()
}

/// Enforce account application restrictions for a macOS application using its human display name
/// rather than raw reverse-DNS bundle identifiers (Standing Rule R8).
///
/// # Errors
/// Returns a clean user-facing denial message when the application is blocked by policy.
pub fn check_macos_app_allowed(policy: &AccountRestrictions, bundle_id: &str, app_name: &str) -> Result<(), String> {
    if !policy.enabled {
        return Ok(());
    }
    let desktop_id = format!("neodesk-macos-{}", app_slug(bundle_id));
    let exec = "neodesk-compat";
    let allowed = match policy.app_mode {
        AppRestrictionMode::All => true,
        AppRestrictionMode::Allowlist => {
            policy.is_app_allowed(&desktop_id, Some(exec))
                || policy.is_app_allowed(bundle_id, Some(exec))
                || policy.is_app_allowed(app_name, Some(exec))
                || policy.is_app_allowed("neodesk-compat", Some(exec))
        }
        AppRestrictionMode::Blocklist => {
            policy.is_app_allowed(&desktop_id, Some(exec))
                && policy.is_app_allowed(bundle_id, Some(exec))
                && policy.is_app_allowed(app_name, Some(exec))
                && policy.is_app_allowed("neodesk-compat", Some(exec))
        }
    };
    if allowed {
        Ok(())
    } else {
        let shown = if app_name.trim().is_empty() { bundle_id } else { app_name.trim() };
        Err(format!("Opening {shown} is restricted by your administrator."))
    }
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

/// Temporarily stash an uninitialized `prefix/Applications` directory (left by an earlier run
/// before Darling initialized `.darling-prefix`) so Darling sees an empty prefix directory and
/// initializes cleanly, then merge any preserved `.app` bundles back once initialized.
fn stash_uninitialized_prefix_apps(prefix: &Path) -> Option<PathBuf> {
    if !prefix.is_dir() || prefix.join(".darling-prefix").exists() {
        return None;
    }
    let entries: Vec<std::ffi::OsString> = fs::read_dir(prefix).ok()?.flatten().map(|e| e.file_name()).collect();
    if entries.len() != 1 || entries[0] != "Applications" {
        return None;
    }
    let apps = prefix.join("Applications");
    if !apps.is_dir() {
        return None;
    }
    let stash = prefix.parent()?.join(format!(".Applications.recover-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stash);
    fs::rename(&apps, &stash).ok()?;
    Some(stash)
}

fn restore_stashed_prefix_apps(prefix: &Path, stash: &Path) {
    let apps = prefix.join("Applications");
    if fs::create_dir_all(&apps).is_ok()
        && let Ok(entries) = fs::read_dir(stash)
    {
        for entry in entries.flatten() {
            let dst = apps.join(entry.file_name());
            if !dst.exists() {
                let _ = fs::rename(entry.path(), &dst);
            }
        }
    }
    let _ = fs::remove_dir_all(stash);
}

const DARLING_APPKIT_MENU_BAR_PLIST_LEGACY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>DarlingMenuBarStyle</key>
	<string>window</string>
</dict>
</plist>
"#;

const DARLING_APPKIT_MENU_BAR_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>DarlingMenuBarStyle</key>
	<string>window</string>
	<key>DesktopFileChooser</key>
	<true/>
</dict>
</plist>
"#;

/// Keep macOS application menus inside each application's main window (never on alerts, sheets,
/// or a 22 px top-of-screen layer bar) and enable native NeoDesk open/save dialogs (`#185`).
///
/// Writes through `prefix_io_root(prefix)` so updates stay coherent with a live overlayfs mount.
/// Creates `/Library/Preferences/org.darlinghq.AppKit.plist` if absent, or migrates our exact
/// prior default (`DarlingMenuBarStyle = window`), while leaving custom user preferences untouched.
fn ensure_in_window_menu_bar_preference(prefix: &Path) {
    let io_root = prefix_io_root(prefix);
    if !io_root.join(".darling-prefix").exists() && !prefix.join(".darling-prefix").exists() {
        return;
    }
    let prefs_dir = io_root.join("Library/Preferences");
    let plist_path = prefs_dir.join("org.darlinghq.AppKit.plist");
    if plist_path.exists() {
        let existing = fs::read_to_string(&plist_path).unwrap_or_default();
        if existing.trim() != DARLING_APPKIT_MENU_BAR_PLIST_LEGACY.trim() {
            return;
        }
    }
    if fs::create_dir_all(&prefs_dir).is_ok() {
        let _ = fs::write(&plist_path, DARLING_APPKIT_MENU_BAR_PLIST);
    }
}

fn read_installed_runtime_version() -> Option<String> {
    fs::read_to_string(DARLING_RUNTIME_VERSION_FILE).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn stamp_prefix_runtime_version(prefix: &Path) {
    if let Some(ver) = read_installed_runtime_version()
        && (prefix.join(".darling-prefix").exists() || prefix_io_root(prefix).join(".darling-prefix").exists())
    {
        let _ = fs::write(prefix.join(PREFIX_RUNTIME_VERSION_FILE), format!("{ver}\n"));
    }
}

/// Recycle the background macOS runtime after a package upgrade ONLY when zero macOS applications
/// are currently running, so package updates never interrupt or lose unsaved work in open apps.
fn recycle_runtime_if_upgraded_and_idle(dirs: &XdgDirs) {
    let Some(pkg_ver) = read_installed_runtime_version() else {
        return;
    };
    let prefix = macos_prefix_dir(dirs);
    if !prefix.join(".darling-prefix").exists() {
        return;
    }
    let stamped = fs::read_to_string(prefix.join(PREFIX_RUNTIME_VERSION_FILE))
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if stamped == pkg_ver {
        return;
    }
    if !find_any_running_macos_app_pids(dirs).is_empty() {
        return;
    }
    if find_darlingserver_pid_for_prefix(&prefix).is_some() {
        let _ = Command::new("/usr/bin/systemctl")
            .args(["--user", "stop", MACOS_RUNTIME_UNIT])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let mut cmd = Command::new(DARLING_BIN);
        cmd.env_clear();
        for (k, v) in clean_macos_env(std::env::vars()) {
            cmd.env(k, v);
        }
        cmd.env("DPREFIX", &prefix);
        let _ = cmd.arg("shutdown").stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = fs::write(prefix.join(PREFIX_RUNTIME_VERSION_FILE), format!("{pkg_ver}\n"));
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
    recycle_runtime_if_upgraded_and_idle(dirs);
    let stashed_apps = stash_uninitialized_prefix_apps(&prefix);

    // Prefer the dedicated systemd user service so the background server has its own cgroup
    // independent of whichever macOS application opened first. Verify `.darling-prefix` actually
    // exists in `prefix` afterward so an overridden `XDG_DATA_HOME` or `HOME` never silently
    // assumes the systemd unit initialized a different prefix.
    if prefix.join(".darling-prefix").exists()
        && let Ok(status) =
            Command::new("/usr/bin/systemctl").args(["--user", "is-active", "--quiet", MACOS_RUNTIME_UNIT]).status()
        && status.success()
    {
        if let Some(stash) = stashed_apps {
            restore_stashed_prefix_apps(&prefix, &stash);
        }
        ensure_in_window_menu_bar_preference(&prefix);
        stamp_prefix_runtime_version(&prefix);
        return Ok(());
    }
    if let Ok(status) = Command::new("/usr/bin/systemctl")
        .args(["--user", "start", MACOS_RUNTIME_UNIT])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        && status.success()
        && prefix.join(".darling-prefix").exists()
    {
        if let Some(stash) = stashed_apps {
            restore_stashed_prefix_apps(&prefix, &stash);
        }
        ensure_in_window_menu_bar_preference(&prefix);
        stamp_prefix_runtime_version(&prefix);
        return Ok(());
    }

    // Fallback for non-systemd test environments or custom `XDG_DATA_HOME`: initialize directly.
    let mut cmd = Command::new(DARLING_BIN);
    cmd.env_clear();
    for (k, v) in clean_macos_env(std::env::vars()) {
        cmd.env(k, v);
    }
    cmd.env("DPREFIX", &prefix);
    cmd.args(["shell", "/usr/bin/true"]);
    let out = cmd.output().map_err(|e| format!("Failed to initialize macOS application support: {e}"))?;
    if !out.status.success() {
        if let Some(stash) = stashed_apps {
            restore_stashed_prefix_apps(&prefix, &stash);
        }
        return Err("Could not start macOS application support on this computer.".to_owned());
    }
    if let Some(stash) = stashed_apps {
        restore_stashed_prefix_apps(&prefix, &stash);
    }
    ensure_in_window_menu_bar_preference(&prefix);
    stamp_prefix_runtime_version(&prefix);
    Ok(())
}

/// Extract `.app` bundles from a `.app` directory, `.dmg`, `.pkg`, or `.zip` into `stage`.
fn collect_app_bundles_from_source(dirs: &XdgDirs, source: &Path, stage: &Path) -> Result<Vec<PathBuf>, String> {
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
            extract_dmg(dirs, source, &out_dir)?;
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
    let output = Command::new("/usr/bin/bsdtar")
        .args(["-xf"])
        .arg(archive)
        .args(["--no-same-owner", "-C"])
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to unpack archive: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        if detail.is_empty() {
            return Err(format!("Failed to unpack {} cleanly.", archive.display()));
        }
        return Err(format!("Failed to unpack {}: {detail}", archive.display()));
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

/// Shell fragment used both inside `extract_dmg_via_darling_hdiutil` and unit tests to copy
/// `.app` bundles out of a mounted DMG directory (`$1`) into a destination (`$2`) without ever
/// following symlinks (such as the standard `Applications -> /Applications` drop-target link,
/// which would otherwise traverse into Darling's own `/Applications/Chess.app`).
const COPY_MOUNTED_DMG_APPS_SCRIPT: &str = r#"
FOUND=0
for app in "$1"/*.app; do
    if [ ! -L "$app" ] && [ -d "$app" ] && [ -f "$app/Contents/Info.plist" ]; then
        /bin/cp -a "$app" "$2/"
        FOUND=1
    fi
done
if [ "$FOUND" -eq 0 ]; then
    for sub in "$1"/*; do
        [ -L "$sub" ] && continue
        [ -d "$sub" ] || continue
        for app in "$sub"/*.app; do
            if [ ! -L "$app" ] && [ -d "$app" ] && [ -f "$app/Contents/Info.plist" ]; then
                /bin/cp -a "$app" "$2/"
                FOUND=1
            fi
        done
    done
fi
[ "$FOUND" -eq 1 ]
"#;

fn extract_dmg_via_darling_hdiutil(dirs: &XdgDirs, dmg: &Path, dest: &Path) -> bool {
    if !Path::new(DARLING_BIN).is_file() {
        return false;
    }
    if ensure_macos_runtime_ready(dirs).is_err() {
        return false;
    }
    let Ok(dmg_abs) = fs::canonicalize(dmg) else {
        return false;
    };
    let Ok(dest_abs) = fs::canonicalize(dest) else {
        return false;
    };
    let prefix = macos_prefix_dir(dirs);
    let guest_dmg = format!("/Volumes/SystemRoot{}", dmg_abs.display());
    let guest_dest = format!("/Volumes/SystemRoot{}", dest_abs.display());
    // Attach, copy preserving real HFS+/APFS symlinks (while skipping symlinked directories like
    // `Applications -> /Applications`), and detach inside a single Darling mount namespace.
    let script = format!(
        r#"
set -e
MNT="/tmp/nd-dmg-$$"
mkdir -p "$MNT"
trap 'rm -rf "$MNT"' EXIT
/usr/bin/hdiutil attach "$1" -mountpoint "$MNT" -nobrowse -readonly >/dev/null
trap '/usr/bin/hdiutil detach "$MNT" -force >/dev/null 2>&1 || true; rm -rf "$MNT"' EXIT
set -- "$MNT" "$2"
{COPY_MOUNTED_DMG_APPS_SCRIPT}
"#
    );
    let mut cmd = Command::new(DARLING_BIN);
    cmd.env_clear();
    for (k, v) in clean_macos_env(std::env::vars()) {
        cmd.env(k, v);
    }
    cmd.env("DPREFIX", &prefix);
    cmd.args(["shell", "/bin/sh", "-c", &script, "nd-dmg-extract", &guest_dmg, &guest_dest])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.status().is_ok_and(|s| s.success()) && !find_top_level_app_bundles(dest, 3).is_empty()
}

fn extract_dmg(dirs: &XdgDirs, dmg: &Path, dest: &Path) -> Result<(), String> {
    // Prefer Darling's native `hdiutil attach` + `cp -a` so HFS+/APFS relative symlinks inside
    // `.app/Contents/Frameworks` (e.g. Audacity 4 QML plugins, LibreOffice `urelibs`) are preserved
    // as real symlinks rather than extracted as plain text files by `7z`.
    if extract_dmg_via_darling_hdiutil(dirs, dmg, dest) {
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

fn default_runtime_root() -> Option<&'static Path> {
    Path::new(DARLING_DYLD_PATH).is_file().then(|| Path::new(DARLING_ROOTFS_DIR))
}

fn check_bundle_runtime_compatibility(
    info: &MacAppInfo,
    bundle_path: &Path,
    runtime_root: &Path,
) -> Result<(), String> {
    let missing = find_missing_macos_libraries(bundle_path, &info.executable, std::env::consts::ARCH, runtime_root);
    if let Some(reason) = missing_libraries_incompatibility_reason(&info.app_name, &missing) {
        return Err(reason);
    }
    Ok(())
}

/// Install or update every macOS application contained in a `.dmg`, `.pkg`, `.zip`, or `.app`
/// cleanly without deleting existing user data on updates, enforcing account restrictions and
/// architecture/library compatibility across all bundles before writing anything to disk.
///
/// # Errors
/// Returns a user-facing error (zero translation-layer jargon) if extraction, inspection,
/// policy enforcement, compatibility validation, or installation fails.
pub fn install_macos_packages_only(
    dirs: &XdgDirs,
    package_path: &Path,
    policy: &AccountRestrictions,
    on_status: &dyn Fn(&str),
) -> Result<Vec<InstalledMacApp>, String> {
    install_macos_packages_with_runtime(dirs, package_path, default_runtime_root(), policy, on_status)
}

/// Convenience wrapper installing from `package_path` with current-user restrictions and returning
/// the first installed application record.
///
/// # Errors
/// Returns a user-facing error if installation fails.
pub fn install_macos_package_only(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<InstalledMacApp, String> {
    let policy = AccountRestrictions::load_current_user();
    install_macos_packages_only(dirs, package_path, &policy, on_status)?
        .into_iter()
        .next()
        .ok_or_else(|| "No macOS application was found inside this package.".to_owned())
}

fn install_macos_packages_with_runtime(
    dirs: &XdgDirs,
    package_path: &Path,
    runtime_root: Option<&Path>,
    policy: &AccountRestrictions,
    on_status: &dyn Fn(&str),
) -> Result<Vec<InstalledMacApp>, String> {
    let tmp_root = dirs.cache_home.join(format!("neodesk/compat/macos-stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    fs::create_dir_all(&tmp_root).map_err(|e| format!("Failed to prepare temporary directory: {e}"))?;
    let stage = TempStageDir(tmp_root);

    on_status("Inspecting application package…");
    let bundles = collect_app_bundles_from_source(dirs, package_path, &stage.0)?;

    // Inspect and validate EVERY bundle before installing anything so a restricted or incompatible
    // package never leaves partial files behind.
    let mut inspected: Vec<(PathBuf, MacAppInfo)> = Vec::with_capacity(bundles.len());
    for src_bundle in bundles {
        let info = inspect_app_bundle(&src_bundle)?;
        check_macos_app_allowed(policy, &info.bundle_id, &info.app_name)?;
        if let Some(reason) = info.incompatibility_reason(std::env::consts::ARCH) {
            return Err(reason);
        }
        if let Some(root) = runtime_root {
            check_bundle_runtime_compatibility(&info, &src_bundle, root)?;
        }
        inspected.push((src_bundle, info));
    }

    let total = inspected.len();
    let mut installed = Vec::with_capacity(total);
    for (idx, (src_bundle, info)) in inspected.iter().enumerate() {
        let step_status = |msg: &str| {
            if total > 1 {
                on_status(&format!("{msg} ({} of {total})", idx + 1));
            } else {
                on_status(msg);
            }
        };
        installed.push(install_inspected_bundle(dirs, info, src_bundle, &step_status)?);
    }
    Ok(installed)
}

fn install_inspected_bundle(
    dirs: &XdgDirs,
    info: &MacAppInfo,
    src_bundle: &Path,
    on_status: &dyn Fn(&str),
) -> Result<InstalledMacApp, String> {
    // Initialize the macOS runtime prefix BEFORE creating `prefix/Applications`, because Darling
    // refuses to initialize a non-empty prefix directory on a fresh machine.
    if Path::new(DARLING_BIN).is_file() {
        ensure_macos_runtime_ready(dirs)?;
    }

    on_status(&format!("Installing {}…", info.app_name));

    // Write through the running runtime server's mounted overlayfs view whenever active so
    // overwrites, updates, and reinstalls are immediately coherent inside the runtime (`#185`).
    let apps_root = macos_applications_io_dir(dirs);
    fs::create_dir_all(&apps_root).map_err(|e| format!("Failed to create Applications folder: {e}"))?;

    let slug = app_slug(&info.bundle_id);
    let default_dir_name = src_bundle
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.to_ascii_lowercase().ends_with(".app"))
        .map_or_else(|| format!("{}.app", info.app_name), str::to_owned);

    // If this exact bundle ID is already installed (possibly under a disambiguated folder name),
    // update its existing directory in place. Otherwise verify that `default_dir_name` does not
    // belong to a different bundle ID, disambiguating with the bundle slug when needed so two
    // distinct apps that share a `.app` filename never overwrite each other.
    let existing_same = find_installed_macos_app(dirs, &info.bundle_id)
        .filter(|rec| rec.bundle_id.eq_ignore_ascii_case(&info.bundle_id));
    let bundle_dir_name = if let Some(prev) = existing_same {
        prev.bundle_dir_name
    } else {
        let candidate = apps_root.join(&default_dir_name);
        let conflicts_on_disk = candidate.exists()
            && inspect_app_bundle(&candidate)
                .map_or(true, |other| !other.bundle_id.eq_ignore_ascii_case(&info.bundle_id));
        let conflicts_in_registry = list_installed_macos_apps(dirs).iter().any(|rec| {
            rec.bundle_dir_name.eq_ignore_ascii_case(&default_dir_name)
                && !rec.bundle_id.eq_ignore_ascii_case(&info.bundle_id)
        });
        if conflicts_on_disk || conflicts_in_registry {
            let stem = default_dir_name.strip_suffix(".app").unwrap_or(&default_dir_name);
            format!("{stem}-{slug}.app")
        } else {
            default_dir_name
        }
    };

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
            && (host_bundle_io_path(dirs, &rec).is_dir() || host_bundle_path(dirs, &rec).is_dir())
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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_uri_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            let decoded = (hi << 4) | lo;
            if decoded == 0 {
                return None;
            }
            out.push(decoded);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// Translate a Linux file path or URI for passing into a macOS application.
#[must_use]
pub fn translate_open_arg(arg: &str) -> String {
    if let Some(rest) = arg.strip_prefix("file://") {
        // RFC 8089 local file URIs have either empty authority (`file:///path`) or `localhost`
        // (`file://localhost/path`); preserve remote-host URIs unchanged.
        let local_encoded = if rest.starts_with('/') {
            Some(rest)
        } else if let Some(slash) = rest.find('/') {
            let authority = &rest[..slash];
            authority.eq_ignore_ascii_case("localhost").then_some(&rest[slash..])
        } else {
            None
        };
        if let Some(encoded_path) = local_encoded {
            let without_frag = encoded_path.split(['?', '#']).next().unwrap_or(encoded_path);
            if let Some(decoded) = percent_decode_uri_path(without_frag)
                && decoded.starts_with('/')
            {
                return format!("/Volumes/SystemRoot{decoded}");
            }
        }
        return arg.to_owned();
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

fn proc_is_zombie(proc_dir: &Path) -> bool {
    let Ok(stat) = fs::read_to_string(proc_dir.join("stat")) else {
        return true;
    };
    stat.rsplit(") ").next().is_some_and(|rest| rest.starts_with('Z') || rest.starts_with('X'))
}

fn proc_matches_prefix(proc_dir: &Path, prefix_variants: &[String]) -> bool {
    if let Ok(mountinfo) = fs::read_to_string(proc_dir.join("mountinfo"))
        && prefix_variants.iter().any(|p| mountinfo.contains(p.as_str()))
    {
        return true;
    }
    if let Ok(raw_env) = fs::read(proc_dir.join("environ")) {
        for entry in raw_env.split(|&b| b == 0) {
            if let Ok(text) = std::str::from_utf8(entry)
                && let Some(val) = text.strip_prefix("DPREFIX=")
                && prefix_variants.iter().any(|p| p == val)
            {
                return true;
            }
        }
    }
    false
}

/// Find PIDs of ANY user-launched macOS application currently running inside `dirs`'s prefix.
///
/// Used before recycling the background runtime after a package upgrade so running apps are never
/// killed underneath the user (`#185`).
#[must_use]
pub fn find_any_running_macos_app_pids(dirs: &XdgDirs) -> Vec<i32> {
    let current_pid = std::process::id();
    let owner_uid = Uid::current().as_raw();
    let prefix = macos_prefix_dir(dirs);
    let prefix_variants = collect_prefix_variants(&prefix);
    let host_apps_prefixes: Vec<String> = prefix_variants.iter().map(|p| format!("{p}/Applications/")).collect();

    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid_u32) = name.parse::<u32>() else {
            continue;
        };
        if pid_u32 == current_pid {
            continue;
        }
        let Ok(pid) = i32::try_from(pid_u32) else {
            continue;
        };
        let proc_dir = entry.path();
        let Ok(meta) = fs::metadata(&proc_dir) else {
            continue;
        };
        if meta.uid() != owner_uid || proc_is_zombie(&proc_dir) {
            continue;
        }
        let Ok(raw_cmd) = fs::read(proc_dir.join("cmdline")) else {
            continue;
        };
        if raw_cmd.is_empty() {
            continue;
        }
        let args: Vec<String> = raw_cmd
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).trim_end().to_owned())
            .collect();
        if args.is_empty() {
            continue;
        }
        if matches!(Path::new(&args[0]).file_name().and_then(|n| n.to_str()), Some("darling" | "darlingserver")) {
            continue;
        }
        let host_hit = args.iter().any(|a| host_apps_prefixes.iter().any(|hp| a.starts_with(hp.as_str())));
        let guest_hit = args.iter().any(|a| a.starts_with("/Applications/") && a.contains(".app/Contents/MacOS/"));
        if host_hit || (guest_hit && proc_matches_prefix(&proc_dir, &prefix_variants)) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

/// Find running process IDs belonging to an installed macOS application inside `dirs`'s prefix.
///
/// Matches guest processes (`mldr` with `/proc/<pid>/mountinfo` bound to this prefix) and
/// direct prefix-scoped processes (`DPREFIX=<prefix>` in `/proc/<pid>/environ`) owned by the
/// current user, ignoring zombies and setuid wrapper processes.
#[must_use]
pub fn find_running_macos_app_pids(dirs: &XdgDirs, app: &InstalledMacApp) -> Vec<i32> {
    let current_pid = std::process::id();
    let owner_uid = Uid::current().as_raw();
    let prefix = macos_prefix_dir(dirs);
    let mut prefix_variants = vec![prefix.to_string_lossy().into_owned()];
    if let Ok(canon) = fs::canonicalize(&prefix) {
        let s = canon.to_string_lossy().into_owned();
        if !prefix_variants.contains(&s) {
            prefix_variants.push(s);
        }
    }

    let guest_bundle_prefix = format!("/Applications/{}/", app.bundle_dir_name);
    let host_bundle = host_bundle_path(dirs, app);
    let mut host_bundle_prefixes = vec![format!("{}/", host_bundle.display())];
    if let Ok(canon) = fs::canonicalize(&host_bundle) {
        let s = format!("{}/", canon.display());
        if !host_bundle_prefixes.contains(&s) {
            host_bundle_prefixes.push(s);
        }
    }

    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid_u32) = name.parse::<u32>() else {
            continue;
        };
        if pid_u32 == current_pid {
            continue;
        }
        let Ok(pid) = i32::try_from(pid_u32) else {
            continue;
        };
        let proc_dir = entry.path();
        let Ok(meta) = fs::metadata(&proc_dir) else {
            continue;
        };
        if meta.uid() != owner_uid || proc_is_zombie(&proc_dir) {
            continue;
        }
        let Ok(raw_cmd) = fs::read(proc_dir.join("cmdline")) else {
            continue;
        };
        if raw_cmd.is_empty() {
            continue;
        }
        let args: Vec<String> = raw_cmd
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).trim_end().to_owned())
            .collect();
        if args.is_empty() {
            continue;
        }
        // Skip the host `darling` wrapper binary itself (it is setuid root and exits automatically
        // once its guest `mldr` process terminates).
        if Path::new(&args[0]).file_name().and_then(|n| n.to_str()) == Some("darling") {
            continue;
        }
        let host_hit = args.iter().any(|a| host_bundle_prefixes.iter().any(|hp| a.starts_with(hp.as_str())));
        let guest_hit = args.iter().any(|a| a.starts_with(&guest_bundle_prefix));
        if host_hit || (guest_hit && proc_matches_prefix(&proc_dir, &prefix_variants)) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

fn compositor_window_matches_macos_app(win: &CompositorWindow, app: &InstalledMacApp) -> bool {
    if compositor::is_hidden_away(win) {
        return false;
    }
    let bundle_stem = app.bundle_dir_name.strip_suffix(".app").unwrap_or(&app.bundle_dir_name);
    let needles = [app.bundle_id.as_str(), app.executable.as_str(), app.app_name.as_str(), bundle_stem];
    for needle in needles {
        let n = needle.trim();
        if n.is_empty() {
            continue;
        }
        if win.wm_class.eq_ignore_ascii_case(n)
            || win.initial_class.eq_ignore_ascii_case(n)
            || win.title.eq_ignore_ascii_case(n)
        {
            return true;
        }
    }
    let title_lower = win.title.to_ascii_lowercase();
    let app_lower = app.app_name.trim().to_ascii_lowercase();
    !app_lower.is_empty()
        && (title_lower.ends_with(&format!(" - {app_lower}"))
            || title_lower.ends_with(&format!(" \u{2014} {app_lower}"))
            || title_lower.starts_with(&format!("{app_lower} - "))
            || title_lower.starts_with(&format!("{app_lower} \u{2014} ")))
}

fn focus_running_macos_window(app: &InstalledMacApp) -> bool {
    let backend = compositor::active_backend();
    let Ok(windows) = backend.windows() else {
        return false;
    };
    let Some(win) = windows.iter().find(|w| compositor_window_matches_macos_app(w, app)) else {
        return false;
    };
    if compositor::is_minimised(win) { backend.restore_window(win).is_ok() } else { backend.focus_window(win).is_ok() }
}

fn open_documents_in_running_macos_app(
    dirs: &XdgDirs,
    app: &InstalledMacApp,
    translated_args: &[String],
) -> Result<(), String> {
    if translated_args.is_empty() {
        return Ok(());
    }
    ensure_macos_runtime_ready(dirs)?;
    let prefix = macos_prefix_dir(dirs);
    let guest_app = format!("/Applications/{}", app.bundle_dir_name);
    let clean_env = clean_macos_env(std::env::vars());
    let mut cmd = Command::new(DARLING_BIN);
    cmd.env_clear();
    for (k, v) in &clean_env {
        cmd.env(k, v);
    }
    cmd.env("DPREFIX", &prefix);
    cmd.args(["shell", "/usr/bin/open", "-a", &guest_app]).args(translated_args);
    let status = cmd.status().map_err(|e| format!("Failed to open files in {}: {e}", app.app_name))?;
    if !is_normal_macos_exit(status.code(), status.signal()) {
        return Err(format_macos_unexpected_exit(&app.app_name, status.code(), status.signal()));
    }
    Ok(())
}

fn terminate_running_macos_app(dirs: &XdgDirs, app: &InstalledMacApp) {
    let backend = compositor::active_backend();
    if let Ok(windows) = backend.windows() {
        for win in windows.iter().filter(|w| compositor_window_matches_macos_app(w, app)) {
            let _ = backend.close_window(win);
        }
    }

    let initial_pids = find_running_macos_app_pids(dirs, app);
    if initial_pids.is_empty() {
        return;
    }
    for &pid in &initial_pids {
        let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
    }

    let graceful_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < graceful_deadline {
        if find_running_macos_app_pids(dirs, app).is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let remaining = find_running_macos_app_pids(dirs, app);
    for pid in remaining {
        let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
    }
    let kill_deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < kill_deadline {
        if find_running_macos_app_pids(dirs, app).is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Launch an installed macOS application with a sanitized environment, single-instance activation,
/// signal-safe exit handling, and Steam exit-42 auto-relaunch.
///
/// # Errors
/// Returns a clean user-facing error if the application is not installed, incompatible with this
/// computer, or fails to launch.
pub fn launch_macos_app(dirs: &XdgDirs, query: &str, open_args: &[String]) -> Result<(), String> {
    let app =
        find_installed_macos_app(dirs, query).ok_or_else(|| format!("Application '{query}' is not installed."))?;
    let host_bundle = host_bundle_io_path(dirs, &app);
    if let Ok(info) = inspect_app_bundle(&host_bundle) {
        if let Some(reason) = info.incompatibility_reason(std::env::consts::ARCH) {
            return Err(reason);
        }
        if let Some(root) = default_runtime_root() {
            check_bundle_runtime_compatibility(&info, &host_bundle, root)?;
        }
    }

    let translated_args: Vec<String> = open_args.iter().map(|a| translate_open_arg(a)).collect();

    // macOS single-instance semantics: if this application is already running in this prefix,
    // activate its existing window (and forward any documents) instead of starting a second copy.
    if !find_running_macos_app_pids(dirs, &app).is_empty() {
        let _ = focus_running_macos_window(&app);
        if !translated_args.is_empty() {
            open_documents_in_running_macos_app(dirs, &app, &translated_args)?;
            let _ = focus_running_macos_window(&app);
        }
        return Ok(());
    }

    ensure_macos_runtime_ready(dirs)?;

    let prefix = macos_prefix_dir(dirs);
    let guest_exec = guest_executable_path(&app);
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
        let code = status.code();
        let signal = status.signal();
        if let Some(c) = code
            && should_relaunch_on_exit(&app.bundle_id, c, relaunches)
        {
            relaunches += 1;
            continue;
        }
        if !is_normal_macos_exit(code, signal) {
            recycle_runtime_if_upgraded_and_idle(dirs);
            return Err(format_macos_unexpected_exit(&app.app_name, code, signal));
        }
        recycle_runtime_if_upgraded_and_idle(dirs);
        return Ok(());
    }
}

/// Uninstall a macOS application completely (terminating any running copy first, then removing its
/// `.app` bundle, `.desktop` launcher, extracted icon, and registry entry while leaving user
/// documents untouched).
///
/// # Errors
/// Returns an error if the application is not installed or if removing the installed bundle fails
/// (retaining the registry entry so a subsequent uninstall attempt can still remove it).
pub fn uninstall_macos_app(dirs: &XdgDirs, query: &str) -> Result<InstalledMacApp, String> {
    let app =
        find_installed_macos_app(dirs, query).ok_or_else(|| format!("Application '{query}' is not installed."))?;
    terminate_running_macos_app(dirs, &app);
    let bundle_path = host_bundle_io_path(dirs, &app);
    if bundle_path.exists() {
        fs::remove_dir_all(&bundle_path)
            .map_err(|e| format!("Failed to remove {} ({e}); app remains registered.", app.app_name))?;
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
    fn translate_open_arg_maps_linux_paths_decodes_file_uris_and_preserves_urls() {
        assert_eq!(translate_open_arg("/home/alice/notes.md"), "/Volumes/SystemRoot/home/alice/notes.md");
        assert_eq!(translate_open_arg("file:///tmp/photo.png"), "/Volumes/SystemRoot/tmp/photo.png");
        assert_eq!(
            translate_open_arg("file:///home/user/My%20Notes%20%C3%A9.txt"),
            "/Volumes/SystemRoot/home/user/My Notes é.txt"
        );
        assert_eq!(translate_open_arg("file://localhost/tmp/file%20name.pdf"), "/Volumes/SystemRoot/tmp/file name.pdf");
        assert_eq!(translate_open_arg("file://remote-host/share/doc.txt"), "file://remote-host/share/doc.txt");
        assert_eq!(translate_open_arg("https://neodesk.org"), "https://neodesk.org");
        assert_eq!(translate_open_arg("obsidian://open?vault=work"), "obsidian://open?vault=work");
    }

    #[test]
    fn distinct_bundles_sharing_app_dir_name_do_not_overwrite_each_other() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };
        let src_a = tmp.path().join("src-a");
        let src_b = tmp.path().join("src-b");
        let app_a = make_synthetic_app(&src_a, "Notes", "org.alpha.notes", "1.0");
        let app_b = make_synthetic_app(&src_b, "Notes", "org.beta.notes", "2.0");

        let rec_a = install_macos_package_only(&dirs, &app_a, &|_| {}).expect("install A");
        let rec_b = install_macos_package_only(&dirs, &app_b, &|_| {}).expect("install B");
        assert_ne!(rec_a.bundle_dir_name, rec_b.bundle_dir_name, "conflicting bundle IDs must use separate dirs");
        assert!(host_bundle_path(&dirs, &rec_a).is_dir());
        assert!(host_bundle_path(&dirs, &rec_b).is_dir());

        // Uninstalling A must leave B intact.
        uninstall_macos_app(&dirs, "org.alpha.notes").expect("uninstall A");
        assert!(!host_bundle_path(&dirs, &rec_a).exists());
        assert!(host_bundle_path(&dirs, &rec_b).is_dir());
        assert_eq!(list_installed_macos_apps(&dirs).len(), 1);
    }

    #[test]
    fn uninstall_preserves_registry_when_bundle_removal_fails() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };
        let src = tmp.path().join("src");
        let app = make_synthetic_app(&src, "LockedApp", "org.example.locked", "1.0");
        let rec = install_macos_package_only(&dirs, &app, &|_| {}).expect("install");
        let bundle = host_bundle_path(&dirs, &rec);
        let locked_dir = bundle.join("Contents/Resources");
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o500)).expect("chmod 0500");

        let res = uninstall_macos_app(&dirs, "org.example.locked");
        // Restore write bit before assertions so tempdir cleanup always succeeds.
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o700)).expect("restore 0700");

        assert!(res.is_err(), "uninstall must fail when bundle directory cannot be deleted");
        assert_eq!(
            list_installed_macos_apps(&dirs).len(),
            1,
            "registry entry must remain intact so user can retry uninstall"
        );
        assert!(rec.desktop_entry.is_file(), "desktop launcher must remain intact on failed removal");
    }

    #[test]
    fn stash_uninitialized_prefix_apps_recovers_empty_and_populated_applications_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // 1. Empty `Applications/` in uninitialized prefix: stashed so Darling sees an empty dir.
        let empty_broken = tmp.path().join("empty-broken");
        fs::create_dir_all(empty_broken.join("Applications")).expect("mkdir");
        let stash1 = stash_uninitialized_prefix_apps(&empty_broken).expect("stashed empty");
        assert!(!empty_broken.join("Applications").exists(), "prefix must be empty before Darling init");
        restore_stashed_prefix_apps(&empty_broken, &stash1);
        assert!(empty_broken.join("Applications").is_dir());
        assert!(!stash1.exists());

        // 2. Populated `Applications/MyApp.app` in uninitialized prefix: stashed & restored after init.
        let pop_broken = tmp.path().join("pop-broken");
        fs::create_dir_all(pop_broken.join("Applications/MyApp.app")).expect("mkdir");
        fs::write(pop_broken.join("Applications/MyApp.app/marker"), b"ok").expect("write");
        let stash2 = stash_uninitialized_prefix_apps(&pop_broken).expect("stashed populated");
        assert!(!pop_broken.join("Applications").exists(), "prefix must be empty before Darling init");
        fs::write(pop_broken.join(".darling-prefix"), b"").expect("simulate darling init");
        restore_stashed_prefix_apps(&pop_broken, &stash2);
        assert!(pop_broken.join("Applications/MyApp.app/marker").is_file(), "stashed app restored");
        assert!(!stash2.exists());

        // 3. Already initialized prefix (`.darling-prefix` present): must NOT touch Applications.
        let valid = tmp.path().join("valid");
        fs::create_dir_all(valid.join("Applications")).expect("mkdir");
        fs::write(valid.join(".darling-prefix"), b"").expect("marker");
        assert!(stash_uninitialized_prefix_apps(&valid).is_none());
        assert!(valid.join("Applications").is_dir());
    }

    #[test]
    fn dmg_extract_script_skips_applications_symlink_to_runtime_apps() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_runtime_apps = tmp.path().join("runtime-apps");
        let _ = make_synthetic_app(&fake_runtime_apps, "Chess", "com.apple.Chess", "1.0");
        let _ = make_synthetic_app(&fake_runtime_apps, "TextEdit", "com.apple.TextEdit", "1.0");

        // Case A: standard DMG layout (`KeePassXC.app` + `Applications -> /Applications`).
        let mnt = tmp.path().join("mnt-keepassxc");
        let dst = tmp.path().join("dst-keepassxc");
        fs::create_dir_all(&mnt).expect("mkdir mnt");
        fs::create_dir_all(&dst).expect("mkdir dst");
        let _ = make_synthetic_app(&mnt, "KeePassXC", "org.keepassxc.keepassxc", "2.7.9");
        std::os::unix::fs::symlink(&fake_runtime_apps, mnt.join("Applications")).expect("symlink Applications");

        let status = Command::new("/bin/sh")
            .args(["-e", "-c", COPY_MOUNTED_DMG_APPS_SCRIPT, "test-dmg"])
            .arg(&mnt)
            .arg(&dst)
            .status()
            .expect("run dmg copy script");
        assert!(status.success());
        assert!(dst.join("KeePassXC.app/Contents/Info.plist").is_file(), "must copy KeePassXC.app");
        assert!(!dst.join("Chess.app").exists(), "must never follow Applications symlink into Chess.app");
        assert!(!dst.join("TextEdit.app").exists(), "must never follow Applications symlink into TextEdit.app");

        // Case B: nested real subdirectory (`Subdir/NestedApp.app`) alongside `Applications -> /Applications`.
        let mnt2 = tmp.path().join("mnt-nested");
        let dst2 = tmp.path().join("dst-nested");
        fs::create_dir_all(mnt2.join("Subdir")).expect("mkdir subdir");
        fs::create_dir_all(&dst2).expect("mkdir dst2");
        let _ = make_synthetic_app(&mnt2.join("Subdir"), "NestedApp", "org.example.nested", "1.0");
        std::os::unix::fs::symlink(&fake_runtime_apps, mnt2.join("Applications")).expect("symlink Applications");

        let status2 = Command::new("/bin/sh")
            .args(["-e", "-c", COPY_MOUNTED_DMG_APPS_SCRIPT, "test-dmg-nested"])
            .arg(&mnt2)
            .arg(&dst2)
            .status()
            .expect("run nested dmg copy script");
        assert!(status2.success());
        assert!(dst2.join("NestedApp.app/Contents/Info.plist").is_file(), "must copy real nested app");
        assert!(!dst2.join("Chess.app").exists(), "nested scan must skip symlinked Applications dir");
    }

    #[test]
    fn install_rejects_app_with_missing_system_library_before_copying() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };
        let fake_runtime = tmp.path().join("runtime");
        fs::create_dir_all(fake_runtime.join("System/Library/Frameworks/Foundation.framework/Versions/C"))
            .expect("mkdir fw");
        fs::write(fake_runtime.join("System/Library/Frameworks/Foundation.framework/Versions/C/Foundation"), b"ok")
            .expect("write fw");

        let src = tmp.path().join("src");
        let app = make_synthetic_app(&src, "CotEditor", "com.coteditor.CotEditor", "7.2.1");
        // Rewrite executable with a Mach-O header requiring missing `_StoreKit_SwiftUI.framework`.
        let lib = "/System/Library/Frameworks/_StoreKit_SwiftUI.framework/Versions/A/_StoreKit_SwiftUI";
        let raw_len = 24 + lib.len() + 1;
        let padded = (raw_len + 7) & !7;
        let mut macho = Vec::new();
        macho.extend_from_slice(&0xcffa_edfe_u32.to_be_bytes());
        macho.extend_from_slice(&0x0100_0007_u32.to_le_bytes()); // x86_64
        macho.extend_from_slice(&3u32.to_le_bytes());
        macho.extend_from_slice(&2u32.to_le_bytes());
        macho.extend_from_slice(&1u32.to_le_bytes()); // ncmds = 1
        macho.extend_from_slice(&u32::try_from(padded).expect("u32").to_le_bytes());
        macho.extend_from_slice(&0u32.to_le_bytes());
        macho.extend_from_slice(&0u32.to_le_bytes());
        macho.extend_from_slice(&0x0000_000c_u32.to_le_bytes()); // LC_LOAD_DYLIB
        macho.extend_from_slice(&u32::try_from(padded).expect("u32").to_le_bytes());
        macho.extend_from_slice(&24u32.to_le_bytes());
        macho.extend_from_slice(&[0u8; 12]);
        macho.extend_from_slice(lib.as_bytes());
        macho.push(0);
        while macho.len() < 32 + padded {
            macho.push(0);
        }
        fs::write(app.join("Contents/MacOS/CotEditor"), &macho).expect("write macho");

        let err = install_macos_packages_with_runtime(
            &dirs,
            &app,
            Some(&fake_runtime),
            &AccountRestrictions::default(),
            &|_| {},
        )
        .expect_err("must reject app requiring unavailable system framework before installing");
        assert!(err.contains("CotEditor"), "error must name the app: {err}");
        assert!(err.contains("_StoreKit_SwiftUI"), "error must name the missing component: {err}");
        assert!(!err.to_ascii_lowercase().contains("darling"), "Rule R8: no internal jargon");
        assert_eq!(list_installed_macos_apps(&dirs), Vec::<InstalledMacApp>::new(), "must not install rejected app");
        assert!(!macos_applications_dir(&dirs).join("CotEditor.app").exists(), "must not copy rejected bundle");
    }

    #[test]
    fn running_app_is_reused_on_relaunch_and_terminated_on_uninstall() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };
        let src = tmp.path().join("src");
        let app = make_synthetic_app(&src, "TransTest", "org.example.transtest", "4.1.5");
        let rec = install_macos_packages_with_runtime(&dirs, &app, None, &AccountRestrictions::default(), &|_| {})
            .expect("install")
            .into_iter()
            .next()
            .expect("installed app");

        // Simulate a running instance of `TransTest` scoped to this prefix (`DPREFIX` + guest path).
        let mut child = Command::new("/bin/sh")
            .env("DPREFIX", macos_prefix_dir(&dirs))
            .args(["-c", "exec -a \"$1\" /usr/bin/sleep 30", "sh", &guest_executable_path(&rec)])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn simulated running app");

        // Wait briefly for `exec -a` to replace `/bin/sh` with the simulated guest executable argv[0].
        let deadline = Instant::now() + Duration::from_secs(3);
        while find_running_macos_app_pids(&dirs, &rec).is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let detected = find_running_macos_app_pids(&dirs, &rec);
        assert!(detected.contains(&i32::try_from(child.id()).expect("pid")), "must detect running app: {detected:?}");

        // Relaunching with no files must activate the running instance and return Ok(()) without
        // attempting to spawn a second copy.
        launch_macos_app(&dirs, "org.example.transtest", &[])
            .expect("relaunching an already-running app must return Ok without starting a duplicate");
        assert!(child.try_wait().expect("try_wait").is_none(), "running instance must still be alive");

        // Uninstalling must terminate the running instance before removing the bundle.
        uninstall_macos_app(&dirs, "org.example.transtest").expect("uninstall running app");
        let status = child.wait().expect("reap terminated child");
        assert!(!status.success(), "running app must have been terminated by uninstall");
        assert_eq!(find_running_macos_app_pids(&dirs, &rec), Vec::<i32>::new());
        assert!(!host_bundle_path(&dirs, &rec).exists());
    }

    #[test]
    fn in_window_menu_bar_preference_writes_only_into_initialized_prefix_and_preserves_custom_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let uninit = tmp.path().join("uninit");
        fs::create_dir_all(&uninit).expect("mkdir uninit");
        ensure_in_window_menu_bar_preference(&uninit);
        assert!(!uninit.join("Library/Preferences/org.darlinghq.AppKit.plist").exists());

        let init = tmp.path().join("init");
        fs::create_dir_all(&init).expect("mkdir init");
        fs::write(init.join(".darling-prefix"), b"").expect("marker");
        ensure_in_window_menu_bar_preference(&init);
        let plist = init.join("Library/Preferences/org.darlinghq.AppKit.plist");
        let content = fs::read_to_string(&plist).expect("read plist");
        assert!(content.contains("<string>window</string>"));
        assert!(content.contains("<key>DesktopFileChooser</key>"));

        // Migrates our exact legacy default (without DesktopFileChooser) to include it,
        // while preserving any custom user-edited plist untouched.
        fs::write(&plist, DARLING_APPKIT_MENU_BAR_PLIST_LEGACY).expect("write legacy");
        ensure_in_window_menu_bar_preference(&init);
        let migrated = fs::read_to_string(&plist).expect("read migrated");
        assert!(migrated.contains("<key>DesktopFileChooser</key>"));

        fs::write(&plist, "<custom/>").expect("custom");
        ensure_in_window_menu_bar_preference(&init);
        assert_eq!(fs::read_to_string(&plist).expect("preserve custom"), "<custom/>");
    }

    #[test]
    fn install_enforces_app_restrictions_with_human_name_and_installs_all_apps_from_multi_app_zip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().join("home"),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("run")),
        };

        // Build a zip containing TWO apps: MacDown and Rectangle.
        let src = tmp.path().join("multi-src");
        let app1 = make_synthetic_app(&src, "MacDown", "com.uranusjr.macdown", "0.7.2");
        let app2 = make_synthetic_app(&src, "Rectangle", "com.knollsoft.Rectangle", "0.85");
        let multi_zip = tmp.path().join("Bundle.zip");
        let status = Command::new("/usr/bin/bsdtar")
            .args(["--format", "zip", "-cf"])
            .arg(&multi_zip)
            .args(["-C"])
            .arg(&src)
            .arg(app1.file_name().expect("app1"))
            .arg(app2.file_name().expect("app2"))
            .status()
            .expect("create multi zip");
        assert!(status.success());

        // 1. Blocklisting `com.knollsoft.Rectangle` MUST refuse installing the archive BEFORE
        // writing anything to disk and report the human app name (not the raw bundle ID).
        let block_policy = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Blocklist,
            blocked_apps: vec!["com.knollsoft.Rectangle".to_owned()],
            ..Default::default()
        }
        .sanitized();
        let err = install_macos_packages_with_runtime(&dirs, &multi_zip, None, &block_policy, &|_| {})
            .expect_err("blocklisted bundle must be refused before install");
        assert!(err.contains("Rectangle"), "must show human app name: {err}");
        assert!(!err.contains("com.knollsoft.Rectangle"), "must not leak raw bundle ID: {err}");
        assert_eq!(list_installed_macos_apps(&dirs), Vec::<InstalledMacApp>::new(), "nothing written on refusal");

        // 2. With restrictions disabled, BOTH apps in the multi-app zip are installed cleanly.
        let installed =
            install_macos_packages_with_runtime(&dirs, &multi_zip, None, &AccountRestrictions::default(), &|_| {})
                .expect("multi-app install");
        assert_eq!(installed.len(), 2, "must install all apps in archive");
        let ids: Vec<&str> = installed.iter().map(|a| a.bundle_id.as_str()).collect();
        assert!(ids.contains(&"com.uranusjr.macdown"));
        assert!(ids.contains(&"com.knollsoft.Rectangle"));
        assert_eq!(list_installed_macos_apps(&dirs).len(), 2);
    }
}
