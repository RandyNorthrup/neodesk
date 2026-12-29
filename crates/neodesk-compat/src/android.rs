// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Direct-on-Linux native Android application installer, updater, launcher, uninstaller,
//! and File Explorer thumbnailer backed by `android-translation-layer-neodesk` (`#182`).
//!
//! Runs Android `.apk`/`.xapk`/`.apkm`/`.apks` packages directly as native GTK 4 / Wayland
//! user-space Linux processes — zero second Android OS, zero LXC container, zero network
//! router/bridge, zero privileged daemon, and zero internal translation-layer branding.

use std::fs::{self, File};
use std::io::Read as _;
use std::os::fd::{AsFd, AsRawFd as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gtk::gdk_pixbuf::prelude::PixbufLoaderExt as _;
use neodesk_compat_core::android::{
    AndroidPackageInfo, AndroidPackageKind, extract_package_icon, inspect_apk_permissions, inspect_package,
    is_valid_package_name, render_native_desktop_entry,
};
use neodesk_core::paths::XdgDirs;
use nix::fcntl::{FcntlArg, FdFlag, Flock, FlockArg, fcntl};

/// Installed direct-on-Linux Android runtime binary (`android-translation-layer-neodesk`).
pub const ATL_BIN: &str = "/usr/bin/android-translation-layer";
const BWRAP_BIN: &str = "/usr/bin/bwrap";
const XDG_DBUS_PROXY_BIN: &str = "/usr/bin/xdg-dbus-proxy";
const BSDTAR: &str = "/usr/bin/bsdtar";
const PKEXEC_BIN: &str = "/usr/bin/pkexec";
const NEODESK_HELPER_BIN: &str = "/usr/lib/neodesk/neodesk-helper";
const ATL_PACKAGE_NAME: &str = "android-translation-layer-neodesk";

const SANDBOX_HOME: &str = "/run/neodesk-android";
const SANDBOX_DATA_HOME: &str = "/run/neodesk-android/.local/share";
const SANDBOX_CONFIG_HOME: &str = "/run/neodesk-android/.config";
const SANDBOX_CACHE_HOME: &str = "/run/neodesk-android/.cache";
const SANDBOX_APP_DIR: &str = "/run/neodesk-app";
const SANDBOX_MEDIA_DIR: &str = "/run/neodesk-android/Media";

static INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Read-only host `/etc` entries required for TLS, DNS, fonts, locales, and GPU/GTK drivers
/// inside the per-app Android sandbox (never exposing host `$HOME` or NetworkManager secrets).
const SANDBOX_RO_ETC_PATHS: &[&str] = &[
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/passwd",
    "/etc/group",
    "/etc/localtime",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/fonts",
    "/etc/machine-id",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/vulkan",
    "/etc/OpenCL",
    "/etc/gtk-4.0",
    "/etc/xdg",
    "/etc/speech-dispatcher",
];

/// Whether the direct-on-Linux Android runtime package is installed on this system.
#[must_use]
pub fn is_runtime_available() -> bool {
    Path::new(ATL_BIN).is_file()
}

/// Directory holding installed user APKs (`$XDG_DATA_HOME/android_translation_layer/_installed_apks_`).
#[must_use]
pub fn installed_apks_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("android_translation_layer/_installed_apks_")
}

/// Stored APK path for an installed package ID.
#[must_use]
pub fn installed_apk_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    installed_apks_dir(dirs).join(format!("{package_name}.apk"))
}

/// Companion split-APK directory for `.xapk`/`.apkm`/`.apks` bundles.
#[must_use]
pub fn installed_splits_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    installed_apks_dir(dirs).join(format!("{package_name}.splits"))
}

/// Sorted list of installed companion split `.apk` files for `package_name` (skips symlinks).
#[must_use]
pub fn installed_split_apk_paths(dirs: &XdgDirs, package_name: &str) -> Vec<PathBuf> {
    let splits_dir = installed_splits_dir(dirs, package_name);
    let Ok(entries) = fs::read_dir(&splits_dir) else {
        return Vec::new();
    };
    let mut splits = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p)
            && !meta.file_type().is_symlink()
            && meta.is_file()
            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk"))
        {
            splits.push(p);
        }
    }
    splits.sort();
    splits
}

/// Per-app user data directory managed by ATL (`$XDG_DATA_HOME/android_translation_layer/<pkg>.apk_`).
///
/// Matches pinned upstream ATL's `<data_home>/android_translation_layer/<apk-basename>_` convention.
#[must_use]
pub fn app_data_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("android_translation_layer").join(format!("{package_name}.apk_"))
}

fn legacy_app_data_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("android_translation_layer").join(package_name)
}

/// Per-app ART oat/dalvik cache directory (`$XDG_CACHE_HOME/neodesk/android-art/<pkg>`).
///
/// Keeping ART's compiled boot/dex cache per-app avoids cross-app cache sharing while making
/// subsequent launches near-instant after the first `dex2oat` compilation.
#[must_use]
pub fn app_art_cache_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.cache_home.join("neodesk/android-art").join(package_name)
}

/// Expansion OBB directory for an installed package.
#[must_use]
pub fn app_obb_dir(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("android_translation_layer/obb").join(package_name)
}

/// Extracted PNG icon path for an installed Android app.
#[must_use]
pub fn app_icon_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("icons/neodesk-android").join(format!("{package_name}.png"))
}

/// Native `.desktop` launcher path for an installed Android app.
#[must_use]
pub fn app_desktop_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("applications").join(format!("neodesk-android-{package_name}.desktop"))
}

/// Remove internal runtime / plumbing names so users only ever see clean native OS messages (`R8`).
#[must_use]
pub fn sanitize_runtime_error(raw: &str) -> String {
    let mut cleaned = raw.trim().to_owned();
    if let Some(rest) = cleaned.strip_prefix("neodesk-helper:").map(|s| s.trim().to_owned()) {
        cleaned = rest;
    }
    for (needle, replacement) in [
        ("android-translation-layer-neodesk", "NeoDesk app runtime"),
        ("android-translation-layer", "NeoDesk app runtime"),
        ("android_translation_layer", "NeoDesk app runtime"),
        ("art_standalone", "app runtime"),
        ("bionic_translation", "app runtime"),
        ("WayDroid", "NeoDesk app runtime"),
        ("Waydroid", "NeoDesk app runtime"),
        ("waydroid", "app runtime"),
    ] {
        cleaned = cleaned.replace(needle, replacement);
    }
    if cleaned.is_empty() { "Application setup could not be completed.".to_owned() } else { cleaned }
}

