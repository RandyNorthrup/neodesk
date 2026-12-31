// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Invisible native turnkey Android app installer, launcher, uninstaller, and thumbnailer (`H46`).
//!
//! Automatically provisions the background runtime container, Intel `libhoudini` / AMD `libndk` ARM translation,
//! atomic split-APK (`.xapk`/`.apkm`/`.apks`) installation, OBB expansion placement, and zero-branding native
//! `.desktop` launchers so mobile apps install and run as native Wayland windows with zero Waydroid UI plumbing.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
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
const SESSION_BOOT_TIMEOUT: Duration = Duration::from_secs(90);
const WINDOW_MAP_TIMEOUT: Duration = Duration::from_secs(35);
const WINDOW_RETRY_LAUNCH_AFTER: Duration = Duration::from_secs(12);
const WINDOW_STABLE_DURATION: Duration = Duration::from_secs(2);
/// Expected unpacked image size on disk (~3.0 GiB) for real first-time download/unpack progress (`#125`).
pub const EXPECTED_RUNTIME_UNPACKED_BYTES: u64 = 3 * 1024 * 1024 * 1024;
/// Google Play Store package identifier inside the `GApps` Android runtime (`H263`).
pub const PLAY_STORE_PACKAGE: &str = "com.android.vending";
/// Google Play Protect device registration URL for self-certified Linux/desktop Android instances.
pub const PLAY_CERTIFY_URL: &str = "https://www.google.com/android/uncertified/";

/// Cooperative cancellation handle shared between the first-run/boot progress window and background
/// setup/launch worker (`#125`). Cancelling sets the flag and terminates any active helper/runtime child.
#[derive(Clone, Default)]
pub struct CancelHandle {
    cancelled: Arc<AtomicBool>,
    active_child_pid: Arc<Mutex<Option<u32>>>,
}

impl CancelHandle {
    /// Create a fresh active handle.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the user requested cancellation.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Mark canceled and terminate any currently running helper/runtime child process.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(guard) = self.active_child_pid.lock()
            && let Some(pid) = *guard
            && let Ok(raw) = i32::try_from(pid)
        {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), nix::sys::signal::Signal::SIGTERM);
        }
    }

    fn set_child_pid(&self, pid: Option<u32>) {
        if let Ok(mut guard) = self.active_child_pid.lock() {
            *guard = pid;
        }
    }
}

/// Persisted per-user dynamic list of Android system-partition packages (`pm list packages -s`) shared
/// between app sync and desktop notification filtering (`#126`).
#[must_use]
pub fn android_system_packages_path(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("neodesk/android-system-packages.txt")
}

/// Measure real bytes written under `/var/lib/waydroid/images` during first-time setup (`#125`).
#[must_use]
pub fn measured_runtime_image_bytes() -> u64 {
    let mut total = 0_u64;
    if let Ok(entries) = fs::read_dir("/var/lib/waydroid/images") {
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Whether the system runtime images (`/var/lib/waydroid/images/system.img`) are initialized.
#[must_use]
pub fn is_container_initialized() -> bool {
    Path::new("/var/lib/waydroid/images/system.img").is_file()
}

/// Whether the runtime was initialized with Google Apps (`GApps` + Google Play Store).
#[must_use]
pub fn is_gapps_configured() -> bool {
    fs::read_to_string("/var/lib/waydroid/waydroid.cfg").is_ok_and(|cfg| cfg.to_ascii_uppercase().contains("GAPPS"))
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

fn run_helper_cancellable(args: &[&str], cancel: Option<&CancelHandle>) -> Result<String, String> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err("Setup canceled.".to_owned());
    }
    let child = Command::new("/usr/bin/pkexec")
        .arg(HELPER)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Could not launch system helper: {err}"))?;
    let pid = child.id();
    if let Some(c) = cancel {
        c.set_child_pid(Some(pid));
        if c.is_cancelled() {
            c.cancel();
        }
    }
    let out = child.wait_with_output();
    if let Some(c) = cancel {
        c.set_child_pid(None);
    }
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err("Setup canceled.".to_owned());
    }
    let out = out.map_err(|err| format!("Could not launch system helper: {err}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        let raw = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("Setup step failed (exit {}).", out.status.code().unwrap_or(1))
        };
        Err(sanitize_runtime_error(&raw))
    }
}

fn run_helper(args: &[&str]) -> Result<String, String> {
    run_helper_cancellable(args, None)
}

/// Remove internal runtime / plumbing names (`Waydroid`, `container`, `LXC`, helper binary paths)
/// so users only ever see clean bare-metal OS status and error messages (`H197`).
#[must_use]
pub fn sanitize_runtime_error(raw: &str) -> String {
    let mut cleaned = raw.trim().to_owned();
    if let Some(rest) = cleaned.strip_prefix("neodesk-helper:").map(|s| s.trim().to_owned()) {
        cleaned = rest;
    }
    for (needle, replacement) in [
        ("WayDroid container", "app runtime"),
        ("Waydroid container", "app runtime"),
        ("waydroid container", "app runtime"),
        ("WayDroid", "NeoDesk app runtime"),
        ("Waydroid", "NeoDesk app runtime"),
        ("waydroid", "app runtime"),
        ("LXC container", "app runtime"),
        ("container", "app runtime"),
    ] {
        cleaned = cleaned.replace(needle, replacement);
    }
    if cleaned.is_empty() { "Application setup could not be completed.".to_owned() } else { cleaned }
}

/// System-installed compatibility-plumbing desktop entries that must stay masked from all desktop
/// launchers and third-party application menus (`H197`).
const MASKED_SYSTEM_DESKTOPS: [&str; 5] = [
    "Waydroid.desktop",
    "waydroid.app.install.desktop",
    "waydroid.market.desktop",
    "wine.desktop",
    "winetricks.desktop",
];

/// Scrub raw `waydroid.*.desktop` clutter generated by the background Android runtime and mask
/// system-level Waydroid/Wine `.desktop` entries so users NEVER see translation-layer icons or
/// duplicate phone-OS system apps in launchers — only cleanly integrated `neodesk-android-*` apps (`H197`).
pub fn scrub_waydroid_desktop_leaks(dirs: &XdgDirs) {
    scrub_waydroid_desktop_leaks_with_sys_root(dirs, Path::new("/usr/share/applications"));
}

