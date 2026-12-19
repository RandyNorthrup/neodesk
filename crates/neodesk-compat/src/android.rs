// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Invisible native turnkey Android app installer, launcher, uninstaller, and thumbnailer (`H46`).
//!
//! Automatically provisions the background runtime container, Intel `libhoudini` / AMD `libndk` ARM translation,
//! atomic split-APK (`.xapk`/`.apkm`/`.apks`) installation, OBB expansion placement, and zero-branding native
//! `.desktop` launchers so mobile apps install and run as native Wayland windows with zero Waydroid UI plumbing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gtk::gdk_pixbuf::prelude::PixbufLoaderExt as _;
use neodesk_compat_core::android::{
    AndroidPackageInfo, AndroidPackageKind, detect_host_arm_translator, extract_package_icon, inspect_package,
    is_valid_package_name, render_native_desktop_entry,
};
use neodesk_core::paths::XdgDirs;

const WAYDROID: &str = "/usr/bin/waydroid";
const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
const BSDTAR: &str = "/usr/bin/bsdtar";
const SESSION_BOOT_TIMEOUT: Duration = Duration::from_secs(45);

/// Whether the system runtime images (`/var/lib/waydroid/images/system.img`) are initialized.
#[must_use]
pub fn is_container_initialized() -> bool {
    Path::new("/var/lib/waydroid/images/system.img").is_file()
}

/// Whether NeoDesk's native host-safe Android 13 Bluetooth/BLE passthrough overlay is installed.
#[must_use]
pub fn is_bluetooth_passthrough_installed() -> bool {
    Path::new("/var/lib/waydroid/overlay/vendor/bin/hw/android.hardware.bluetooth@1.1-service.neodesk").is_file()
        && Path::new("/var/lib/waydroid/overlay/system/apex/com.android.btservices/app/Bluetooth/Bluetooth.apk")
            .is_file()
}

/// Whether an ARM64/ARM32 binary translator (`libhoudini` or `libndk`) is installed in the overlay.
#[must_use]
pub fn is_arm_translator_installed() -> bool {
    Path::new("/var/lib/waydroid/overlay/system/lib64/libhoudini.so").is_file()
        || Path::new("/var/lib/waydroid/overlay/system/lib64/libndk_translation.so").is_file()
}

fn run_helper(args: &[&str]) -> Result<String, String> {
    let out = Command::new("/usr/bin/pkexec")
        .arg(HELPER)
        .args(args)
        .output()
        .map_err(|err| format!("Could not launch system helper: {err}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(if !stderr.is_empty() {
            stderr.strip_prefix("neodesk-helper: ").unwrap_or(&stderr).to_owned()
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("Setup step failed (exit {}).", out.status.code().unwrap_or(1))
        })
    }
}

fn session_is_running() -> bool {
    Command::new(WAYDROID).arg("status").output().is_ok_and(|o| {
        let text = String::from_utf8_lossy(&o.stdout);
        let sess = text.contains("Session:\tRUNNING") || text.contains("Session: RUNNING");
        let cont = text.contains("Container:\tRUNNING") || text.contains("Container: RUNNING");
        sess && cont
    })
}