/// Clean any legacy `waydroid.*.desktop` / `Waydroid.desktop` files left behind in a user's
/// `$XDG_DATA_HOME/applications` after upgrading from NeoDesk OS `0.2.11` (`#182`).
pub fn scrub_legacy_android_desktop_leaks(dirs: &XdgDirs) {
    let apps_dir = dirs.data_home.join("applications");
    let mut changed = false;
    if let Ok(entries) = fs::read_dir(&apps_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(fname) = name.to_str() else { continue };
            let lower = fname.to_ascii_lowercase();
            if (lower == "waydroid.desktop" || (lower.starts_with("waydroid.") && lower.ends_with(".desktop")))
                && fs::remove_file(entry.path()).is_ok()
            {
                changed = true;
            }
        }
    }
    if changed {
        refresh_desktop_database(&apps_dir);
    }
}

/// Migrate user-installed APKs from a legacy `0.2.11` `$XDG_DATA_HOME/waydroid/data/app` tree
/// into the direct-on-Linux runtime once on first run, then reclaim the legacy data directory
/// (`~0.6 GB`) and notify the user cleanly (`#182`, Rule R8).
#[must_use]
pub fn migrate_legacy_waydroid_apps(dirs: &XdgDirs) -> usize {
    let marker = dirs.data_home.join("neodesk/android-legacy-migrated");
    if marker.is_file() {
        return 0;
    }
    let legacy_root = dirs.data_home.join("waydroid");
    if !legacy_root.is_dir() {
        return 0;
    }
    let legacy_apps_dir = legacy_root.join("data/app");
    let mut migrated = 0_usize;
    if legacy_apps_dir.is_dir() {
        let mut apks = Vec::new();
        collect_files_with_ext(&legacy_apps_dir, "apk", &mut apks);
        let mut base_apks: Vec<PathBuf> = apks
            .into_iter()
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("base.apk")))
            .collect();
        base_apks.sort();
        for base_apk in base_apks {
            let Ok(info) = inspect_package(&base_apk) else {
                continue;
            };
            if !is_valid_package_name(&info.package_name) || installed_apk_path(dirs, &info.package_name).is_file() {
                continue;
            }
            if install_android_package_only(dirs, &base_apk, &|_| {}).is_ok() {
                // Also copy any sibling split APKs from the legacy package directory.
                if let Some(parent) = base_apk.parent()
                    && let Ok(entries) = fs::read_dir(parent)
                {
                    let splits_dir = installed_splits_dir(dirs, &info.package_name);
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p != base_apk
                            && p.is_file()
                            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk"))
                            && let Some(fname) = p.file_name()
                            && fs::create_dir_all(&splits_dir).is_ok()
                        {
                            let _ = fs::copy(&p, splits_dir.join(fname));
                        }
                    }
                }
                migrated += 1;
            }
        }
    }
    let _ = fs::remove_dir_all(&legacy_root);
    if let Some(parent) = marker.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&marker, format!("migrated={migrated}\n"));
    scrub_legacy_android_desktop_leaks(dirs);
    if migrated > 0 {
        let summary = if migrated == 1 {
            "1 mobile app was moved to the updated runtime.".to_owned()
        } else {
            format!("{migrated} mobile apps were moved to the updated runtime.")
        };
        send_desktop_notification("Mobile Apps Updated", &summary);
    }
    migrated
}

fn send_desktop_notification(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["--app-name=NeoDesk", "--icon=dialog-information", "--", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn refresh_desktop_database(apps_dir: &Path) {
    let _ = Command::new("update-desktop-database")
        .arg("-q")
        .arg(apps_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn check_android_web_filter_allowed() -> Result<(), String> {
    let policy = neodesk_core::restrictions::AccountRestrictions::load_current_user();
    if policy.web_filter_active() {
        return Err("Mobile apps are disabled while website filtering is active on this account.".to_owned());
    }
    Ok(())
}

fn safe_extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|err| format!("Could not create staging folder: {err}"))?;
    let output = Command::new(BSDTAR)
        .args(["-xf"])
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| format!("Could not unpack application archive: {err}"))?;
    if !output.status.success() {
        return Err(format!("Could not unpack {}.", archive.display()));
    }
    Ok(())
}

fn pick_base_apk(extracted_apks: &[PathBuf], package_name: &str) -> Option<PathBuf> {
    let pkg_apk = format!("{package_name}.apk");
    for candidate in extracted_apks {
        if let Some(name) = candidate.file_name().and_then(|n| n.to_str())
            && (name.eq_ignore_ascii_case("base.apk") || name.eq_ignore_ascii_case(&pkg_apk))
        {
            return Some(candidate.clone());
        }
    }
    // Prefer an APK whose name does not start with `config.` or `split_config.`.
    for candidate in extracted_apks {
        if let Some(name) = candidate.file_name().and_then(|n| n.to_str()) {
            let low = name.to_ascii_lowercase();
            if !low.starts_with("config.") && !low.starts_with("split_config.") {
                return Some(candidate.clone());
            }
        }
    }
    extracted_apks.first().cloned()
}

fn collect_files_with_ext(root: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_with_ext(&p, ext, out);
        } else if meta.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
            out.push(p);
        }
    }
}

/// Convert any extracted raster icon (including `.webp`) into a clean PNG at `dest_png` so
/// GTK 4, File Explorer, and launcher menus display it uniformly.
fn write_normalized_icon(source_pkg: &Path, dest_png: &Path) -> Option<PathBuf> {
    let raw_tmp = dest_png.with_extension("raw.tmp");
    if extract_package_icon(source_pkg, &raw_tmp).is_err() {
        return None;
    }
    let bytes = fs::read(&raw_tmp).ok()?;
    let _ = fs::remove_file(&raw_tmp);
    if let Some(parent) = dest_png.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // Fast path: already a PNG.
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if fs::write(dest_png, &bytes).is_ok() {
            return Some(dest_png.to_path_buf());
        }
        return None;
    }
    // Decode WebP / JPEG via GdkPixbuf and save as standard PNG.
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    if loader.write(&bytes).is_ok()
        && loader.close().is_ok()
        && let Some(pb) = loader.pixbuf()
        && pb.savev(dest_png, "png", &[]).is_ok()
    {
        return Some(dest_png.to_path_buf());
    }
    None
}