fn scrub_waydroid_desktop_leaks_with_sys_root(dirs: &XdgDirs, sys_apps_dir: &Path) {
    let apps_dir = dirs.data_home.join("applications");
    let mut changed = false;
    if let Ok(entries) = fs::read_dir(&apps_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(fname) = name.to_str() else { continue };
            let lower = fname.to_ascii_lowercase();
            // Remove raw daemon-generated `waydroid.*.desktop` entries while preserving our
            // own masked overrides (`waydroid.app.install.desktop`, `waydroid.market.desktop`).
            if lower.starts_with("waydroid.")
                && lower.ends_with(".desktop")
                && !MASKED_SYSTEM_DESKTOPS.iter().any(|m| m.eq_ignore_ascii_case(fname))
                && fs::remove_file(entry.path()).is_ok()
            {
                changed = true;
            }
        }
    }
    if fs::create_dir_all(&apps_dir).is_ok() {
        for sys_name in MASKED_SYSTEM_DESKTOPS {
            if !sys_apps_dir.join(sys_name).is_file() {
                continue;
            }
            let mask_path = apps_dir.join(sys_name);
            let already_masked =
                fs::read_to_string(&mask_path).is_ok_and(|c| c.contains("NoDisplay=true") && c.contains("Hidden=true"));
            if !already_masked
                && fs::write(
                    &mask_path,
                    "[Desktop Entry]\nType=Application\nName=Hidden\nNoDisplay=true\nHidden=true\n",
                )
                .is_ok()
            {
                changed = true;
            }
        }
    }
    if changed {
        let _ = Command::new("/usr/bin/update-desktop-database")
            .arg(&apps_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Return the current desktop username for authorized LXC user-folder bind-mount configuration.
fn current_username() -> Option<String> {
    if let Ok(Some(user)) = nix::unistd::User::from_uid(nix::unistd::Uid::current()) {
        return Some(user.name);
    }
    std::env::var("USER").ok().filter(|s| !s.is_empty())
}

/// Prepare an isolated `XDG_DATA_HOME` for Waydroid's background session (`android-session-xdg`)
/// whose `waydroid` subdirectory symlinks to the user's real `$XDG_DATA_HOME/waydroid`.
///
/// Waydroid's `user_manager.py` writes raw `waydroid.<pkg>.desktop` phone-OS entries into
/// `$XDG_DATA_HOME/applications`. Pointing the background session at this isolated directory keeps
/// `~/.local/share/applications/` 100% clean so users ONLY ever see NeoDesk's native, zero-branding
/// `neodesk-android-*.desktop` launchers while keeping all Android userdata in `~/.local/share/waydroid`.
pub(crate) fn prepare_isolated_session_xdg(dirs: &XdgDirs) -> Result<PathBuf, String> {
    let iso_xdg = dirs.data_home.join("neodesk/android-session-xdg");
    let iso_apps = iso_xdg.join("applications");
    fs::create_dir_all(&iso_apps).map_err(|err| format!("create isolated runtime data dir: {err}"))?;
    let real_wd = dirs.data_home.join("waydroid");
    fs::create_dir_all(&real_wd).map_err(|err| format!("create runtime data dir: {err}"))?;
    let link_wd = iso_xdg.join("waydroid");
    let link_matches = fs::read_link(&link_wd).is_ok_and(|target| target == real_wd);
    if !link_matches {
        if link_wd.symlink_metadata().is_ok() {
            let _ = fs::remove_file(&link_wd).or_else(|_| fs::remove_dir_all(&link_wd));
        }
        std::os::unix::fs::symlink(&real_wd, &link_wd).map_err(|err| format!("link runtime userdata: {err}"))?;
    }
    Ok(iso_xdg)
}

/// Configure full native Android hardware I/O and real `$HOME` folder bind mounts via
/// `neodesk-helper android-configure-io <username>` (replaces legacy host symlinks, which dangle
/// inside Waydroid's LXC mount namespace).
pub fn sync_android_user_folders(_dirs: &XdgDirs) {
    if !Path::new(HELPER).is_file() {
        return;
    }
    if let Some(user) = current_username() {
        let _ = run_helper(&["android-configure-io", &user]);
    }
}

/// Map a Wayland monitor scale factor (`1.0`, `1.25`, `1.5`, `2.0`, …) to the exact Android
/// logical density in DPI (`160 * scale`, snapped to 20-dpi steps in `160..=480`) so Google Play
/// Store and Android apps scale 1:1 with native NeoDesk GTK apps instead of Waydroid's oversized
/// 360 dpi default (`H287`).
#[must_use]
pub fn target_android_dpi_for_scale(scale: f64) -> u32 {
    let clamped = if scale.is_finite() { scale.clamp(1.0, 3.0) } else { 1.0 };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let raw = (clamped * 160.0).round() as u32;
    let snapped = ((raw + 10) / 20) * 20;
    snapped.clamp(160, 480)
}

/// Convert a Wayland monitor scale factor into Waydroid's `GRID_UNIT_PX` (`dpi / 20`) env value
/// read by `session_manager.py` on session start (`H287`).
#[must_use]
pub fn grid_unit_px_for_scale(scale: f64) -> u32 {
    target_android_dpi_for_scale(scale) / 20
}

fn active_monitor_scale() -> f64 {
    use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, Request};

    let Some(comp) = NeoDeskComp::from_env() else {
        return 1.0;
    };
    match comp.send(&Request::Monitors) {
        Ok(Reply::Monitors { monitors }) => {
            monitors.iter().find(|m| m.focused).or_else(|| monitors.first()).map_or(1.0, |m| m.scale.max(1.0))
        }
        _ => 1.0,
    }
}

/// Zero-fork fast check: returns `true` only when a live `waydroid session start` process exists
/// in `/proc`, avoiding a Python `waydroid status` fork every 10 s while the runtime is stopped (`C2`).
fn has_live_waydroid_session_process() -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return true; // fall back to `waydroid status` if `/proc` is unavailable
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        let Ok(raw) = fs::read(entry.path().join("cmdline")) else { continue };
        let args: Vec<&str> = raw.split(|&b| b == 0).filter_map(|s| std::str::from_utf8(s).ok()).collect();
        let has_waydroid = args.iter().any(|a| *a == "waydroid" || a.ends_with("/waydroid"));
        if has_waydroid && args.windows(2).any(|w| w[0] == "session" && w[1] == "start") {
            return true;
        }
    }
    false
}