fn start_persistent_session() -> Result<(), String> {
    let wayland = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-1".to_owned());
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let _ = Command::new("/usr/bin/systemctl").args(["--user", "stop", "neodesk-android-session.service"]).status();

    let mut cmd = Command::new("/usr/bin/systemd-run");
    cmd.args([
        "--user",
        "--unit=neodesk-android-session",
        "--description=NeoDesk Native App Runtime Session",
        "--collect",
        &format!("--setenv=WAYLAND_DISPLAY={wayland}"),
        "--setenv=XDG_SESSION_TYPE=wayland",
    ]);
    if !runtime.is_empty() {
        cmd.arg(format!("--setenv=XDG_RUNTIME_DIR={runtime}"));
    }
    cmd.args([WAYDROID, "session", "start"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

    if cmd.status().is_ok_and(|s| s.success()) {
        return Ok(());
    }
    // Fallback if systemd --user is unavailable (e.g. minimal non-systemd test session).
    let _ = Command::new(WAYDROID)
        .args(["session", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Could not start app runtime session: {err}"))?;
    Ok(())
}

fn container_service_active() -> bool {
    Command::new("/usr/bin/systemctl")
        .args(["is-active", "--quiet", "waydroid-container.service"])
        .status()
        .is_ok_and(|s| s.success())
}

/// Silently ensure the invisible app runtime, ARM binary translator (when needed), and background Wayland session
/// are ready to install or launch an app. Never opens a phone home screen.
///
/// # Errors
/// Returns a user-facing error if initialization or startup fails.
pub fn ensure_runtime_ready(needs_arm: bool, on_status: &dyn Fn(&str)) -> Result<(), String> {
    if !Path::new(WAYDROID).is_file() {
        return Err("Native mobile app runtime is not installed on this system.".to_owned());
    }
    if !is_container_initialized() {
        on_status("Downloading native app runtime (first time only)…");
        run_helper(&["android-init"])?;
    }
    if needs_arm
        && !is_arm_translator_installed()
        && let Some(arg) = detect_host_arm_translator().helper_arg()
    {
        on_status("Enabling ARM64 hardware compatibility…");
        run_helper(&["android-install-arm", arg])?;
    }
    if !is_bluetooth_passthrough_installed()
        && Path::new("/usr/lib/neodesk/android.hardware.bluetooth@1.1-service.neodesk").is_file()
    {
        on_status("Enabling native Bluetooth & BLE hardware passthrough…");
        let _ = run_helper(&["android-enable-bluetooth"]);
    }
    // Ensure the per-user host-safe BLE HCI bridge daemon is active before Android boots.
    let _ = Command::new("/usr/bin/systemctl").args(["--user", "start", "neodesk-ble-bridge.service"]).status();
    if !container_service_active() {
        on_status("Starting background runtime service…");
        run_helper(&["android-start"])?;
    }
    if !session_is_running() {
        on_status("Starting native app runtime…");
        run_helper(&["android-start"])?;
        start_persistent_session()?;

        let deadline = Instant::now() + SESSION_BOOT_TIMEOUT;
        while Instant::now() < deadline {
            if session_is_running() {
                // Give PackageManager a brief moment to finish boot_completed on cold boot.
                let boot_ok = Command::new(WAYDROID)
                    .args(["shell", "--", "getprop", "sys.boot_completed"])
                    .output()
                    .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1");
                if boot_ok {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(600));
        }
        if !session_is_running() {
            return Err("App runtime session timed out while starting.".to_owned());
        }
    }
    Ok(())
}

fn desktop_path_for(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("applications").join(format!("neodesk-android-{package_name}.desktop"))
}

fn icon_path_for(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("neodesk/compat/icons").join(format!("android-{package_name}.png"))
}

fn install_obb_files(dirs: &XdgDirs, archive: &Path, info: &AndroidPackageInfo) -> Result<(), String> {
    if info.obb_files.is_empty() {
        return Ok(());
    }
    let obb_dir = dirs.data_home.join("waydroid/data/media/0/Android/obb").join(&info.package_name);
    fs::create_dir_all(&obb_dir).map_err(|err| format!("Could not create OBB folder: {err}"))?;
    for entry in &info.obb_files {
        let Some(fname) = Path::new(entry).file_name() else { continue };
        let dst = obb_dir.join(fname);
        let out = Command::new(BSDTAR)
            .args(["-xOf"])
            .arg(archive)
            .arg("--")
            .arg(entry)
            .output()
            .map_err(|err| format!("Could not extract OBB {entry}: {err}"))?;
        if out.status.success() {
            fs::write(&dst, &out.stdout).map_err(|err| format!("Could not write {}: {err}", dst.display()))?;
        }
    }
    Ok(())
}

/// Install an `.apk`, `.xapk`, `.apkm`, or `.apks` seamlessly, register a zero-Waydroid-branding native `.desktop`
/// launcher with extracted icon, and launch the app immediately as a standalone Wayland window.
///
/// # Errors
/// Returns a clean user-facing error if inspection, runtime setup, or installation fails.
pub fn install_android_package(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    on_status("Inspecting application package…");
    let info = inspect_package(package_path)?;
    if !is_valid_package_name(&info.package_name) {
        return Err(format!("Invalid package identifier '{}'.", info.package_name));
    }

    ensure_runtime_ready(info.needs_arm_translation, on_status)?;

    on_status(&format!("Installing {}…", info.app_name));
    match info.kind {
        AndroidPackageKind::Apk => {
            let out = Command::new(WAYDROID)
                .args(["app", "install"])
                .arg(package_path)
                .output()
                .map_err(|err| format!("Could not run app installer: {err}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let out_s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                return Err(if !err.is_empty() {
                    err
                } else if !out_s.is_empty() {
                    out_s
                } else {
                    format!("Installation of {} failed.", info.app_name)
                });
            }
        }
        AndroidPackageKind::Xapk | AndroidPackageKind::Apkm | AndroidPackageKind::Apks => {
            if info.split_apks.is_empty() {
                return Err(format!("Split package {} contains no .apk payloads.", package_path.display()));
            }
            let staging = dirs.cache_home.join(format!("neodesk-splits-{}", std::process::id()));
            let _ = fs::remove_dir_all(&staging);
            fs::create_dir_all(&staging).map_err(|err| format!("Could not create split staging folder: {err}"))?;
            for (idx, entry) in info.split_apks.iter().enumerate() {
                let dst = staging.join(format!("{idx:02}.apk"));
                let out = Command::new(BSDTAR)
                    .args(["-xOf"])
                    .arg(package_path)
                    .arg("--")
                    .arg(entry)
                    .output()
                    .map_err(|err| format!("Could not extract split {entry}: {err}"))?;
                if !out.status.success() {
                    let _ = fs::remove_dir_all(&staging);
                    return Err(format!("Failed extracting split APK {entry}."));
                }
                fs::write(&dst, &out.stdout).map_err(|err| format!("Write split failed: {err}"))?;
            }
            let install_res = run_helper(&["android-install-splits", &staging.to_string_lossy()]);
            let _ = fs::remove_dir_all(&staging);
            install_res?;
            install_obb_files(dirs, package_path, &info)?;
        }
    }

    on_status(&format!("Integrating {} into Applications…", info.app_name));
    let icon_dst = icon_path_for(dirs, &info.package_name);
    let waydroid_rendered_icon = dirs.data_home.join("waydroid/data/icons").join(format!("{}.png", info.package_name));
    let icon_ok = if extract_package_icon(package_path, &icon_dst).is_ok()
        && fs::metadata(&icon_dst).is_ok_and(|m| m.len() >= 256)
    {
        true
    } else {
        let _ = fs::remove_file(&icon_dst);
        // Waydroid writes Android-rendered adaptive PNG icons asynchronously ~0.5–2.5s after install.
        for _ in 0..12 {
            if fs::metadata(&waydroid_rendered_icon).is_ok_and(|m| m.len() >= 256) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if fs::metadata(&waydroid_rendered_icon).is_ok_and(|m| m.len() >= 256) {
            if let Some(parent) = icon_dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::copy(&waydroid_rendered_icon, &icon_dst).is_ok()
        } else {
            false
        }
    };
    let desktop_dst = desktop_path_for(dirs, &info.package_name);
    if let Some(parent) = desktop_dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let desktop_text =
        render_native_desktop_entry(&info.app_name, &info.package_name, icon_ok.then_some(icon_dst.as_path()));
    fs::write(&desktop_dst, desktop_text)
        .map_err(|err| format!("Could not write app launcher {}: {err}", desktop_dst.display()))?;
    let _ = Command::new("update-desktop-database").arg(dirs.data_home.join("applications")).status();

    on_status(&format!("Launching {}…", info.app_name));
    launch_android_app(&info.package_name)?;
    Ok(info)
}

/// Launch an already-installed native Android app directly as a standalone Wayland window.
///
/// # Errors
/// Returns an error if the package name is invalid or launch fails.
pub fn launch_android_app(package_name: &str) -> Result<(), String> {
    if !is_valid_package_name(package_name) {
        return Err(format!("Invalid package identifier '{package_name}'."));
    }
    ensure_runtime_ready(false, &|_| {})?;
    let out = Command::new(WAYDROID)
        .args(["app", "launch", package_name])
        .output()
        .map_err(|err| format!("Could not launch {package_name}: {err}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() { format!("Failed to launch {package_name}.") } else { err });
    }
    fit_android_window_to_tile(package_name);
    Ok(())
}

/// After launching an Android app, inspect its tiled NeoDesk Wayland window dimensions & output scale via
/// `neodesk-comp` IPC and fit the Android task bounds `(0, 0, phys_w, phys_h)` so the app fills its tile edge-to-edge.
fn fit_android_window_to_tile(package_name: &str) {
    use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, Request};

    let Some(comp) = NeoDeskComp::from_env() else {
        return;
    };
    let expected_class = format!("waydroid.{package_name}");
    for _ in 0..16 {
        std::thread::sleep(Duration::from_millis(300));
        let Ok(windows) = comp.wire_windows() else { continue };
        if !windows.iter().any(|w| w.wm_class == expected_class) {
            continue;
        }
        // Let compositor tiling configure settle before reading final window bounds.
        std::thread::sleep(Duration::from_millis(600));
        let Ok(settled) = comp.wire_windows() else { return };
        let Some(win) = settled.into_iter().find(|w| w.wm_class == expected_class) else {
            return;
        };
        let (mon_w, mon_h, scale) = match comp.send(&Request::Monitors) {
            Ok(Reply::Monitors { monitors }) => {
                monitors.into_iter().find(|m| m.name == win.monitor).map_or((win.width, win.height, 1.0), |m| {
                    let s = m.scale.max(1.0);
                    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                    let lw = ((m.mode.width as f64) / s).round() as i32;
                    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                    let lh = ((m.mode.height as f64) / s).round() as i32;
                    (lw, lh, s)
                })
            }
            _ => (win.width, win.height, 1.0),
        };
        // Clamp against remaining monitor bounds from `win.x`/`win.y` because Waydroid reports its initial
        // pre-tile full-display buffer width until `am task resize` fits the task to its NeoDesk tile.
        let tile_w = win.width.min((mon_w - win.x - 6).max(320)).max(200);
        let tile_h = win.height.min((mon_h - win.y - 6).max(320)).max(200);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let phys_w = (f64::from(tile_w) * scale).round() as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let phys_h = (f64::from(tile_h) * scale).round() as u32;
        let w_s = phys_w.to_string();
        let h_s = phys_h.to_string();
        let _ = run_helper(&["android-fit-window", package_name, &w_s, &h_s]);
        return;
    }
}

/// Uninstall an Android app cleanly and remove its native `.desktop` launcher and extracted icon.
///
/// # Errors
/// Returns an error if the package name is invalid or removal fails.
pub fn uninstall_android_app(dirs: &XdgDirs, package_name: &str) -> Result<(), String> {
    if !is_valid_package_name(package_name) {
        return Err(format!("Invalid package identifier '{package_name}'."));
    }
    if session_is_running() {
        let _ = Command::new(WAYDROID).args(["app", "remove", package_name]).status();
    }
    let desktop = desktop_path_for(dirs, package_name);
    if desktop.exists() {
        let _ = fs::remove_file(&desktop);
    }
    let icon = icon_path_for(dirs, package_name);
    if icon.exists() {
        let _ = fs::remove_file(&icon);
    }
    let _ = Command::new("update-desktop-database").arg(dirs.data_home.join("applications")).status();
    Ok(())
}

/// Extract a scaled PNG thumbnail for an `.apk`/`.xapk`/`.apkm`/`.apks` file (used by `neodesk-apk.thumbnailer`).
///
/// # Errors
/// Returns an error if the package has no extractable raster icon or cannot be scaled.
pub fn extract_apk_thumbnail(input: &Path, output: &Path, max_size: Option<i32>) -> Result<(), String> {
    let raw_tmp = output.with_extension("neodesk-raw-icon");
    extract_package_icon(input, &raw_tmp)?;
    let bytes = fs::read(&raw_tmp).map_err(|e| format!("read extracted icon: {e}"))?;
    let _ = fs::remove_file(&raw_tmp);

    if max_size.is_none() && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return fs::write(output, bytes).map_err(|e| format!("write png: {e}"));
    }
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    loader.write(&bytes).map_err(|e| format!("decode icon: {e}"))?;
    loader.close().map_err(|e| format!("finalize icon: {e}"))?;
    let pixbuf = loader.pixbuf().ok_or_else(|| "icon decoder produced no image".to_owned())?;
    let final_pb = if let Some(limit) = max_size.filter(|&s| s > 0)
        && (pixbuf.width() > limit || pixbuf.height() > limit)
    {
        let (w, h) = crate::scale_dimensions_to_fit(pixbuf.width(), pixbuf.height(), limit);
        pixbuf
            .scale_simple(w, h, gtk::gdk_pixbuf::InterpType::Bilinear)
            .ok_or_else(|| "could not scale icon".to_owned())?
    } else {
        pixbuf
    };
    final_pb.savev(output, "png", &[]).map_err(|e| format!("save thumbnail png: {e}"))
}

/// Ensure any user-friendly `neodesk-android-*.desktop` launchers stay valid and return installed Android package IDs.
#[must_use]
pub fn list_installed_android_packages(dirs: &XdgDirs) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let apps_dir = dirs.data_home.join("applications");
    for entry in fs::read_dir(apps_dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(fname) = name.to_str() else { continue };
        if let Some(pkg) = fname.strip_prefix("neodesk-android-").and_then(|s| s.strip_suffix(".desktop"))
            && is_valid_package_name(pkg)
        {
            let text = fs::read_to_string(entry.path()).unwrap_or_default();
            let title = text
                .lines()
                .find_map(|l| l.strip_prefix("Name="))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(pkg)
                .to_owned();
            out.push((pkg.to_owned(), title));
        }
    }
    out.sort_by_key(|a| a.1.to_lowercase());
    out
}