/// Install or update an `.apk`, `.xapk`, `.apkm`, or `.apks` package natively without launching it.
///
/// Updates replace the stored APK, splits, OBBs, icon, and `.desktop` launcher cleanly while
/// preserving the user's existing app data under `$XDG_DATA_HOME/android_translation_layer/<pkg>`.
///
/// # Errors
/// Returns a clean user-facing error if inspection or installation fails.
pub fn install_android_package_only(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    check_android_web_filter_allowed()?;
    scrub_legacy_android_desktop_leaks(dirs);

    on_status("Inspecting application package…");
    let info = inspect_package(package_path)?;
    if !is_valid_package_name(&info.package_name) {
        return Err(format!("Invalid package identifier '{}'.", info.package_name));
    }

    on_status(&format!("Installing {}…", info.app_name));
    let store_dir = installed_apks_dir(dirs);
    fs::create_dir_all(&store_dir).map_err(|err| format!("Could not prepare app storage: {err}"))?;
    let dest_apk = installed_apk_path(dirs, &info.package_name);
    let splits_dir = installed_splits_dir(dirs, &info.package_name);

    let icon_source_path: PathBuf = match info.kind {
        AndroidPackageKind::Apk => {
            let tmp_apk = dest_apk.with_extension("apk.tmp");
            fs::copy(package_path, &tmp_apk).map_err(|err| format!("Could not install application: {err}"))?;
            fs::rename(&tmp_apk, &dest_apk).map_err(|err| format!("Could not finalize application: {err}"))?;
            let _ = fs::remove_dir_all(&splits_dir);
            dest_apk.clone()
        }
        AndroidPackageKind::Xapk | AndroidPackageKind::Apkm | AndroidPackageKind::Apks => {
            let stage = dirs.cache_home.join(format!("neodesk/apk-stage-{}-{}", info.package_name, std::process::id()));
            let _ = fs::remove_dir_all(&stage);
            safe_extract_archive(package_path, &stage)?;

            let mut extracted_apks = Vec::new();
            collect_files_with_ext(&stage, "apk", &mut extracted_apks);
            extracted_apks.sort();
            let base_apk = pick_base_apk(&extracted_apks, &info.package_name).ok_or_else(|| {
                let _ = fs::remove_dir_all(&stage);
                format!("No installable APK found inside {}.", package_path.display())
            })?;

            let tmp_apk = dest_apk.with_extension("apk.tmp");
            fs::copy(&base_apk, &tmp_apk).map_err(|err| {
                let _ = fs::remove_dir_all(&stage);
                format!("Could not install base APK: {err}")
            })?;
            fs::rename(&tmp_apk, &dest_apk).map_err(|err| {
                let _ = fs::remove_dir_all(&stage);
                format!("Could not finalize base APK: {err}")
            })?;

            let _ = fs::remove_dir_all(&splits_dir);
            let companion_splits: Vec<&PathBuf> = extracted_apks.iter().filter(|p| *p != &base_apk).collect();
            if !companion_splits.is_empty() {
                fs::create_dir_all(&splits_dir).map_err(|err| {
                    let _ = fs::remove_file(&dest_apk);
                    let _ = fs::remove_dir_all(&stage);
                    format!("Could not prepare split application folder: {err}")
                })?;
                for split in companion_splits {
                    if let Some(fname) = split.file_name() {
                        fs::copy(split, splits_dir.join(fname)).map_err(|err| {
                            let _ = fs::remove_file(&dest_apk);
                            let _ = fs::remove_dir_all(&splits_dir);
                            let _ = fs::remove_dir_all(&stage);
                            format!("Could not install companion application file: {err}")
                        })?;
                    }
                }
            }

            let mut obbs = Vec::new();
            collect_files_with_ext(&stage, "obb", &mut obbs);
            if !obbs.is_empty() {
                let obb_dest = app_obb_dir(dirs, &info.package_name);
                fs::create_dir_all(&obb_dest).map_err(|err| {
                    let _ = fs::remove_file(&dest_apk);
                    let _ = fs::remove_dir_all(&splits_dir);
                    let _ = fs::remove_dir_all(&stage);
                    format!("Could not prepare expansion data folder: {err}")
                })?;
                for obb in obbs {
                    if let Some(fname) = obb.file_name() {
                        fs::copy(&obb, obb_dest.join(fname)).map_err(|err| {
                            let _ = fs::remove_file(&dest_apk);
                            let _ = fs::remove_dir_all(&splits_dir);
                            let _ = fs::remove_dir_all(&obb_dest);
                            let _ = fs::remove_dir_all(&stage);
                            format!("Could not install expansion data file: {err}")
                        })?;
                    }
                }
            }
            let _ = fs::remove_dir_all(&stage);
            if extract_package_icon(package_path, &dirs.cache_home.join("neodesk/icon-probe.tmp")).is_ok() {
                let _ = fs::remove_file(dirs.cache_home.join("neodesk/icon-probe.tmp"));
                package_path.to_path_buf()
            } else {
                dest_apk.clone()
            }
        }
    };

    let icon_dest = app_icon_path(dirs, &info.package_name);
    let icon_opt = write_normalized_icon(&icon_source_path, &icon_dest);

    let apps_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&apps_dir).map_err(|err| format!("Could not prepare launcher folder: {err}"))?;
    let desktop_path = app_desktop_path(dirs, &info.package_name);
    let desktop_text = render_native_desktop_entry(&info.app_name, &info.package_name, icon_opt.as_deref());
    fs::write(&desktop_path, desktop_text).map_err(|err| format!("Could not register app launcher: {err}"))?;
    refresh_desktop_database(&apps_dir);

    on_status(&format!("{} is ready.", info.app_name));
    Ok(info)
}

/// Install an Android package and launch it directly as a native Wayland window.
///
/// # Errors
/// Returns a clean user-facing error if installation or launch fails.
pub fn install_android_package(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    let info = install_android_package_only(dirs, package_path, on_status)?;
    on_status(&format!("Opening {}…", info.app_name));
    launch_android_app(dirs, &info.package_name)?;
    Ok(info)
}

/// Install the direct-on-Linux mobile app runtime automatically via Polkit-authorized
/// `neodesk-helper` on package-only Arch installations where it is not yet present.
fn ensure_android_runtime_available(on_status: &dyn Fn(&str)) -> Result<(), String> {
    if is_runtime_available() {
        return Ok(());
    }
    if Path::new(PKEXEC_BIN).is_file() && Path::new(NEODESK_HELPER_BIN).is_file() {
        on_status("Installing mobile app runtime…");
        let status = Command::new(PKEXEC_BIN)
            .args([NEODESK_HELPER_BIN, "install-package", ATL_PACKAGE_NAME])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if status.is_ok_and(|s| s.success()) && is_runtime_available() {
            return Ok(());
        }
    }
    Err("The NeoDesk mobile app runtime is not installed on this system.".to_owned())
}

struct PortalProxySession {
    flatpak_dir: PathBuf,
    info_path: PathBuf,
    bwrapinfo_file: File,
    proxy_sock: PathBuf,
    app_sync: UnixStream,
    proxy_child: Child,
}

fn clear_cloexec<F: AsFd>(fd: &F) -> Result<(), String> {
    fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty()))
        .map(|_| ())
        .map_err(|err| format!("Could not configure sandbox descriptor: {err}"))
}

fn resolve_host_session_bus(dirs: &XdgDirs) -> Option<String> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !addr.trim().is_empty()
    {
        return Some(addr);
    }
    let rt = dirs.runtime_dir.as_deref()?;
    let default_sock = rt.join("bus");
    default_sock.exists().then(|| format!("unix:path={}", default_sock.display()))
}