fn session_is_running() -> bool {
    if !has_live_waydroid_session_process() {
        return false;
    }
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
    let grid_unit_px = grid_unit_px_for_scale(active_monitor_scale());
    let iso_xdg = neodesk_core::paths::resolve().ok().and_then(|dirs| prepare_isolated_session_xdg(&dirs).ok());
    let _ = Command::new("/usr/bin/systemctl")
        .args(["--user", "stop", "neodesk-android-session.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let mut cmd = Command::new("/usr/bin/systemd-run");
    cmd.args([
        "--user",
        "--unit=neodesk-android-session",
        "--description=NeoDesk Native App Runtime Session",
        "--collect",
        &format!("--setenv=WAYLAND_DISPLAY={wayland}"),
        "--setenv=XDG_SESSION_TYPE=wayland",
        &format!("--setenv=GRID_UNIT_PX={grid_unit_px}"),
    ]);
    if !runtime.is_empty() {
        cmd.arg(format!("--setenv=XDG_RUNTIME_DIR={runtime}"));
    }
    if let Some(ref xdg) = iso_xdg {
        cmd.arg(format!("--setenv=XDG_DATA_HOME={}", xdg.display()));
    }
    cmd.args([WAYDROID, "session", "start"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

    if cmd.status().is_ok_and(|s| s.success()) {
        return Ok(());
    }
    // Fallback if systemd --user is unavailable (e.g. minimal non-systemd test session).
    let mut fallback = Command::new(WAYDROID);
    fallback.env("GRID_UNIT_PX", grid_unit_px.to_string());
    if let Some(ref xdg) = iso_xdg {
        fallback.env("XDG_DATA_HOME", xdg);
    }
    let _ = fallback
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

/// Whether Android has finished booting (`sys.boot_completed == 1`) inside a live session (`#125`).
#[must_use]
pub fn is_boot_completed() -> bool {
    if !session_is_running() {
        return false;
    }
    if Path::new(HELPER).is_file() {
        return run_helper(&["android-boot-status"]).is_ok_and(|out| out.trim() == "1");
    }
    Command::new(WAYDROID)
        .args(["app", "list"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("packageName:"))
}

/// Whether launching an Android app should show the frosted-glass setup/startup progress window
/// (first-time download, stopped runtime, or mid-boot session `#125`).
#[must_use]
pub fn needs_startup_progress_ui() -> bool {
    !is_container_initialized() || !is_boot_completed()
}

/// Read the cached dynamic system-package set (`pm list packages -s`) from disk (`#126`).
#[must_use]
pub fn load_system_packages_baseline(dirs: &XdgDirs) -> HashSet<String> {
    let path = android_system_packages_path(dirs);
    fs::read_to_string(path)
        .map_or_default(|s| s.lines().map(str::trim).filter(|l| is_valid_package_name(l)).map(str::to_owned).collect())
}

/// Query `pm list packages -s` inside the booted Android runtime and persist the baseline atomically
/// so both app integration sync and desktop notification filtering suppress all pre-installed
/// system/GApps packages without relying solely on a hardcoded list (`#126`).
pub fn refresh_system_packages_baseline(dirs: &XdgDirs) -> HashSet<String> {
    let existing = load_system_packages_baseline(dirs);
    if !Path::new(HELPER).is_file() {
        return existing;
    }
    let Ok(out) = run_helper(&["android-system-packages"]) else {
        return existing;
    };
    let pkgs: Vec<String> =
        out.lines().map(str::trim).filter(|l| is_valid_package_name(l)).map(str::to_owned).collect();
    if pkgs.is_empty() {
        return existing;
    }
    let dst = android_system_packages_path(dirs);
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = dst.with_extension("tmp");
    let mut body = pkgs.join("\n");
    body.push('\n');
    if fs::write(&tmp, body).is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
    pkgs.into_iter().collect()
}

fn system_packages_baseline_refreshed() -> &'static AtomicBool {
    static DONE: OnceLock<AtomicBool> = OnceLock::new();
    DONE.get_or_init(|| AtomicBool::new(false))
}

fn load_or_refresh_system_packages_baseline(dirs: &XdgDirs) -> HashSet<String> {
    let path = android_system_packages_path(dirs);
    if !system_packages_baseline_refreshed().load(Ordering::Relaxed) || !path.is_file() {
        let refreshed = refresh_system_packages_baseline(dirs);
        if !refreshed.is_empty() {
            system_packages_baseline_refreshed().store(true, Ordering::Relaxed);
            return refreshed;
        }
    }
    load_system_packages_baseline(dirs)
}

/// Silently ensure the invisible app runtime, ARM binary translator (when needed), and background Wayland session
/// are ready and **fully booted (`sys.boot_completed = 1`)** before installing or launching an app (`#125`).
/// Never opens a phone home screen.
///
/// # Errors
/// Returns a user-facing error if initialization, boot wait, or cancellation occurs.
pub fn ensure_runtime_ready(needs_arm: bool, on_status: &dyn Fn(&str)) -> Result<(), String> {
    ensure_runtime_ready_cancellable(needs_arm, None, on_status)
}

/// Cancellable variant of [`ensure_runtime_ready`] used by the frosted-glass setup/startup window (`#125`).
///
/// # Errors
/// Returns a clean user-facing error on failure or user cancellation.
pub fn ensure_runtime_ready_cancellable(
    needs_arm: bool,
    cancel: Option<&CancelHandle>,
    on_status: &dyn Fn(&str),
) -> Result<(), String> {
    let check_cancel = || -> Result<(), String> {
        if cancel.is_some_and(CancelHandle::is_cancelled) { Err("Setup canceled.".to_owned()) } else { Ok(()) }
    };
    if !Path::new(WAYDROID).is_file() {
        return Err("Native mobile app runtime is not installed on this system.".to_owned());
    }
    check_cancel()?;
    if !is_container_initialized() {
        on_status("Downloading app runtime (~1.4 GB download, ~3 GB unpacked)…");
        run_helper_cancellable(&["android-init"], cancel)?;
    }
    check_cancel()?;
    if needs_arm
        && !is_arm_translator_installed()
        && let Some(arg) = detect_host_arm_translator().helper_arg()
    {
        on_status("Enabling ARM64 hardware compatibility…");
        run_helper_cancellable(&["android-install-arm", arg], cancel)?;
    }
    check_cancel()?;
    if !is_bluetooth_passthrough_installed()
        && Path::new("/usr/lib/neodesk/android.hardware.bluetooth@1.1-service.neodesk").is_file()
    {
        on_status("Enabling native Bluetooth & BLE hardware passthrough…");
        let _ = run_helper_cancellable(&["android-enable-bluetooth"], cancel);
    }
    check_cancel()?;
    // Ensure descriptor-bound `/run/neodesk/android-mounts` bind mounts, USB Host,
    // physical-keyboard soft-IME suppression (`H271`), and firewalld NAT are wired on new and upgraded hosts.
    let lxc_neodesk = Path::new("/var/lib/waydroid/lxc/waydroid/config_neodesk");
    let boot_sh = Path::new("/var/lib/waydroid/overlay/vendor/bin/neodesk-mount-shared-folders.sh");
    let needs_io_cfg = !lxc_neodesk.is_file()
        // Older versions listed game controllers there, which left Android without mouse and keyboard (`#179`).
        || !fs::read_to_string(lxc_neodesk)
            .is_ok_and(|s| s.contains("/run/neodesk/android-mounts/") && !s.contains("dev/input/"))
        || !fs::read_to_string(boot_sh).is_ok_and(|s| {
            s.contains("show_ime_with_hard_keyboard")
                && s.contains("com.android.inputmethod.latin")
                && s.contains("set-sandbox-display-apis")
        });
    if let Ok(resolved) = neodesk_core::paths::resolve()
        && needs_io_cfg
    {
        sync_android_user_folders(&resolved);
    }
    check_cancel()?;
    // Ensure the per-user host-safe BLE HCI bridge daemon is active before Android boots.
    let _ = Command::new("/usr/bin/systemctl").args(["--user", "start", "neodesk-ble-bridge.service"]).status();
    if !container_service_active() {
        on_status("Starting background runtime service…");
        run_helper_cancellable(&["android-start"], cancel)?;
    }
    check_cancel()?;
    if !session_is_running() {
        on_status("Starting app runtime…");
        run_helper_cancellable(&["android-start"], cancel)?;
        start_persistent_session()?;
    }

    // ALWAYS wait for authoritative `sys.boot_completed = 1` — both on cold start AND when a second
    // click arrives while an already-started session is still booting (`#125`).
    if !is_boot_completed() {
        on_status("Starting app runtime…");
        let deadline = Instant::now() + SESSION_BOOT_TIMEOUT;
        let mut booted = false;
        while Instant::now() < deadline {
            check_cancel()?;
            if is_boot_completed() {
                booted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(750));
        }
        if !booted {
            return Err("App runtime timed out while starting. Please try again.".to_owned());
        }
    }
    check_cancel()?;

    // Confirm PackageManager answers over session D-Bus before launching an activity.
    let pm_deadline = Instant::now() + Duration::from_secs(10);
    let mut pm_ready = false;
    while Instant::now() < pm_deadline {
        check_cancel()?;
        pm_ready = Command::new(WAYDROID)
            .args(["app", "list"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("packageName:"));
        if pm_ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    if !pm_ready {
        return Err("App runtime did not finish initializing. Please try again.".to_owned());
    }

    if let Ok(resolved) = neodesk_core::paths::resolve() {
        let _ = load_or_refresh_system_packages_baseline(&resolved);
        scrub_waydroid_desktop_leaks(&resolved);
    }
    Ok(())
}

fn desktop_path_for(dirs: &XdgDirs, package_name: &str) -> PathBuf {
    dirs.data_home.join("applications").join(format!("neodesk-android-{package_name}.desktop"))
}

/// Poll `waydroid app list` until `package_name` appears after an asynchronous `waydroid app install`
/// `PackageInstaller` commit, eliminating first-launch race conditions on medium/large APKs.
fn wait_for_package_registered(package_name: &str, timeout: Duration) {
    let needle = format!("packageName: {package_name}");
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(out) = Command::new(WAYDROID).args(["app", "list"]).output()
            && out.status.success()
            && String::from_utf8_lossy(&out.stdout).lines().any(|l| l.trim() == needle)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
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

fn check_android_web_filter_allowed() -> Result<(), String> {
    if neodesk_core::restrictions::AccountRestrictions::load_current_user().web_filter_active() {
        return Err("Mobile apps are disabled while website filtering is active on this account.".to_owned());
    }
    Ok(())
}

/// Install an `.apk`, `.xapk`, `.apkm`, or `.apks` seamlessly and register its zero-branding native
/// `.desktop` launcher and extracted icon without launching immediately.
///
/// # Errors
/// Returns a clean user-facing error if inspection, runtime setup, or installation fails.
pub fn install_android_package_only(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    check_android_web_filter_allowed()?;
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
                return Err(sanitize_runtime_error(&if !err.is_empty() {
                    err
                } else if !out_s.is_empty() {
                    out_s
                } else {
                    format!("Installation of {} failed.", info.app_name)
                }));
            }
            // `waydroid app install` commits asynchronously via PackageInstaller; wait until Android
            // finishes committing the package before returning or launching (`H261`).
            wait_for_package_registered(&info.package_name, Duration::from_secs(25));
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
    scrub_waydroid_desktop_leaks(dirs);
    let _ = Command::new("/usr/bin/update-desktop-database").arg(dirs.data_home.join("applications")).status();
    Ok(info)
}

/// Install an `.apk`, `.xapk`, `.apkm`, or `.apks` seamlessly, register a zero-branding native `.desktop`
/// launcher with extracted icon, and launch the app immediately as a standalone Wayland window.
///
/// # Errors
/// Returns a clean user-facing error if inspection, runtime setup, or installation fails.
pub fn install_android_package(
    dirs: &XdgDirs,
    package_path: &Path,
    on_status: &dyn Fn(&str),
) -> Result<AndroidPackageInfo, String> {
    let info = install_android_package_only(dirs, package_path, on_status)?;
    on_status(&format!("Launching {}…", info.app_name));
    launch_android_app(&info.package_name)?;
    scrub_waydroid_desktop_leaks(dirs);
    Ok(info)
}

/// Launch an already-installed native Android app directly as a standalone Wayland window,
/// waiting for full Android boot (`sys.boot_completed = 1`) and verifying the window maps (`#125`).
///
/// # Errors
/// Returns an error if the package name is invalid, startup fails, or the app window never appears.
pub fn launch_android_app(package_name: &str) -> Result<(), String> {
    launch_android_app_cancellable(package_name, package_name, false, None, &|_| {})
}

fn find_mapped_android_window_address(package_name: &str) -> Option<String> {
    use neodesk_core::compositor::neodesk::NeoDeskComp;

    let comp = NeoDeskComp::from_env()?;
    let expected = format!("waydroid.{package_name}");
    comp.wire_windows().ok()?.into_iter().find(|w| w.wm_class.eq_ignore_ascii_case(&expected)).map(|w| w.address)
}

fn send_waydroid_app_launch(package_name: &str) -> Result<(), String> {
    let out = Command::new(WAYDROID)
        .args(["app", "launch", package_name])
        .output()
        .map_err(|err| format!("Could not launch {package_name}: {err}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(sanitize_runtime_error(&if err.is_empty() {
            format!("Failed to launch {package_name}.")
        } else {
            err
        }));
    }
    Ok(())
}

/// Cancellable, status-reporting Android app launch that waits for `sys.boot_completed = 1`,
/// focuses an already-open window immediately, sends the launch intent, retries once if needed,
/// and verifies that the window actually appears on screen (`#125`).
///
/// # Errors
/// Returns a clean user-facing error if canceled, startup fails, or the window does not appear.
pub fn launch_android_app_cancellable(
    package_name: &str,
    display_name: &str,
    needs_arm: bool,
    cancel: Option<&CancelHandle>,
    on_status: &dyn Fn(&str),
) -> Result<(), String> {
    use neodesk_core::compositor::neodesk::{NeoDeskComp, Request};

    check_android_web_filter_allowed()?;
    if !is_valid_package_name(package_name) {
        return Err(format!("Invalid package identifier '{package_name}'."));
    }

    // Direct-on-Linux ATL launch path when the APK is installed locally under ATL storage.
    if let Ok(dirs) = neodesk_core::paths::resolve() {
        let atl_bin = Path::new("/usr/bin/android-translation-layer");
        let atl_apk = dirs.data_home.join(format!("android_translation_layer/_installed_apks_/{package_name}.apk"));
        if atl_bin.is_file() && atl_apk.is_file() {
            on_status(&format!("Opening {display_name}…"));
            Command::new(atl_bin)
                .arg("--gapplication-app-id")
                .arg(package_name)
                .arg(&atl_apk)
                .spawn()
                .map_err(|err| format!("Failed to start {display_name}: {err}"))?;
            return Ok(());
        }
    }
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err("Setup canceled.".to_owned());
    }

    // If the app window is already open, focus it right away.
    if let Some(comp) = NeoDeskComp::from_env()
        && let Some(address) = find_mapped_android_window_address(package_name)
    {
        let _ = comp.send(&Request::FocusWindow { address });
        return Ok(());
    }

    ensure_runtime_ready_cancellable(needs_arm, cancel, on_status)?;
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err("Setup canceled.".to_owned());
    }

    on_status(&format!("Opening {display_name}…"));
    send_waydroid_app_launch(package_name)?;
    verify_and_fit_android_window(package_name, display_name, cancel)?;
    if let Ok(resolved) = neodesk_core::paths::resolve() {
        scrub_waydroid_desktop_leaks(&resolved);
    }
    Ok(())
}

/// Process-wide serialization lock preventing concurrent `android-sync-desktop` helper invocations
/// between the event watcher, periodic sync loop, and direct app launch path (`H272`).
fn desktop_sync_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Authoritative compositor target tile sizes keyed by window address, populated from
/// `Event::WindowGeometryChanged` so left/top split tiles with oversized Waydroid buffers still
/// resize cleanly to their exact assigned NeoDesk tile (`H272`).
fn cached_tile_sizes() -> &'static Mutex<std::collections::HashMap<String, (i32, i32)>> {
    static CACHE: OnceLock<Mutex<std::collections::HashMap<String, (i32, i32)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Snapshot of live mapped `waydroid.*` windows from `neodesk-comp` for desktop sync (`H272`, `H287`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct WaydroidWindowSync {
    /// Total mapped non-IME `waydroid.*` windows (used for change detection & idle gating).
    window_count: usize,
    /// Stable change-detection signature across window addresses, workspaces, density, and dimensions.
    signature: Vec<String>,
    /// Target Android logical display density (`160 * scale`, snapped to `160..=480`) matching the monitor.
    target_dpi: Option<u32>,
    /// Explicit `<pkg>:<phys_w>x<phys_h>` specs derived from `neodesk-comp`'s authoritative `tile_rect`.
    explicit_specs: Vec<String>,
}

/// Collect currently mapped `waydroid.<pkg>` NeoDesk windows with their exact physical pixel tile
/// dimensions (`logical_size * monitor_scale`) for `neodesk-helper android-sync-desktop` (`H272`).
#[must_use]
fn collect_waydroid_window_sync() -> WaydroidWindowSync {
    use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, Request};

    let Some(comp) = NeoDeskComp::from_env() else {
        return WaydroidWindowSync::default();
    };
    let Ok(windows) = comp.wire_windows() else {
        return WaydroidWindowSync::default();
    };
    let monitors: std::collections::HashMap<String, (i32, i32, i32, i32, f64)> = match comp.send(&Request::Monitors) {
        Ok(Reply::Monitors { monitors }) => monitors
            .into_iter()
            .map(|m| {
                let s = m.scale.max(1.0);
                let (raw_w, raw_h) =
                    if m.transform % 2 != 0 { (m.mode.height, m.mode.width) } else { (m.mode.width, m.mode.height) };
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let lw = ((raw_w as f64) / s).round() as i32;
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let lh = ((raw_h as f64) / s).round() as i32;
                let mx = i32::try_from(m.x).unwrap_or(0);
                let my = i32::try_from(m.y).unwrap_or(0);
                (m.name, (mx, my, lw, lh, s))
            })
            .collect(),
        _ => std::collections::HashMap::new(),
    };

    let tile_cache = cached_tile_sizes().lock().ok().map_or_default(|g| g.clone());
    let mut seen = HashSet::new();
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut target_dpi: Option<u32> = None;
    for win in windows {
        let Some(pkg) = win.wm_class.strip_prefix("waydroid.") else { continue };
        if pkg.eq_ignore_ascii_case("inputmethod")
            || !is_valid_package_name(pkg)
            || win.workspace.starts_with("special:")
            || !seen.insert(pkg.to_owned())
        {
            continue;
        }
        let cached = tile_cache.get(&win.address).copied().filter(|&(w, h)| w > 0 && h > 0);
        let (logical_w, logical_h) = cached.unwrap_or((win.width, win.height));
        if logical_w <= 0 || logical_h <= 0 {
            continue;
        }
        let (mon_x, mon_y, mon_w, mon_h, scale) =
            monitors.get(&win.monitor).copied().unwrap_or((win.x, win.y, logical_w, logical_h, 1.0));
        let dpi = target_android_dpi_for_scale(scale);
        target_dpi.get_or_insert(dpi);
        // Clamp against remaining monitor bounds relative to monitor origin `(mon_x, mon_y)` in case
        // a freshly-mapped Waydroid window reports its pre-tile full-display buffer width.
        let avail_w = (mon_x + mon_w - win.x - 6).max(320);
        let avail_h = (mon_y + mon_h - win.y - 6).max(320);
        let tile_w = logical_w.min(avail_w).clamp(200, 16384);
        let tile_h = logical_h.min(avail_h).clamp(200, 16384);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let phys_w = ((f64::from(tile_w) * scale).round() as u32).clamp(200, 16384);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let phys_h = ((f64::from(tile_h) * scale).round() as u32).clamp(200, 16384);
        let spec = format!("{pkg}:{phys_w}x{phys_h}");
        let sig = format!("{}@{}@{}:{phys_w}x{phys_h}@{dpi}", win.address, win.workspace, pkg);
        entries.push((sig, spec));
        if entries.len() >= 16 {
            break;
        }
    }

    let window_count = entries.len();
    let signature = entries.iter().map(|(sig, _)| sig.clone()).collect();
    // Always pass authoritative tile specs (neodesk-comp reports exact tile_rect for tiled
    // waydroid.* windows) so even a single Android app tiled beside a native Linux/Windows app
    // resizes strictly to its assigned tile instead of overflowing Display 0 (`H287`).
    let explicit_specs = entries.into_iter().map(|(_, s)| s).collect();
    WaydroidWindowSync { window_count, signature, target_dpi, explicit_specs }
}

/// Synchronize Android's physical-keyboard soft-IME policy (`H271`), dynamic portrait/landscape
/// resizability (`H274`), native monitor DPI (`H287`), and fit every visible Android freeform task
/// cleanly to its assigned NeoDesk Wayland tile (`H272`, `H287`).
pub fn sync_android_desktop_windows() {
    let _guard = match desktop_sync_lock().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !Path::new(HELPER).is_file() || !session_is_running() {
        return;
    }
    let sync = collect_waydroid_window_sync();
    let dpi_arg = sync.target_dpi.map(|dpi| format!("dpi:{dpi}"));
    let mut args: Vec<&str> = Vec::with_capacity(2 + sync.explicit_specs.len());
    args.push("android-sync-desktop");
    if let Some(ref dpi) = dpi_arg {
        args.push(dpi.as_str());
    }
    for s in &sync.explicit_specs {
        args.push(s.as_str());
    }
    let _ = run_helper(&args);
}

fn has_any_android_window(windows: &[neodesk_core::compositor::neodesk::WireWindow], expected_class: &str) -> bool {
    windows.iter().any(|w| w.wm_class.eq_ignore_ascii_case(expected_class))
}

fn has_visible_android_window(windows: &[neodesk_core::compositor::neodesk::WireWindow], expected_class: &str) -> bool {
    windows.iter().any(|w| w.wm_class.eq_ignore_ascii_case(expected_class) && w.width > 0 && w.height > 0)
}

#[derive(Debug, Default)]
struct WindowStabilityTracker {
    visible_since: Option<Instant>,
    saw_any_window: bool,
}

impl WindowStabilityTracker {
    /// Update stability state from the current compositor window list.
    ///
    /// Returns `(became_visible_now, is_stably_visible)`:
    /// - Rejects `0×0` unmapped surfaces that have not yet committed a picture (`#125`).
    /// - Resets the stability timer if the window closes or drops back to `0×0` while
    ///   transitioning between activities (e.g. Google Play's first-run splash-to-sign-in handoff).
    fn update(
        &mut self,
        windows: &[neodesk_core::compositor::neodesk::WireWindow],
        expected_class: &str,
        now: Instant,
        stable_for: Duration,
    ) -> (bool, bool) {
        if has_any_android_window(windows, expected_class) {
            self.saw_any_window = true;
        }
        if has_visible_android_window(windows, expected_class) {
            match self.visible_since {
                None => {
                    self.visible_since = Some(now);
                    (true, stable_for.is_zero())
                }
                Some(since) => (false, now.saturating_duration_since(since) >= stable_for),
            }
        } else {
            self.visible_since = None;
            (false, false)
        }
    }
}

/// Verify that the launched Android app's Wayland window actually renders a non-zero picture that
/// stays visible (never treating a `0×0` unmapped surface or a transient splash that immediately
/// vanishes as success — `#125`), fit it cleanly to its NeoDesk tile, and return an error if no
/// stable window maps before `WINDOW_MAP_TIMEOUT`.
fn verify_and_fit_android_window(
    package_name: &str,
    display_name: &str,
    cancel: Option<&CancelHandle>,
) -> Result<(), String> {
    use neodesk_core::compositor::neodesk::NeoDeskComp;

    let Some(comp) = NeoDeskComp::from_env() else {
        return Ok(());
    };
    let expected_class = format!("waydroid.{package_name}");
    let start = Instant::now();
    let deadline = start + WINDOW_MAP_TIMEOUT;
    let mut tracker = WindowStabilityTracker::default();
    let mut retried = false;
    while Instant::now() < deadline {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err("Setup canceled.".to_owned());
        }
        if let Ok(windows) = comp.wire_windows() {
            let (became_visible, stable) =
                tracker.update(&windows, &expected_class, Instant::now(), WINDOW_STABLE_DURATION);
            if became_visible {
                sync_android_desktop_windows();
            }
            if stable {
                // Fit once more now that the surface stayed non-zero, plus a non-blocking settle
                // pass 1 s later so any final resize commits cleanly (`H287`, `#125`).
                sync_android_desktop_windows();
                let _ = std::thread::Builder::new().name("android-post-fit".to_owned()).spawn(|| {
                    std::thread::sleep(Duration::from_millis(1000));
                    sync_android_desktop_windows();
                });
                return Ok(());
            }
        }
        if !retried && !tracker.saw_any_window && start.elapsed() >= WINDOW_RETRY_LAUNCH_AFTER {
            retried = true;
            let _ = run_helper_cancellable(&["android-start"], cancel);
            let _ = send_waydroid_app_launch(package_name);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(format!("{display_name} did not open. Please try again."))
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
        if Path::new(HELPER).is_file() {
            run_helper(&["android-uninstall", package_name])?;
        } else {
            let out = Command::new(WAYDROID)
                .args(["app", "remove", package_name])
                .output()
                .map_err(|err| format!("Could not remove {package_name}: {err}"))?;
            let stderr = String::from_utf8_lossy(&out.stderr);
            if !out.status.success() || stderr.contains("Failed to uninstall") {
                return Err(sanitize_runtime_error(&format!("Could not uninstall {package_name}: {}", stderr.trim())));
            }
        }
    }
    let desktop = desktop_path_for(dirs, package_name);
    if desktop.exists() {
        let _ = fs::remove_file(&desktop);
    }
    let icon = icon_path_for(dirs, package_name);
    if icon.exists() {
        let _ = fs::remove_file(&icon);
    }
    scrub_waydroid_desktop_leaks(dirs);
    let _ = Command::new("/usr/bin/update-desktop-database").arg(dirs.data_home.join("applications")).status();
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

/// One installed native Android application registered in `$XDG_DATA_HOME/applications`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAndroidApp {
    /// Android package ID (e.g. `org.videolan.vlc`).
    pub package_name: String,
    /// Human-readable application display name.
    pub name: String,
    /// Extracted PNG icon path when present on disk.
    pub icon_path: Option<PathBuf>,
}

/// Serialize installed Android apps cleanly to JSON for CLI inspection (`--list-android`).
#[must_use]
pub fn installed_android_to_json(apps: &[InstalledAndroidApp]) -> serde_json::Value {
    serde_json::Value::Array(
        apps.iter()
            .map(|a| {
                serde_json::json!({
                    "package_name": a.package_name,
                    "name": a.name,
                    "icon_path": a.icon_path.as_ref().map(|p| p.display().to_string()),
                })
            })
            .collect(),
    )
}

/// List all user-installed Android apps from NeoDesk's native `.desktop` launchers (no runtime spin-up).
#[must_use]
pub fn list_installed_android_apps(dirs: &XdgDirs) -> Vec<InstalledAndroidApp> {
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
            let icon_path = text
                .lines()
                .find_map(|l| l.strip_prefix("Icon="))
                .map(str::trim)
                .map(PathBuf::from)
                .filter(|p| p.is_file());
            out.push(InstalledAndroidApp { package_name: pkg.to_owned(), name: title, icon_path });
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Ensure any user-friendly `neodesk-android-*.desktop` launchers stay valid and return installed Android package IDs.
#[must_use]
pub fn list_installed_android_packages(dirs: &XdgDirs) -> Vec<(String, String)> {
    list_installed_android_apps(dirs).into_iter().map(|app| (app.package_name, app.name)).collect()
}

/// Built-in Android / `LineageOS` / `GApps` plumbing packages that must never clutter the user's
/// native NeoDesk Applications launcher (while ALLOWING user-installed Google apps such as `YouTube`,
/// Gmail, Google Maps, Docs, Drive, Photos, Keep, Calendar, and Translate installed from Play Store!).
///
/// Shares the canonical static rules with desktop notification filtering (`#126`) and is further
/// augmented at runtime by the live `pm list packages -s` system-partition baseline.
#[must_use]
pub fn is_system_android_package(pkg: &str) -> bool {
    neodesk_services::notifications::is_static_android_system_package(pkg)
}

/// Parse `waydroid app list` stdout into `(package_name, display_name)` pairs.
#[must_use]
pub fn parse_waydroid_app_list(output: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cur_name: Option<String> = None;
    for raw in output.lines() {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix("Name:") {
            cur_name = Some(name.trim().to_owned());
        } else if let Some(pkg) = line.strip_prefix("packageName:") {
            let pkg = pkg.trim();
            if is_valid_package_name(pkg) {
                let title = cur_name.take().filter(|s| !s.is_empty()).unwrap_or_else(|| pkg.to_owned());
                out.push((pkg.to_owned(), title));
            }
        }
    }
    out
}

/// Summary of one real-time Android package sync pass (`H263`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AndroidSyncSummary {
    /// Newly registered native `.desktop` launchers (e.g. installed from Google Play Store).
    pub added: Vec<String>,
    /// Removed stale `.desktop` launchers (uninstalled inside Google Play Store or Android).
    pub removed: Vec<String>,
}

/// Reconcile apps installed inside the running Android runtime (including every app installed or
/// uninstalled inside **Google Play Store**) with NeoDesk's native zero-branding
/// `$XDG_DATA_HOME/applications/neodesk-android-*.desktop` launchers and extracted icons (`H263`).
///
/// Safe to call periodically: returns an empty no-op immediately when the runtime session is stopped.
///
/// # Errors
/// Returns an error if querying installed packages fails while the session is running.
pub fn sync_android_apps_once(dirs: &XdgDirs, notify: bool) -> Result<AndroidSyncSummary, String> {
    if !is_boot_completed() {
        return Ok(AndroidSyncSummary::default());
    }
    let system_baseline = load_or_refresh_system_packages_baseline(dirs);
    let out = Command::new(WAYDROID)
        .args(["app", "list"])
        .output()
        .map_err(|err| format!("query installed mobile apps: {err}"))?;
    if !out.status.success() {
        return Ok(AndroidSyncSummary::default());
    }
    let listed = parse_waydroid_app_list(&String::from_utf8_lossy(&out.stdout));
    // Guard against transient empty `waydroid app list` during runtime boot/restart so existing
    // user launchers and icons are never wiped prematurely (`M5`).
    if listed.is_empty() {
        return Ok(AndroidSyncSummary::default());
    }
    let mut live_user_apps: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (pkg, name) in listed {
        if !system_baseline.contains(&pkg) && !is_system_android_package(&pkg) {
            live_user_apps.entry(pkg).or_insert(name);
        }
    }

    let existing: HashSet<String> = list_installed_android_apps(dirs).into_iter().map(|a| a.package_name).collect();
    let apps_dir = dirs.data_home.join("applications");
    let _ = fs::create_dir_all(&apps_dir);

    let mut summary = AndroidSyncSummary::default();

    // 1. Auto-register any app installed via Google Play Store (or external APK tool) as a native OS app!
    for (pkg, title) in &live_user_apps {
        if existing.contains(pkg) {
            // Backfill icon if an earlier install finished before icon export was ready.
            let icon_dst = icon_path_for(dirs, pkg);
            if !icon_dst.is_file() {
                let _ = export_installed_android_icon(dirs, pkg, &icon_dst);
                if icon_dst.is_file() {
                    let desktop_text = render_native_desktop_entry(title, pkg, Some(icon_dst.as_path()));
                    if let Err(err) = fs::write(desktop_path_for(dirs, pkg), desktop_text) {
                        let _ = std::io::Write::write_fmt(
                            &mut std::io::stderr(),
                            format_args!("neodesk-compat: could not update Android launcher for {pkg}: {err}\n"),
                        );
                    }
                }
            }
            continue;
        }
        let icon_dst = icon_path_for(dirs, pkg);
        let icon_ok = export_installed_android_icon(dirs, pkg, &icon_dst);
        let desktop_dst = desktop_path_for(dirs, pkg);
        let desktop_text = render_native_desktop_entry(title, pkg, icon_ok.then_some(icon_dst.as_path()));
        if fs::write(&desktop_dst, desktop_text).is_ok() {
            summary.added.push(pkg.clone());
            if notify {
                let _ = Command::new("/usr/bin/notify-send")
                    .args([
                        "--app-name=App Store",
                        "--icon=system-software-install",
                        &format!("{title} Installed"),
                        "Added to Applications and ready to launch natively.",
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    }

    // 2. Remove stale launchers for apps uninstalled inside Google Play Store.
    for pkg in &existing {
        if !live_user_apps.contains_key(pkg) {
            let desktop = desktop_path_for(dirs, pkg);
            let icon = icon_path_for(dirs, pkg);
            if desktop.exists() {
                let _ = fs::remove_file(&desktop);
            }
            if icon.exists() {
                let _ = fs::remove_file(&icon);
            }
            summary.removed.push(pkg.clone());
        }
    }

    scrub_waydroid_desktop_leaks(dirs);
    if !summary.added.is_empty() || !summary.removed.is_empty() {
        let _ = Command::new("/usr/bin/update-desktop-database")
            .arg(&apps_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(summary)
}

fn export_installed_android_icon(dirs: &XdgDirs, pkg: &str, icon_dst: &Path) -> bool {
    let wd_icon = dirs.data_home.join("waydroid/data/icons").join(format!("{pkg}.png"));
    if fs::metadata(&wd_icon).is_ok_and(|m| m.len() >= 256) {
        if let Some(p) = icon_dst.parent() {
            let _ = fs::create_dir_all(p);
        }
        if fs::copy(&wd_icon, icon_dst).is_ok() {
            return true;
        }
    }
    // Helper streams verified PNG/WebP icon bytes to stdout without ever writing to $HOME as root (`C1`).
    if Path::new(HELPER).is_file()
        && let Ok(out) = Command::new("/usr/bin/pkexec").args([HELPER, "android-export-icon", pkg]).output()
        && out.status.success()
        && out.stdout.len() >= 128
    {
        if let Some(p) = icon_dst.parent() {
            let _ = fs::create_dir_all(p);
        }
        let tmp = icon_dst.with_extension("neodesk-tmp");
        if fs::write(&tmp, &out.stdout).is_ok() && fs::rename(&tmp, icon_dst).is_ok() {
            return true;
        }
        let _ = fs::remove_file(&tmp);
    }
    false
}

fn handle_compositor_android_event(
    ev: neodesk_core::compositor::neodesk::Event,
    schedule: &dyn Fn(Duration, Option<Duration>),
) {
    use neodesk_core::compositor::neodesk::Event;

    match ev {
        Event::WindowOpened { window } if window.wm_class.starts_with("waydroid.") => {
            if window.width > 0
                && window.height > 0
                && let Ok(mut cache) = cached_tile_sizes().lock()
            {
                cache.insert(window.address, (window.width, window.height));
            }
            // Fast initial fit + follow-up settle sweep for slow-launching cold Activities (e.g. Play Store).
            schedule(Duration::from_millis(180), Some(Duration::from_millis(1400)));
        }
        Event::WindowGeometryChanged { address, wm_class, width, height } if wm_class.starts_with("waydroid.") => {
            if width > 0
                && height > 0
                && let Ok(mut cache) = cached_tile_sizes().lock()
            {
                cache.insert(address, (width, height));
            }
            schedule(Duration::from_millis(120), Some(Duration::from_millis(850)));
        }
        Event::WindowClosed { address } => {
            if let Ok(mut cache) = cached_tile_sizes().lock() {
                cache.remove(&address);
            }
            if collect_waydroid_window_sync().window_count > 0 {
                schedule(Duration::from_millis(200), Some(Duration::from_millis(900)));
            }
        }
        Event::ActiveWindowChanged { wm_class: Some(cls), .. } if cls.starts_with("waydroid.") => {
            schedule(Duration::from_millis(160), None);
        }
        Event::WindowOpened { .. } | Event::WorkspaceChanged { .. }
            if collect_waydroid_window_sync().window_count > 0 =>
        {
            schedule(Duration::from_millis(300), Some(Duration::from_millis(1100)));
        }
        _ => {}
    }
}

/// Spawn an event-driven `neodesk-comp` IPC listener with trailing debounce and a follow-up settle
/// pass so every Android window automatically snaps to its exact NeoDesk tile whenever it opens,
/// cold-starts a task, moves workspaces, splits with a sibling, closes a sibling, toggles the Top
/// Bar slide-out, or finishes a border drag (`H272`, `H287`).
fn spawn_compositor_android_fit_watcher() {
    use neodesk_core::compositor::neodesk::{Event, NeoDeskComp};
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Condvar, Mutex};

    let trigger = Arc::new((Mutex::new((None::<Instant>, None::<Instant>)), Condvar::new()));
    let worker_trigger = Arc::clone(&trigger);
    let _ = std::thread::Builder::new().name("android-fit-worker".to_owned()).spawn(move || {
        loop {
            let mut guard = match worker_trigger.0.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            while guard.0.is_none() && guard.1.is_none() {
                guard = match worker_trigger.1.wait(guard) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            loop {
                let next = match (guard.0, guard.1) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                let Some(target) = next else { break };
                let now = Instant::now();
                if now >= target {
                    if guard.0.is_some_and(|t| t <= now) {
                        guard.0 = None;
                    }
                    if guard.1.is_some_and(|t| t <= now) {
                        guard.1 = None;
                    }
                    break;
                }
                let wait_for = target.saturating_duration_since(now);
                guard = match worker_trigger.1.wait_timeout(guard, wait_for) {
                    Ok((g, _)) => g,
                    Err(poisoned) => poisoned.into_inner().0,
                };
            }
            drop(guard);
            if session_is_running() && collect_waydroid_window_sync().window_count > 0 {
                sync_android_desktop_windows();
            }
        }
    });

    let _ = std::thread::Builder::new().name("android-comp-events".to_owned()).spawn(move || {
        let schedule = |delay: Duration, followup: Option<Duration>| {
            let now = Instant::now();
            let mut guard = match trigger.0.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.0 = Some(now + delay);
            if let Some(f) = followup {
                guard.1 = Some(now + f);
            }
            trigger.1.notify_one();
        };
        loop {
            let Some(comp) = NeoDeskComp::from_env() else {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            };
            let Ok(stream) = UnixStream::connect(comp.events_socket_path()) else {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Ok(ev) = serde_json::from_str::<Event>(line.trim()) {
                            handle_compositor_android_event(ev, &schedule);
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// Long-running lightweight daemon (`neodesk-android-sync.service`) that keeps native `.desktop`
/// launchers & icons automatically in sync with apps installed or removed in Google Play Store (`H263`),
/// suppresses Android's soft on-screen keyboard whenever a physical keyboard is attached (`H271`),
/// and fits every Android window cleanly to its NeoDesk tile across launches and resizes (`H272`).
pub fn watch_android_apps(dirs: &XdgDirs) {
    let _ = crate::prune_orphaned_windows_launchers(dirs);
    spawn_compositor_android_fit_watcher();
    let mut was_running = false;
    let mut last_has_kbd: Option<bool> = None;
    let mut last_gamepads = Vec::new();
    let mut last_specs: Vec<String> = Vec::new();
    loop {
        if session_is_running() {
            let _ = sync_android_apps_once(dirs, true);
            let gamepads = neodesk_core::devices::gamepad_nodes(Path::new("/sys"));
            let has_kbd = neodesk_core::devices::has_physical_keyboard(Path::new("/sys"));
            let sync = collect_waydroid_window_sync();
            // Only invoke the privileged helper on session startup, keyboard or game controller hotplug, or
            // actual Waydroid window-set/geometry changes — zero idle polling or Polkit log spam.
            if !was_running
                || last_has_kbd != Some(has_kbd)
                || last_gamepads != gamepads
                || sync.signature != last_specs
            {
                sync_android_desktop_windows();
                was_running = true;
                last_has_kbd = Some(has_kbd);
                last_gamepads = gamepads;
                last_specs = sync.signature;
            }
            std::thread::sleep(Duration::from_secs(4));
        } else {
            was_running = false;
            last_has_kbd = None;
            last_specs.clear();
            // Near-zero idle overhead while Android runtime is not running.
            std::thread::sleep(Duration::from_secs(10));
        }
    }
}

/// Read the Android Google Services Framework numeric `android_id` used for Google Play Protect
/// device certification (`https://www.google.com/android/uncertified/`) (`H263`).
///
/// # Errors
/// Returns an error if GSF has not generated an `android_id` yet or the helper fails.
pub fn read_play_gsf_id() -> Result<String, String> {
    if !Path::new(HELPER).is_file() {
        return Err("System helper is not installed.".to_owned());
    }
    let id = run_helper(&["android-gsf-id"])?;
    let trimmed = id.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Google Play device ID is not ready yet — launch Google Play Store once first.".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Ensure `GApps` runtime is booted, read the device's GSF `android_id`, copy it to the Wayland
/// clipboard when available, and optionally open Google's official Play Protect certification page.
///
/// # Errors
/// Returns an error if the runtime cannot boot or GSF ID cannot be read.
pub fn certify_play_device(open_browser: bool, on_status: &dyn Fn(&str)) -> Result<String, String> {
    ensure_runtime_ready(false, on_status)?;
    let gsf_id = read_play_gsf_id()?;
    // Copy to clipboard when wl-copy is available so the user can paste directly into Google's certification form.
    if Path::new("/usr/bin/wl-copy").is_file()
        && let Ok(mut child) =
            Command::new("/usr/bin/wl-copy").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write as _;
            let _ = stdin.write_all(gsf_id.as_bytes());
        }
        let _ = child.wait();
    }
    if open_browser {
        let mut run = |argv: &[String]| neodesk_core::launching::spawn_here(argv);
        let _ = neodesk_core::launching::open_target(PLAY_CERTIFY_URL, &mut run);
    }
    Ok(gsf_id)
}

/// Launch **Google Play Store** (`com.android.vending`) seamlessly as a native NeoDesk OS desktop
/// window, ensuring `GApps` + ARM64 translation + real `$HOME` I/O + background package sync daemon
/// are active so any app installed via Play Store appears natively in Applications within seconds (`H263`, `#125`).
///
/// # Errors
/// Returns an error if `GApps` runtime initialization or launching Play Store fails.
pub fn launch_play_store(dirs: &XdgDirs, on_status: &dyn Fn(&str)) -> Result<(), String> {
    launch_play_store_cancellable(dirs, None, on_status)
}

/// Cancellable variant of [`launch_play_store`] used by the immediate frosted-glass setup window (`#125`).
///
/// # Errors
/// Returns an error if canceled, runtime initialization fails, or the Play Store window does not open.
pub fn launch_play_store_cancellable(
    dirs: &XdgDirs,
    cancel: Option<&CancelHandle>,
    on_status: &dyn Fn(&str),
) -> Result<(), String> {
    check_android_web_filter_allowed()?;
    on_status("Starting Google Play Store…");
    launch_android_app_cancellable(PLAY_STORE_PACKAGE, "Google Play Store", true, cancel, on_status)?;
    // Ensure the real-time package integration watcher is running for Play Store installs/uninstalls.
    let _ = Command::new("/usr/bin/systemctl")
        .args(["--user", "start", "neodesk-android-sync.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = sync_android_apps_once(dirs, false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_translation_layer_jargon_from_errors() {
        let msg = sanitize_runtime_error("neodesk-helper: WayDroid container failed to start waydroid LXC container");
        assert!(!msg.to_ascii_lowercase().contains("waydroid"), "leaked waydroid: {msg}");
        assert!(!msg.to_ascii_lowercase().contains("container"), "leaked container: {msg}");
        assert!(!msg.contains("neodesk-helper"), "leaked helper: {msg}");
    }

    #[test]
    fn scrubs_raw_waydroid_desktops_masks_system_entries_and_links_real_user_folders() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: td.path().join("home"),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            state_home: td.path().join("state"),
            cache_home: td.path().join("cache"),
            runtime_dir: Some(td.path().join("run")),
        };
        let apps = dirs.data_home.join("applications");
        let sys_apps = td.path().join("sys-apps");
        fs::create_dir_all(&apps).unwrap();
        fs::create_dir_all(&sys_apps).unwrap();
        fs::write(sys_apps.join("Waydroid.desktop"), "[Desktop Entry]\nName=Waydroid\n").unwrap();
        fs::write(sys_apps.join("wine.desktop"), "[Desktop Entry]\nName=Wine\n").unwrap();
        fs::write(apps.join("waydroid.org.lineageos.jelly.desktop"), "[Desktop Entry]\nName=Browser\n").unwrap();
        fs::write(apps.join("neodesk-android-com.example.app.desktop"), "[Desktop Entry]\nName=Example\n").unwrap();

        scrub_waydroid_desktop_leaks_with_sys_root(&dirs, &sys_apps);

        assert!(!apps.join("waydroid.org.lineageos.jelly.desktop").exists());
        assert!(apps.join("neodesk-android-com.example.app.desktop").is_file());
        let wd_mask = fs::read_to_string(apps.join("Waydroid.desktop")).unwrap();
        assert!(wd_mask.contains("NoDisplay=true") && wd_mask.contains("Hidden=true"));
        let wine_mask = fs::read_to_string(apps.join("wine.desktop")).unwrap();
        assert!(wine_mask.contains("NoDisplay=true") && wine_mask.contains("Hidden=true"));

        // Verify isolated session XDG keeps raw waydroid.*.desktop leaks out of ~/.local/share/applications
        // while preserving real userdata under ~/.local/share/waydroid.
        let iso = prepare_isolated_session_xdg(&dirs).expect("isolated xdg");
        assert!(iso.join("applications").is_dir());
        assert_eq!(fs::read_link(iso.join("waydroid")).expect("symlink"), dirs.data_home.join("waydroid"));
        assert_eq!(list_installed_android_packages(&dirs), vec![("com.example.app".to_owned(), "Example".to_owned())]);

        let sample = "\
Name: Play Store\npackageName: com.android.vending\ncategories:\nName: YouTube\npackageName: com.google.android.youtube\nName: VLC\npackageName: org.videolan.vlc\nName: Settings\npackageName: com.android.settings\n";
        let parsed = parse_waydroid_app_list(sample);
        assert_eq!(parsed.len(), 4);
        assert!(is_system_android_package("com.android.vending"));
        assert!(is_system_android_package("com.android.settings"));
        assert!(is_system_android_package("com.android.calculator2"));
        assert!(is_system_android_package("com.google.android.gms"));
        assert!(is_system_android_package("com.google.android.contacts"));
        assert!(is_system_android_package("com.google.android.apps.restore"));
        assert!(is_system_android_package("android"));
        assert!(is_system_android_package("org.lineageos.jelly"));
        assert!(!is_system_android_package("com.google.android.calculator"));
        assert!(!is_system_android_package("com.google.android.youtube"));
        assert!(!is_system_android_package("com.android.chrome"));
        assert!(!is_system_android_package("org.videolan.vlc"));

        // Verify persisted dynamic system-packages baseline loads cleanly (`#126`).
        let sys_path = android_system_packages_path(&dirs);
        fs::create_dir_all(sys_path.parent().unwrap()).unwrap();
        fs::write(&sys_path, "com.vendor.preinstalled\ncom.google.android.contacts\n").unwrap();
        let loaded = load_system_packages_baseline(&dirs);
        assert!(loaded.contains("com.vendor.preinstalled"));
        assert!(loaded.contains("com.google.android.contacts"));

        // Verify native Wayland scale -> Android logical DPI & GRID_UNIT_PX mapping (`H287`).
        assert_eq!(target_android_dpi_for_scale(1.0), 160);
        assert_eq!(target_android_dpi_for_scale(1.25), 200);
        assert_eq!(target_android_dpi_for_scale(1.5), 240);
        assert_eq!(target_android_dpi_for_scale(2.0), 320);
        assert_eq!(target_android_dpi_for_scale(2.5), 400);
        assert_eq!(target_android_dpi_for_scale(3.0), 480);
        assert_eq!(grid_unit_px_for_scale(1.0), 8);
        assert_eq!(grid_unit_px_for_scale(2.0), 16);
    }

    #[test]
    fn android_window_stability_rejects_zero_sized_and_transient_surfaces() {
        use neodesk_core::compositor::neodesk::WireWindow;

        let make_win = |class: &str, width: i32, height: i32| WireWindow {
            address: "0x1".to_owned(),
            stable_id: "win-1".to_owned(),
            wm_class: class.to_owned(),
            initial_class: class.to_owned(),
            title: "Play Store".to_owned(),
            workspace: "1".to_owned(),
            pid: Some(1234),
            monitor: "eDP-1".to_owned(),
            x: 0,
            y: 0,
            width,
            height,
            floating: false,
            fullscreen: false,
        };

        let class = "waydroid.com.android.vending";
        let stable_for = Duration::from_secs(2);
        let t0 = Instant::now();
        let mut tracker = WindowStabilityTracker::default();

        // 0x0 unmapped surface must NEVER count as visible, though it records saw_any_window.
        let zero = [make_win(class, 0, 0)];
        assert_eq!(tracker.update(&zero, class, t0, stable_for), (false, false));
        assert!(tracker.saw_any_window);
        assert_eq!(tracker.update(&zero, class, t0 + Duration::from_secs(5), stable_for), (false, false));

        // First real picture triggers became_visible but is not stable yet.
        let shown = [make_win(class, 960, 1000)];
        assert_eq!(tracker.update(&shown, class, t0 + Duration::from_secs(6), stable_for), (true, false));
        // If it collapses back to 0x0 during activity handoff, the stability timer must reset.
        assert_eq!(tracker.update(&zero, class, t0 + Duration::from_secs(7), stable_for), (false, false));
        assert_eq!(tracker.update(&shown, class, t0 + Duration::from_secs(8), stable_for), (true, false));
        assert_eq!(tracker.update(&shown, class, t0 + Duration::from_secs(9), stable_for), (false, false));
        // Once it stays non-zero for >= 2 s, stability succeeds.
        assert_eq!(tracker.update(&shown, class, t0 + Duration::from_secs(10), stable_for), (false, true));
    }
}