/// Start a Flatpak-style filtered `xdg-dbus-proxy` inside its own minimal `bwrap` with
/// `/.flatpak-info` so `xdg-desktop-portal` honors `OpenURI`, `Settings`, `Notification`, and
/// `FileChooser` (via `xdg-document-portal`) while blocking every host D-Bus service (`#182`).
fn start_portal_proxy(dirs: &XdgDirs, package_name: &str) -> Option<PortalProxySession> {
    if !Path::new(XDG_DBUS_PROXY_BIN).is_file() || !Path::new(BWRAP_BIN).is_file() {
        return None;
    }
    let rt = dirs.runtime_dir.as_deref()?;
    let host_bus = resolve_host_session_bus(dirs)?;
    let seq = INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let instance_id = format!("neodesk-android-{}-{seq}", std::process::id());
    let flatpak_dir = rt.join(".flatpak").join(&instance_id);
    if fs::create_dir_all(&flatpak_dir).is_err() {
        return None;
    }
    let _ = fs::set_permissions(&flatpak_dir, fs::Permissions::from_mode(0o700));
    let info_path = flatpak_dir.join("info");
    let info_body = format!("[Application]\nname={package_name}\n\n[Instance]\ninstance-id={instance_id}\n");
    if fs::write(&info_path, info_body).is_err() {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    }
    let _ = fs::set_permissions(&info_path, fs::Permissions::from_mode(0o600));
    let bwrapinfo_path = flatpak_dir.join("bwrapinfo.json");
    let Ok(bwrapinfo_file) = File::create(&bwrapinfo_path) else {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    };
    let _ = fs::set_permissions(&bwrapinfo_path, fs::Permissions::from_mode(0o600));
    let proxy_sock = flatpak_dir.join("bus");

    let Ok((proxy_sync, mut app_sync)) = UnixStream::pair() else {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    };
    if clear_cloexec(&proxy_sync).is_err() {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    }
    let mut proxy_cmd = Command::new(BWRAP_BIN);
    proxy_cmd
        .args([
            "--die-with-parent",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/bin",
            "/sbin",
            "--ro-bind-try",
            "/etc",
            "/etc",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--bind",
        ])
        .arg(rt)
        .arg(rt)
        .arg("--ro-bind")
        .arg(&info_path)
        .arg("/.flatpak-info")
        .args(["--", XDG_DBUS_PROXY_BIN, &host_bus])
        .arg(&proxy_sock)
        .args([
            &format!("--fd={}", proxy_sync.as_raw_fd()),
            "--filter",
            "--talk=org.freedesktop.portal.*",
            "--talk=org.freedesktop.Notifications",
            &format!("--own={package_name}"),
            &format!("--own=org.mpris.MediaPlayer2.{package_name}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let Ok(mut proxy_child) = proxy_cmd.spawn() else {
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    };
    drop(proxy_sync);

    let _ = app_sync.set_read_timeout(Some(Duration::from_secs(3)));
    let mut ready = [0_u8; 1];
    if app_sync.read_exact(&mut ready).is_err() || !proxy_sock.exists() {
        let _ = proxy_child.kill();
        let _ = proxy_child.wait();
        let _ = fs::remove_dir_all(&flatpak_dir);
        return None;
    }

    Some(PortalProxySession { flatpak_dir, info_path, bwrapinfo_file, proxy_sock, app_sync, proxy_child })
}

struct MediaFolderAccess {
    pictures: bool,
    music: bool,
    videos: bool,
}

fn media_access_from_permissions(permissions: &[String]) -> MediaFolderAccess {
    let has = |name: &str| permissions.iter().any(|p| p == name);
    let legacy = has("android.permission.READ_EXTERNAL_STORAGE") || has("android.permission.MANAGE_EXTERNAL_STORAGE");
    MediaFolderAccess {
        pictures: legacy || has("android.permission.READ_MEDIA_IMAGES"),
        music: legacy || has("android.permission.READ_MEDIA_AUDIO"),
        videos: legacy || has("android.permission.READ_MEDIA_VIDEO"),
    }
}

/// Build the per-app `bubblewrap` (`bwrap`) sandbox command for launching an Android APK and any
/// companion split APKs directly via ATL without exposing host `$HOME`, `~/.ssh`, `~/.gnupg`,
/// other Android apps' data, X11, or the raw session D-Bus.
#[allow(clippy::too_many_lines)]
fn build_atl_sandbox_command(
    dirs: &XdgDirs,
    package_name: &str,
    apk_path: &Path,
    split_apks: &[PathBuf],
    wayland_display: Option<&str>,
    portal: Option<&PortalProxySession>,
    permissions: &[String],
) -> Result<Command, String> {
    if !Path::new(BWRAP_BIN).is_file() {
        return Err("App sandboxing support (bubblewrap) is required to run mobile apps.".to_owned());
    }
    let host_data_dir = app_data_dir(dirs, package_name);
    fs::create_dir_all(&host_data_dir).map_err(|err| format!("Could not prepare app data storage: {err}"))?;
    let host_art_cache = app_art_cache_dir(dirs, package_name);
    fs::create_dir_all(&host_art_cache).map_err(|err| format!("Could not prepare app cache storage: {err}"))?;

    let uid = nix::unistd::Uid::current().as_raw();
    let sandbox_runtime = format!("/run/user/{uid}");
    let sandbox_data_root = format!("{SANDBOX_DATA_HOME}/android_translation_layer");
    let sandbox_app_data = format!("{sandbox_data_root}/{package_name}.apk_");
    let sandbox_art_cache = format!("{SANDBOX_HOME}/.cache/art");
    let sandbox_base_apk = format!("{SANDBOX_APP_DIR}/{package_name}.apk");

    let mut cmd = Command::new(BWRAP_BIN);
    cmd.args([
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-uts",
        "--unshare-ipc",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/dev/shm",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/home",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/bin",
        "/sbin",
        "--symlink",
        "usr/bin",
        "/system/bin",
        "--ro-bind-try",
        "/var/cache/fontconfig",
        "/var/cache/fontconfig",
        "--ro-bind-try",
        "/sys/dev/char",
        "/sys/dev/char",
        "--ro-bind-try",
        "/sys/devices",
        "/sys/devices",
        "--dev-bind-try",
        "/dev/dri",
        "/dev/dri",
    ]);

    for etc_path in SANDBOX_RO_ETC_PATHS {
        cmd.args(["--ro-bind-try", etc_path, etc_path]);
    }

    // Isolated per-app home, ART dalvik-cache, and persistent app data directory (never exposes
    // host `$HOME` or sibling Android apps).
    cmd.args(["--tmpfs", SANDBOX_HOME, "--dir", SANDBOX_CONFIG_HOME, "--dir", &sandbox_art_cache, "--bind"])
        .arg(&host_art_cache)
        .arg(&sandbox_art_cache)
        .args(["--dir", &sandbox_data_root, "--bind"])
        .arg(&host_data_dir)
        .arg(&sandbox_app_data);

    // Expose only NeoDesk's theme config and GTK 4 appearance settings read-only so Android apps
    // follow the user's selected desktop theme and crisp font rendering (never host secrets).
    let neodesk_config = dirs.config_file();
    if neodesk_config.is_file() {
        let sandbox_neodesk_cfg_dir = format!("{SANDBOX_CONFIG_HOME}/neodesk");
        cmd.args(["--dir", &sandbox_neodesk_cfg_dir, "--ro-bind"])
            .arg(&neodesk_config)
            .arg(format!("{sandbox_neodesk_cfg_dir}/config.toml"));
    }
    let gtk4_cfg_dir = dirs.config_home.join("gtk-4.0");
    if gtk4_cfg_dir.is_dir() {
        cmd.args(["--ro-bind"]).arg(&gtk4_cfg_dir).arg(format!("{SANDBOX_CONFIG_HOME}/gtk-4.0"));
    }

    // Expose user Pictures/Music/Videos read-only ONLY to apps whose manifest declares media access.
    let media_access = media_access_from_permissions(permissions);
    if media_access.pictures || media_access.music || media_access.videos {
        cmd.args(["--dir", SANDBOX_MEDIA_DIR]);
        if media_access.pictures {
            let pic_dir = dirs.home.join("Pictures");
            if pic_dir.is_dir() {
                cmd.args(["--ro-bind"]).arg(&pic_dir).arg(format!("{SANDBOX_MEDIA_DIR}/Pictures"));
            }
        }
        if media_access.music {
            let mus_dir = dirs.home.join("Music");
            if mus_dir.is_dir() {
                cmd.args(["--ro-bind"]).arg(&mus_dir).arg(format!("{SANDBOX_MEDIA_DIR}/Music"));
            }
        }
        if media_access.videos {
            let vid_dir = dirs.home.join("Videos");
            if vid_dir.is_dir() {
                cmd.args(["--ro-bind"]).arg(&vid_dir).arg(format!("{SANDBOX_MEDIA_DIR}/Videos"));
            }
        }
    }

    let host_obb_dir = app_obb_dir(dirs, package_name);
    if host_obb_dir.is_dir() {
        let sandbox_obb_parent = format!("{sandbox_data_root}/obb");
        let sandbox_obb = format!("{sandbox_obb_parent}/{package_name}");
        cmd.args(["--dir", &sandbox_obb_parent, "--ro-bind"]).arg(&host_obb_dir).arg(&sandbox_obb);
    }

    // Bind ONLY this app's base APK and companion split APKs read-only.
    cmd.args(["--dir", SANDBOX_APP_DIR, "--ro-bind"]).arg(apk_path).arg(&sandbox_base_apk);
    let mut sandbox_split_args = Vec::with_capacity(split_apks.len());
    if !split_apks.is_empty() {
        let sandbox_splits_dir = format!("{SANDBOX_APP_DIR}/splits");
        cmd.args(["--dir", &sandbox_splits_dir]);
        for (idx, split) in split_apks.iter().enumerate() {
            let fname = split
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.contains('/') && !n.contains(".."))
                .map_or_else(|| format!("split-{idx}.apk"), str::to_owned);
            let sandbox_split = format!("{sandbox_splits_dir}/{fname}");
            cmd.arg("--ro-bind").arg(split).arg(&sandbox_split);
            sandbox_split_args.push(sandbox_split);
        }
    }

    // Bind ONLY Wayland, PipeWire/PulseAudio, Speech Dispatcher, and (when active) the filtered
    // portal D-Bus proxy + per-app document-portal mount (never the raw host session D-Bus or X11).
    cmd.args(["--dir", &sandbox_runtime]);
    if let Some(rt) = dirs.runtime_dir.as_deref() {
        if let Some(wd) = wayland_display.filter(|s| !s.is_empty() && !s.contains('/')) {
            let host_wl = rt.join(wd);
            if host_wl.exists() {
                cmd.arg("--bind").arg(&host_wl).arg(format!("{sandbox_runtime}/{wd}"));
                cmd.args(["--setenv", "WAYLAND_DISPLAY", wd]);
            }
        }
        let host_pw = rt.join("pipewire-0");
        if host_pw.exists() {
            cmd.arg("--bind").arg(&host_pw).arg(format!("{sandbox_runtime}/pipewire-0"));
        }
        let host_pulse = rt.join("pulse/native");
        if host_pulse.exists() {
            let sandbox_pulse_dir = format!("{sandbox_runtime}/pulse");
            cmd.args(["--dir", &sandbox_pulse_dir, "--bind"])
                .arg(&host_pulse)
                .arg(format!("{sandbox_pulse_dir}/native"));
        }
        let host_spd = rt.join("speech-dispatcher");
        if host_spd.exists() {
            cmd.arg("--bind").arg(&host_spd).arg(format!("{sandbox_runtime}/speech-dispatcher"));
        }
        if let Some(p) = portal {
            let doc_by_app = rt.join("doc/by-app").join(package_name);
            if doc_by_app.is_dir() {
                cmd.arg("--bind").arg(&doc_by_app).arg(format!("{sandbox_runtime}/doc"));
            }
            let _ = p;
        }
    }

    if let Some(p) = portal {
        cmd.arg("--info-fd")
            .arg(p.bwrapinfo_file.as_raw_fd().to_string())
            .arg("--ro-bind")
            .arg(&p.info_path)
            .arg("/.flatpak-info")
            .arg("--bind")
            .arg(&p.proxy_sock)
            .arg(format!("{sandbox_runtime}/bus"))
            .args([
                "--setenv",
                "DBUS_SESSION_BUS_ADDRESS",
                &format!("unix:path={sandbox_runtime}/bus"),
                "--setenv",
                "GTK_USE_PORTAL",
                "1",
            ]);
    } else {
        cmd.args(["--unsetenv", "DBUS_SESSION_BUS_ADDRESS"]);
    }

    cmd.args([
        "--setenv",
        "HOME",
        SANDBOX_HOME,
        "--setenv",
        "XDG_DATA_HOME",
        SANDBOX_DATA_HOME,
        "--setenv",
        "XDG_CONFIG_HOME",
        SANDBOX_CONFIG_HOME,
        "--setenv",
        "XDG_CACHE_HOME",
        SANDBOX_CACHE_HOME,
        "--setenv",
        "XDG_RUNTIME_DIR",
        &sandbox_runtime,
        "--setenv",
        "GIO_USE_NETWORK_MONITOR",
        "netlink",
        "--setenv",
        "GLYCIN_DISABLE_SANDBOX",
        "1",
        "--unsetenv",
        "DISPLAY",
        "--unsetenv",
        "XAUTHORITY",
        "--",
        ATL_BIN,
        "--gapplication-app-id",
        package_name,
        &sandbox_base_apk,
    ]);
    for split_arg in &sandbox_split_args {
        cmd.arg(split_arg);
    }
    // Inherit stderr in `--launch-android` so terminal invocations and journald capture diagnostics;
    // GUI launches via `launch_android_app()` redirect the supervisor process's stdio to null.
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    Ok(cmd)
}

fn app_lock_path(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    let base = dirs.runtime_dir.clone().unwrap_or_else(|| dirs.cache_home.join("neodesk"));
    base.join(format!("neodesk-android-lock-{package_name}.lock"))
}

fn try_focus_running_android_window(package_name: &str) -> bool {
    let backend = neodesk_core::compositor::active_backend();
    let Ok(windows) = backend.windows() else {
        return false;
    };
    let Some(win) = windows
        .iter()
        .find(|w| w.wm_class.eq_ignore_ascii_case(package_name) || w.initial_class.eq_ignore_ascii_case(package_name))
    else {
        return false;
    };
    let _ = backend.restore_window(win);
    backend.focus_window(win).is_ok()
}

fn resolve_display_name(dirs: &XdgDirs, package_name: &str) -> String {
    let desktop = app_desktop_path(dirs, package_name);
    if let Ok(content) = fs::read_to_string(&desktop) {
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("Name=")
                && !val.trim().is_empty()
            {
                return val.trim().to_owned();
            }
        }
    }
    package_name.rsplit('.').next().map_or_else(|| "Application".to_owned(), str::to_owned)
}

/// Launch an installed Android app in a detached supervised process (`neodesk-compat --launch-android`).
///
/// # Errors
/// Returns a clean user-facing error if the package ID is invalid, not installed, or cannot spawn.
pub fn launch_android_app(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    check_android_web_filter_allowed()?;
    if !is_valid_package_name(package_name) {
        return Err(format!("Invalid package identifier '{package_name}'."));
    }
    ensure_android_runtime_available(&|_| {})?;
    if !installed_apk_path(dirs, package_name).is_file() {
        return Err(format!("Application '{package_name}' is not installed."));
    }
    if try_focus_running_android_window(package_name) {
        return Ok(());
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/bin/neodesk-compat"));
    let _child = Command::new(exe)
        .args(["--launch-android", package_name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| sanitize_runtime_error(&format!("Could not start application: {err}")))?;
    Ok(())
}

/// Run an installed Android app inside its isolated Flatpak-grade portal sandbox, keeping a
/// single-instance exclusive lock, cleaning up proxy state on exit, and notifying the user cleanly
/// if the app closes unexpectedly (`#182`, Rule R8).
///
/// # Errors
/// Returns a clean user-facing error if validation or launch fails.
pub fn launch_android_app_supervised(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    check_android_web_filter_allowed()?;
    if !is_valid_package_name(package_name) {
        return Err(format!("Invalid package identifier '{package_name}'."));
    }
    ensure_android_runtime_available(&|_| {})?;
    let apk_path = installed_apk_path(dirs, package_name);
    if !apk_path.is_file() {
        return Err(format!("Application '{package_name}' is not installed."));
    }

    // Single-instance guard: never run two processes concurrently against the same writable data dir.
    let lock_path = app_lock_path(dirs, package_name);
    if let Some(parent) = lock_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let lock_file = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|err| format!("Could not prepare application lock: {err}"))?;
    let Ok(_lock_guard) = Flock::lock(lock_file, FlockArg::LockExclusiveNonblock) else {
        let _ = try_focus_running_android_window(package_name);
        return Ok(());
    };

    let split_apks = installed_split_apk_paths(dirs, package_name);
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let permissions = inspect_apk_permissions(&apk_path);
    let mut portal = start_portal_proxy(dirs, package_name);
    if let Some(ref p) = portal {
        let _ = clear_cloexec(&p.bwrapinfo_file);
        let _ = clear_cloexec(&p.app_sync);
    }

    let mut cmd = build_atl_sandbox_command(
        dirs,
        package_name,
        &apk_path,
        &split_apks,
        wayland_display.as_deref(),
        portal.as_ref(),
        &permissions,
    )?;
    let mut child =
        cmd.spawn().map_err(|err| sanitize_runtime_error(&format!("Could not start application: {err}")))?;
    // Drop parent copies of the inherited fds so `xdg-dbus-proxy` exits the instant `bwrap` exits.
    let proxy_cleanup = portal.take().map(|p| (p.proxy_child, p.flatpak_dir));
    let status = child.wait();
    if let Some((mut proxy_child, flatpak_dir)) = proxy_cleanup {
        let _ = proxy_child.wait();
        let _ = fs::remove_dir_all(&flatpak_dir);
    }
    if let Ok(st) = status {
        let killed_by_term = matches!(st.signal(), Some(libc_sig) if libc_sig == 15 || libc_sig == 2);
        if !st.success() && !killed_by_term {
            let app_name = resolve_display_name(dirs, package_name);
            send_desktop_notification(&app_name, &format!("{app_name} closed unexpectedly."));
        }
    }
    Ok(())
}

/// Uninstall an Android app cleanly, removing its stored APK, split APKs, OBBs, user data
/// (`<pkg>.apk_` and any legacy `<pkg>` directory), extracted icon, and native `.desktop` launcher.
///
/// # Errors
/// Returns a clean user-facing error if the package identifier is invalid.
pub fn uninstall_android_app(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    if !is_valid_package_name(package_name) {
        return Err(format!("Invalid package identifier '{package_name}'."));
    }
    let apk_path = installed_apk_path(dirs, package_name);
    let splits_dir = installed_splits_dir(dirs, package_name);
    let data_dir = app_data_dir(dirs, package_name);
    let legacy_data_dir = legacy_app_data_dir(dirs, package_name);
    let art_cache_dir = app_art_cache_dir(dirs, package_name);
    let obb_dir = app_obb_dir(dirs, package_name);
    let icon_path = app_icon_path(dirs, package_name);
    let desktop_path = app_desktop_path(dirs, package_name);

    for f in [&apk_path, &icon_path, &desktop_path] {
        if f.exists() {
            let _ = fs::remove_file(f);
        }
    }
    for d in [&splits_dir, &data_dir, &legacy_data_dir, &art_cache_dir, &obb_dir] {
        if d.is_dir() {
            let _ = fs::remove_dir_all(d);
        }
    }
    refresh_desktop_database(&dirs.data_home.join("applications"));
    Ok(())
}

/// Extract an `.apk`/`.xapk`/`.apkm`/`.apks` icon thumbnail into `output` (used by File Explorer).
///
/// # Errors
/// Returns an error if no raster icon exists or image decoding/scaling fails.
pub fn extract_apk_thumbnail(input: &Path, output: &Path, max_size: Option<i32>) -> Result<(), String> {
    let raw_tmp = output.with_extension("apkthumb.tmp");
    extract_package_icon(input, &raw_tmp)?;
    let bytes = fs::read(&raw_tmp).map_err(|err| format!("read extracted icon: {err}"))?;
    let _ = fs::remove_file(&raw_tmp);
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    loader.write(&bytes).map_err(|err| format!("decode icon: {err}"))?;
    loader.close().map_err(|err| format!("finalize icon: {err}"))?;
    let mut pb = loader.pixbuf().ok_or_else(|| "decoded icon was empty".to_owned())?;
    if let Some(limit) = max_size
        && limit > 0
        && (pb.width() > limit || pb.height() > limit)
    {
        let scale = f64::from(limit) / f64::from(pb.width().max(pb.height()));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let nw = (f64::from(pb.width()) * scale).round().max(1.0) as i32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let nh = (f64::from(pb.height()) * scale).round().max(1.0) as i32;
        if let Some(scaled) = pb.scale_simple(nw, nh, gtk::gdk_pixbuf::InterpType::Bilinear) {
            pb = scaled;
        }
    }
    if let Some(parent) = output.parent() {
        let _ = fs::create_dir_all(parent);
    }
    pb.savev(output, "png", &[]).map_err(|err| format!("save PNG thumbnail: {err}"))?;
    Ok(())
}

/// One installed native Android application registered in `$XDG_DATA_HOME/applications`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAndroidApp {
    /// Android package ID (e.g. `com.beemdevelopment.aegis`).
    pub package_name: String,
    /// Human-readable display name.
    pub name: String,
    /// Path to extracted PNG icon (if present).
    pub icon_path: Option<PathBuf>,
    /// Path to native `.desktop` launcher.
    pub desktop_path: PathBuf,
}

/// Convert installed Android apps into JSON for `--list-android`.
#[must_use]
pub fn installed_android_to_json(apps: &[InstalledAndroidApp]) -> serde_json::Value {
    serde_json::Value::Array(
        apps.iter()
            .map(|a| {
                serde_json::json!({
                    "package_name": a.package_name,
                    "name": a.name,
                    "icon_path": a.icon_path.as_ref().map(|p| p.display().to_string()),
                    "desktop_path": a.desktop_path.display().to_string(),
                })
            })
            .collect(),
    )
}

/// List all natively installed Android apps from `$XDG_DATA_HOME/applications/neodesk-android-*.desktop`.
#[must_use]
pub fn list_installed_android_apps(dirs: &XdgDirs) -> Vec<InstalledAndroidApp> {
    let apps_dir = dirs.data_home.join("applications");
    let Ok(entries) = fs::read_dir(&apps_dir) else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(pkg) = fname.strip_prefix("neodesk-android-").and_then(|s| s.strip_suffix(".desktop")) else {
            continue;
        };
        if !is_valid_package_name(pkg) {
            continue;
        }
        if !installed_apk_path(dirs, pkg).is_file() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else { continue };
        let mut name = pkg.to_owned();
        let mut icon_path = None;
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("Name=")
                && !val.trim().is_empty()
            {
                val.trim().clone_into(&mut name);
            } else if let Some(val) = line.strip_prefix("Icon=") {
                let p = PathBuf::from(val.trim());
                if p.is_file() {
                    icon_path = Some(p);
                }
            }
        }
        apps.push(InstalledAndroidApp { package_name: pkg.to_owned(), name, icon_path, desktop_path: path });
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dirs(tag: &str) -> XdgDirs {
        let root = std::env::temp_dir().join(format!("neodesk-atl-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("mkdir");
        XdgDirs {
            home: root.clone(),
            config_home: root.join("config"),
            data_home: root.join("data"),
            cache_home: root.join("cache"),
            state_home: root.join("state"),
            runtime_dir: Some(root.join("run")),
        }
    }

    #[test]
    fn sanitize_runtime_error_strips_internal_layer_names() {
        assert_eq!(
            sanitize_runtime_error("android-translation-layer failed to start"),
            "NeoDesk app runtime failed to start"
        );
        assert_eq!(sanitize_runtime_error("Waydroid container crashed"), "NeoDesk app runtime container crashed");
        assert_eq!(sanitize_runtime_error("   "), "Application setup could not be completed.");
    }

    #[test]
    fn scrub_legacy_desktop_leaks_removes_only_waydroid_entries() {
        let dirs = temp_dirs("scrub");
        let apps = dirs.data_home.join("applications");
        fs::create_dir_all(&apps).expect("mkdir");
        let wd = apps.join("waydroid.com.example.app.desktop");
        let wd_main = apps.join("Waydroid.desktop");
        let native = apps.join("neodesk-android-com.example.app.desktop");
        fs::write(&wd, "[Desktop Entry]\n").expect("w1");
        fs::write(&wd_main, "[Desktop Entry]\n").expect("w2");
        fs::write(&native, "[Desktop Entry]\n").expect("w3");

        scrub_legacy_android_desktop_leaks(&dirs);

        assert!(!wd.exists());
        assert!(!wd_main.exists());
        assert!(native.exists());
        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn install_update_list_and_uninstall_preserve_data_on_update_and_clean_on_uninstall() {
        let dirs = temp_dirs("lifecycle");
        // Build a minimal stored ZIP APK with AndroidManifest.xml + 1x1 PNG icon.
        let apk_v1 = dirs.home.join("demo-v1.apk");
        {
            let tmp_src = dirs.home.join("src");
            fs::create_dir_all(tmp_src.join("res/mipmap-xxxhdpi")).expect("mkdir");
            // Minimal valid 1x1 transparent PNG
            let png: &[u8] = &[
                0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', 0x00,
                0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00,
                0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01,
                0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
            ];
            fs::write(tmp_src.join("res/mipmap-xxxhdpi/ic_launcher.png"), png).expect("png");
            let st = Command::new(BSDTAR)
                .args(["--format", "zip", "-cf"])
                .arg(&apk_v1)
                .args(["-C"])
                .arg(&tmp_src)
                .arg("res")
                .status()
                .expect("zip apk");
            assert!(st.success());
        }
        assert!(fs::metadata(&apk_v1).expect("apk metadata").len() > 0);

        let info = install_android_package_only(&dirs, &apk_v1, &|_| {}).expect("install v1");
        assert!(installed_apk_path(&dirs, &info.package_name).is_file());
        assert!(app_desktop_path(&dirs, &info.package_name).is_file());
        assert!(app_icon_path(&dirs, &info.package_name).is_file());

        let desktop = fs::read_to_string(app_desktop_path(&dirs, &info.package_name)).expect("read desktop");
        assert!(desktop.contains(&format!("StartupWMClass={}", info.package_name)));
        assert!(!desktop.to_ascii_lowercase().contains("waydroid"));

        // Seed user data under the pinned ATL `<pkg>.apk_` directory (and a legacy `<pkg>` dir)
        // and update the package — user data MUST survive an update.
        let user_data = app_data_dir(&dirs, &info.package_name);
        assert!(user_data.file_name().is_some_and(|n| n == format!("{}.apk_", info.package_name).as_str()));
        let legacy_data = legacy_app_data_dir(&dirs, &info.package_name);
        fs::create_dir_all(&user_data).expect("mkdir data");
        fs::create_dir_all(&legacy_data).expect("mkdir legacy");
        fs::write(user_data.join("prefs.xml"), "<map/>").expect("write prefs");
        let _ = install_android_package_only(&dirs, &apk_v1, &|_| {}).expect("update v2");
        assert!(user_data.join("prefs.xml").is_file());

        let listed = list_installed_android_apps(&dirs);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].package_name, info.package_name);
        assert_eq!(installed_android_to_json(&listed).as_array().map(Vec::len), Some(1));

        // Uninstall must remove APK, launcher, icon, and both `<pkg>.apk_` and legacy app data.
        uninstall_android_app(&dirs, &info.package_name).expect("uninstall");
        assert!(!installed_apk_path(&dirs, &info.package_name).exists());
        assert!(!app_desktop_path(&dirs, &info.package_name).exists());
        assert!(!app_icon_path(&dirs, &info.package_name).exists());
        assert!(!user_data.exists());
        assert!(!legacy_data.exists());
        assert_eq!(list_installed_android_apps(&dirs).len(), 0);

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn atl_sandbox_isolates_home_and_passes_base_and_split_apks() {
        if !Path::new(BWRAP_BIN).is_file() {
            return;
        }
        let dirs = temp_dirs("sandbox");
        let pkg = "org.example.splitapp";
        let apk = installed_apk_path(&dirs, pkg);
        let splits_dir = installed_splits_dir(&dirs, pkg);
        fs::create_dir_all(&splits_dir).expect("mkdir splits");
        fs::write(&apk, b"PK\x03\x04base").expect("write base");
        fs::write(splits_dir.join("config.x86_64.apk"), b"PK\x03\x04abi").expect("write abi split");
        fs::write(splits_dir.join("config.en.apk"), b"PK\x03\x04lang").expect("write lang split");
        fs::write(splits_dir.join("notes.txt"), b"ignored").expect("write non-apk");

        let splits = installed_split_apk_paths(&dirs, pkg);
        assert_eq!(splits.len(), 2, "must discover only *.apk companion splits");
        let cfg = dirs.config_file();
        fs::create_dir_all(cfg.parent().expect("cfg parent")).expect("mkdir cfg");
        fs::write(&cfg, "theme = \"rose-gold\"\n").expect("write cfg");
        fs::create_dir_all(dirs.home.join("Pictures")).expect("mkdir pictures");
        let perms = vec!["android.permission.READ_MEDIA_IMAGES".to_owned()];

        let cmd = build_atl_sandbox_command(&dirs, pkg, &apk, &splits, None, None, &perms).expect("build sandbox cmd");
        let argv: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(cmd.get_program(), BWRAP_BIN);
        assert!(argv.contains(&"--unshare-pid".to_owned()));
        assert!(argv.contains(&"--unshare-ipc".to_owned()));
        assert!(argv.contains(&"--tmpfs".to_owned()));
        assert!(argv.contains(&"/dev/shm".to_owned()));
        assert!(argv.contains(&SANDBOX_HOME.to_owned()));
        assert!(argv.contains(&"GIO_USE_NETWORK_MONITOR".to_owned()));
        assert!(argv.contains(&"netlink".to_owned()));
        assert!(argv.contains(&"GLYCIN_DISABLE_SANDBOX".to_owned()));
        assert!(argv.contains(&"/system/bin".to_owned()));
        assert!(argv.contains(&format!("{SANDBOX_CONFIG_HOME}/neodesk/config.toml")));
        assert!(argv.contains(&format!("{SANDBOX_MEDIA_DIR}/Pictures")));
        assert!(!argv.contains(&format!("{SANDBOX_MEDIA_DIR}/Music")));
        assert!(argv.contains(&"DBUS_SESSION_BUS_ADDRESS".to_owned()));
        assert!(argv.contains(&"DISPLAY".to_owned()));
        assert!(argv.contains(&format!("{SANDBOX_DATA_HOME}/android_translation_layer/{pkg}.apk_")));
        assert!(argv.contains(&format!("{SANDBOX_HOME}/.cache/art")));
        assert!(app_art_cache_dir(&dirs, pkg).is_dir());
        assert!(
            !argv.iter().any(|a| a == &dirs.home.to_string_lossy()),
            "host $HOME must never be bind-mounted into Android sandbox"
        );

        let sep = argv.iter().position(|a| a == "--").expect("bwrap separator");
        let inner = &argv[sep + 1..];
        assert_eq!(
            inner,
            &[
                ATL_BIN.to_owned(),
                "--gapplication-app-id".to_owned(),
                pkg.to_owned(),
                format!("{SANDBOX_APP_DIR}/{pkg}.apk"),
                format!("{SANDBOX_APP_DIR}/splits/config.en.apk"),
                format!("{SANDBOX_APP_DIR}/splits/config.x86_64.apk"),
            ]
        );

        let _ = fs::remove_dir_all(&dirs.home);
    }

    #[test]
    fn migrate_legacy_waydroid_apps_installs_user_apks_and_reclaims_dir() {
        let dirs = temp_dirs("migrate-legacy");
        let legacy_app_dir = dirs.data_home.join("waydroid/data/app/org.example.migrated-1");
        fs::create_dir_all(&legacy_app_dir).expect("mkdir legacy");
        let tmp_src = dirs.home.join("src-mig");
        fs::create_dir_all(tmp_src.join("res/mipmap-xxxhdpi")).expect("mkdir res");
        let png: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
            0x0A, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D,
            0xB4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        fs::write(tmp_src.join("res/mipmap-xxxhdpi/ic_launcher.png"), png).expect("png");
        let base_apk = legacy_app_dir.join("base.apk");
        let st = Command::new(BSDTAR)
            .args(["--format", "zip", "-cf"])
            .arg(&base_apk)
            .args(["-C"])
            .arg(&tmp_src)
            .arg("res")
            .status()
            .expect("zip apk");
        assert!(st.success());
        fs::write(legacy_app_dir.join("split_config.x86_64.apk"), b"PK\x03\x04split").expect("split");

        let count = migrate_legacy_waydroid_apps(&dirs);
        assert_eq!(count, 1);
        assert!(!dirs.data_home.join("waydroid").exists(), "legacy waydroid dir must be reclaimed");
        assert!(dirs.data_home.join("neodesk/android-legacy-migrated").is_file());
        assert_eq!(list_installed_android_apps(&dirs).len(), 1);
        // Second call is an idempotent no-op.
        assert_eq!(migrate_legacy_waydroid_apps(&dirs), 0);

        let _ = fs::remove_dir_all(&dirs.home);
    }
}
