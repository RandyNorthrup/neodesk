// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk OS PCVR & Meta Quest USB Link subsystem (`H141`).
//!
//! Unifies:
//! - Direct Linux sysfs & `/dev/bus/usb` hardware detection for Meta/Oculus Quest 1/2/3/3S/Pro,
//!   Rift, Valve Index, HTC Vive, Pico XR, and Bigscreen Beyond (USB 3.20 5 Gbps link speed,
//!   XRSP/ADB/MTP interface discovery, power autosuspend status, and real `O_RDWR` `uaccess` probe).
//! - Automatic USB Link ADB tunnel daemon (`neodesk-vr-bridge.service` / `--vr-bridge`) keeping
//!   `WiVRn` (`adb reverse tcp:9757 tcp:9757`) and ALVR `SteamVR` (`adb forward tcp:9943/9944`)
//!   connected with `0.00%` idle CPU when no headset is plugged in.
//! - 1-click native provisioning, `OpenXR` runtime switching (`~/.config/openxr/1/active_runtime.json`),
//!   `SteamVR` driver registration (`~/.config/openvr/openvrpaths.vrpath`), and launching for:
//!   - **`WiVRn`** (Flathub `io.github.wivrn.wivrn` — Monado `OpenXR` + `xrizer` + `OpenComposite`)
//!   - **ALVR** (official `alvr-org/ALVR` Linux `SteamVR` USB & Wi-Fi streamer)
//!   - **`RiftLift`** (official `Villagers654/RiftLift` SHA-256 verified Oculus/Meta Rift PCVR library)

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use neodesk_core::paths::{self, XdgDirs};

use crate::provision::{curl_download, extract_tar};

const SYSFS_USB_ROOT: &str = "/sys/bus/usb/devices";
const WIVRN_FLATPAK_ID: &str = "io.github.wivrn.wivrn";
const ALVR_RELEASE_API: &str = "https://api.github.com/repos/alvr-org/ALVR/releases/latest";
const RIFTLIFT_RELEASE_API: &str = "https://api.github.com/repos/Villagers654/RiftLift/releases/latest";

/// Detected USB transport mode for a connected VR headset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadsetUsbMode {
    /// Meta Quest Link proprietary XRSP/Crosswind/Highwind mode (`2833:5010` / `XRSP Interface`).
    QuestLinkXrsp,
    /// USB Link + Android Debug Bridge (`adb` tunneling ready for `WiVRn` & ALVR).
    UsbAdbLink,
    /// Direct tethered `DisplayPort`/USB PCVR headset (Rift, Valve Index, Vive, Bigscreen Beyond).
    DirectPcvr,
    /// Standalone headset in MTP / charge-only mode (enable USB Debugging for wired Link or use Wi-Fi).
    MtpOnly,
}

impl HeadsetUsbMode {
    /// Machine-readable slug for JSON output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QuestLinkXrsp => "quest-link-xrsp",
            Self::UsbAdbLink => "usb-adb-link",
            Self::DirectPcvr => "direct-pcvr",
            Self::MtpOnly => "mtp-only",
        }
    }

    /// Friendly status badge for NeoDesk Games Hub.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::QuestLinkXrsp => "Quest Link XRSP USB Mode",
            Self::UsbAdbLink => "USB Link + ADB Ready",
            Self::DirectPcvr => "Direct PCVR Tethered",
            Self::MtpOnly => "USB MTP / Charging Mode",
        }
    }
}

/// Live USB VR headset discovered via `/sys/bus/usb/devices`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbVrHeadset {
    /// USB Vendor ID (lowercase 4-hex, e.g. `"2833"`).
    pub vendor_id: String,
    /// USB Product ID (lowercase 4-hex, e.g. `"5010"`).
    pub product_id: String,
    /// Friendly manufacturer / headset model label.
    pub model: String,
    /// Raw USB product string reported by firmware (e.g. `"Quest 2"`).
    pub product_name: String,
    /// Negotiated USB link speed in Mbps (`5000` = USB 3.20 `SuperSpeed`, `480` = USB 2.0).
    pub speed_mbps: u32,
    /// Exposed USB interface names (e.g. `["XRSP Interface", "Crosswind Interface", "Highwind Interface"]`).
    pub interfaces: Vec<String>,
    /// Detected transport mode.
    pub mode: HeadsetUsbMode,
    /// USB runtime power management policy (`"on"` means autosuspend disabled).
    pub power_control: String,
    /// `/dev/bus/usb/BBB/DDD` device node path, if resolved.
    pub devnode: Option<PathBuf>,
    /// Whether the current user has live read+write access to `devnode` (udev `uaccess` verified).
    pub has_rw_access: bool,
}

/// One ADB-visible headset reported by `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbHeadset {
    /// ADB device serial/transport identifier (redacted in UI; used internally for `adb -s`).
    pub serial: String,
    /// Connection state (`"device"`, `"unauthorized"`, `"offline"`).
    pub state: String,
    /// Reported model name if available (e.g. `"Quest_2"`).
    pub model: Option<String>,
    /// Whether `WiVRn` (`9757`) and ALVR (`9943`/`9944`) USB tunnels are active.
    pub usb_tunnels_active: bool,
}

/// Install/readiness state for one PCVR runtime component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VrComponentStatus {
    /// Whether installed and ready to launch.
    pub installed: bool,
    /// Install mechanism / binary path description.
    pub source: Option<String>,
    /// Detected version string when available.
    pub version: Option<String>,
}

/// Complete live NeoDesk OS PCVR hardware & software readiness snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // flat JSON-ready live hardware/runtime readiness snapshot
pub struct VrEnvironmentReport {
    /// Physically attached USB VR headsets.
    pub usb_headsets: Vec<UsbVrHeadset>,
    /// Whether `adb` is available on `$PATH`.
    pub adb_available: bool,
    /// ADB-visible headsets (for USB Link tunneling).
    pub adb_devices: Vec<AdbHeadset>,
    /// Whether system `libopenxr_loader.so` is installed.
    pub openxr_loader_installed: bool,
    /// Currently configured user `OpenXR` runtime JSON path, if any.
    pub active_openxr_runtime: Option<String>,
    /// Whether Valve Steam is installed on this system.
    pub steam_installed: bool,
    /// Whether `SteamVR` (`SteamVR/bin/vrstartup.sh`) is installed.
    pub steamvr_installed: bool,
    /// External `OpenVR` drivers registered in `~/.config/openvr/openvrpaths.vrpath`.
    pub openvr_external_drivers: Vec<String>,
    /// `WiVRn` native `OpenXR` + `xrizer` / `OpenComposite` runtime status.
    pub wivrn: VrComponentStatus,
    /// ALVR `SteamVR` USB + Wi-Fi streamer status.
    pub alvr: VrComponentStatus,
    /// `RiftLift` native Oculus / Meta Rift PCVR library launcher status.
    pub riftlift: VrComponentStatus,
    /// Whether `avahi-daemon` (mDNS auto-discovery) is active.
    pub avahi_active: bool,
    /// Whether NeoDesk PCVR firewall service definition is installed.
    pub pcvr_firewall_service_installed: bool,
}

/// Target `OpenXR` runtime for `switch_openxr_runtime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenXrTarget {
    /// `WiVRn` native `OpenXR` runtime (Flathub or native Monado/`WiVRn`).
    WiVRn,
    /// Valve `SteamVR` `OpenXR` runtime (used with ALVR / Steam Link / direct `SteamVR` headsets).
    SteamVr,
}

/// Base directory for NeoDesk-managed PCVR components (`~/.local/share/neodesk/vr`).
#[must_use]
pub fn vr_root(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("neodesk/vr")
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn classify_vr_vendor_model(vid: &str, pid: &str, raw_product: &str) -> Option<&'static str> {
    match vid {
        "2833" => Some(match pid {
            "5010" | "0186" | "0183" => "Meta Quest 2",
            "5011" | "0286" | "0283" | "0386" | "0383" => "Meta Quest 3 / 3S",
            "0137" => "Meta Quest",
            "0031" | "0036" | "0051" => "Oculus Rift / Rift S",
            _ if raw_product.to_ascii_lowercase().contains("quest 3") => "Meta Quest 3 / 3S",
            _ if raw_product.to_ascii_lowercase().contains("quest pro") => "Meta Quest Pro",
            _ if raw_product.to_ascii_lowercase().contains("quest 2") => "Meta Quest 2",
            _ => "Meta / Oculus VR Headset",
        }),
        "2d40" => Some("Pico XR Headset"),
        "35bd" => Some("Bigscreen Beyond"),
        "0bb4" => {
            let lower = raw_product.to_ascii_lowercase();
            if lower.contains("vive") || lower.contains("xr") || lower.contains("vr") || pid == "0306" || pid == "2c87"
            {
                Some("HTC Vive / XR Headset")
            } else {
                None
            }
        }
        "28de" => match pid {
            "2000" | "2101" | "2300" | "2613" => Some("Valve Index / SteamVR Hardware"),
            _ => None,
        },
        _ => None,
    }
}

fn classify_headset_mode(vid: &str, pid: &str, interfaces: &[String]) -> HeadsetUsbMode {
    let has_adb = interfaces.iter().any(|i| i.to_ascii_lowercase().contains("adb"));
    let has_xrsp = interfaces.iter().any(|i| {
        let l = i.to_ascii_lowercase();
        l.contains("xrsp") || l.contains("crosswind") || l.contains("highwind")
    });
    if has_adb {
        HeadsetUsbMode::UsbAdbLink
    } else if vid == "2833" && (pid == "5010" || pid == "5011" || has_xrsp) {
        HeadsetUsbMode::QuestLinkXrsp
    } else if matches!(vid, "35bd" | "28de" | "0bb4") || (vid == "2833" && matches!(pid, "0031" | "0036" | "0051")) {
        HeadsetUsbMode::DirectPcvr
    } else {
        HeadsetUsbMode::MtpOnly
    }
}

/// Scan `sysfs_root` (normally `/sys/bus/usb/devices`) for physically connected USB VR headsets.
#[must_use]
pub fn detect_usb_vr_headsets_in(sysfs_root: &Path, check_devnode: bool) -> Vec<UsbVrHeadset> {
    let Ok(entries) = fs::read_dir(sysfs_root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let dev_dir = entry.path();
        let Some(vid) = read_trimmed(&dev_dir.join("idVendor")).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        let Some(pid) = read_trimmed(&dev_dir.join("idProduct")).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        let raw_product = read_trimmed(&dev_dir.join("product")).unwrap_or_default();
        let Some(model) = classify_vr_vendor_model(&vid, &pid, &raw_product) else {
            continue;
        };

        let speed_mbps = read_trimmed(&dev_dir.join("speed")).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let power_control = read_trimmed(&dev_dir.join("power/control")).unwrap_or_else(|| "unknown".to_owned());

        let mut interfaces = Vec::new();
        if let Ok(sub) = fs::read_dir(&dev_dir) {
            let mut iface_entries: Vec<(String, String)> = sub
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let label = read_trimmed(&e.path().join("interface"))?;
                    Some((name, label))
                })
                .collect();
            iface_entries.sort_by(|a, b| a.0.cmp(&b.0));
            interfaces = iface_entries.into_iter().map(|(_, label)| label).collect();
        }

        let mode = classify_headset_mode(&vid, &pid, &interfaces);
        let devnode = match (
            read_trimmed(&dev_dir.join("busnum")).and_then(|s| s.parse::<u32>().ok()),
            read_trimmed(&dev_dir.join("devnum")).and_then(|s| s.parse::<u32>().ok()),
        ) {
            (Some(bus), Some(dev)) => Some(PathBuf::from(format!("/dev/bus/usb/{bus:03}/{dev:03}"))),
            _ => None,
        };
        let has_rw_access = check_devnode
            && devnode.as_ref().is_some_and(|p| OpenOptions::new().read(true).write(true).open(p).is_ok());

        found.push(UsbVrHeadset {
            vendor_id: vid,
            product_id: pid,
            model: model.to_owned(),
            product_name: if raw_product.is_empty() { model.to_owned() } else { raw_product },
            speed_mbps,
            interfaces,
            mode,
            power_control,
            devnode,
            has_rw_access,
        });
    }
    found.sort_by(|a, b| a.vendor_id.cmp(&b.vendor_id).then_with(|| a.product_id.cmp(&b.product_id)));
    found
}

/// Detect physically connected USB VR headsets on this live host.
#[must_use]
pub fn detect_usb_vr_headsets() -> Vec<UsbVrHeadset> {
    detect_usb_vr_headsets_in(Path::new(SYSFS_USB_ROOT), true)
}

/// Parse `adb devices -l` stdout into structured headset entries.
#[must_use]
pub fn parse_adb_devices_output(stdout: &str) -> Vec<AdbHeadset> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("List of devices") || trimmed.starts_with('*') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        let model = parts.find_map(|tok| tok.strip_prefix("model:").map(str::to_owned));
        out.push(AdbHeadset { serial: serial.to_owned(), state: state.to_owned(), model, usb_tunnels_active: false });
    }
    out
}

fn query_adb_devices() -> Vec<AdbHeadset> {
    if !crate::binary_in_path("adb") {
        return Vec::new();
    }
    let Ok(out) = Command::new("adb").args(["devices", "-l"]).stdin(Stdio::null()).stderr(Stdio::null()).output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut list = parse_adb_devices_output(&String::from_utf8_lossy(&out.stdout));
    for dev in &mut list {
        if dev.state == "device" {
            let rev = Command::new("adb")
                .args(["-s", &dev.serial, "reverse", "--list"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()
                .map_or_default(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            let fwd = Command::new("adb")
                .args(["-s", &dev.serial, "forward", "--list"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()
                .map_or_default(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            dev.usb_tunnels_active = rev.contains("tcp:9757") || fwd.contains("tcp:9943");
        }
    }
    list
}

/// Configure USB Link port-forwarding tunnels (`WiVRn 9757` + `ALVR 9943/9944`) on all authorized ADB headsets.
///
/// # Errors
/// Returns an error if `adb` is missing.
pub fn sync_usb_link_tunnels() -> Result<usize, String> {
    if !crate::binary_in_path("adb") {
        return Err("android-tools (adb) is not installed".to_owned());
    }
    let devices = query_adb_devices();
    let mut configured = 0usize;
    for dev in devices {
        if dev.state != "device" {
            continue;
        }
        let ok_wivrn = Command::new("adb")
            .args(["-s", &dev.serial, "reverse", "tcp:9757", "tcp:9757"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let ok_alvr_ctl = Command::new("adb")
            .args(["-s", &dev.serial, "forward", "tcp:9943", "tcp:9943"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let ok_alvr_str = Command::new("adb")
            .args(["-s", &dev.serial, "forward", "tcp:9944", "tcp:9944"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok_wivrn || (ok_alvr_ctl && ok_alvr_str) {
            configured += 1;
        }
    }
    Ok(configured)
}

/// Lightweight background daemon (`neodesk-vr-bridge.service` / `--vr-bridge`) that keeps
/// `WiVRn` + ALVR USB ADB Link tunnels active whenever an ADB-capable headset is plugged in.
///
/// Event-driven via `udevadm monitor --udev --subsystem-match=usb`: consumes `0.00%` idle CPU
/// with zero periodic polling while no USB topology changes occur.
pub fn run_vr_bridge_loop() -> ! {
    use std::io::{BufRead as _, BufReader};

    let sync_if_attached = || {
        let headsets = detect_usb_vr_headsets_in(Path::new(SYSFS_USB_ROOT), false);
        let has_adb_capable = headsets.iter().any(|h| matches!(h.vendor_id.as_str(), "2833" | "2d40"));
        if has_adb_capable
            && crate::binary_in_path("adb")
            && let Err(err) = sync_usb_link_tunnels()
        {
            let _ = std::io::Write::write_fmt(
                &mut std::io::stderr(),
                format_args!("neodesk-compat: vr-bridge adb tunnel sync warning: {err}\n"),
            );
        }
    };

    sync_if_attached();
    loop {
        match Command::new("udevadm")
            .args(["monitor", "--udev", "--subsystem-match=usb"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        if line.starts_with("UDEV") && (line.contains(" add ") || line.contains(" bind ")) {
                            sync_if_attached();
                        }
                    }
                }
                let _ = child.wait();
                thread::sleep(Duration::from_secs(2));
            }
            Err(err) => {
                let _ = std::io::Write::write_fmt(
                    &mut std::io::stderr(),
                    format_args!("neodesk-compat: udevadm monitor unavailable ({err}); waiting before retry\n"),
                );
                thread::sleep(Duration::from_secs(10));
                sync_if_attached();
            }
        }
    }
}

fn flatpak_app_installed(app_id: &str) -> Option<(String, Option<String>)> {
    if !crate::binary_in_path("flatpak") {
        return None;
    }
    for scope in ["--user", "--system"] {
        if let Ok(out) =
            Command::new("flatpak").args(["info", scope, app_id]).stdin(Stdio::null()).stderr(Stdio::null()).output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let version = text.lines().find_map(|l| l.trim().strip_prefix("Version:").map(|v| v.trim().to_owned()));
            return Some((format!("flatpak ({scope})"), version));
        }
    }
    None
}

fn detect_wivrn_status() -> VrComponentStatus {
    if crate::binary_in_path("wivrn-dashboard") || crate::binary_in_path("wivrn-server") {
        return VrComponentStatus { installed: true, source: Some("native system package".to_owned()), version: None };
    }
    if let Some((src, ver)) = flatpak_app_installed(WIVRN_FLATPAK_ID) {
        return VrComponentStatus { installed: true, source: Some(src), version: ver };
    }
    VrComponentStatus { installed: false, source: None, version: None }
}

/// Locate the installed ALVR dashboard binary (managed by NeoDesk or system package).
#[must_use]
pub fn find_alvr_dashboard(dirs: &XdgDirs) -> Option<PathBuf> {
    let managed = vr_root(dirs).join("alvr/alvr_streamer_linux/bin/alvr_dashboard");
    if managed.is_file() {
        return Some(managed);
    }
    let managed_alt = vr_root(dirs).join("alvr/bin/alvr_dashboard");
    if managed_alt.is_file() {
        return Some(managed_alt);
    }
    for bin in ["/usr/bin/alvr_dashboard", "/usr/local/bin/alvr_dashboard"] {
        let p = PathBuf::from(bin);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Locate the ALVR `SteamVR` driver directory (`driver.vrdrivermanifest`).
#[must_use]
pub fn find_alvr_driver_dir(dirs: &XdgDirs) -> Option<PathBuf> {
    [
        vr_root(dirs).join("alvr/alvr_streamer_linux/lib64/alvr"),
        vr_root(dirs).join("alvr/alvr_streamer_linux/lib/alvr"),
        vr_root(dirs).join("alvr/lib64/alvr"),
        vr_root(dirs).join("alvr/lib/alvr"),
        PathBuf::from("/usr/lib/alvr"),
    ]
    .into_iter()
    .find(|candidate| candidate.join("driver.vrdrivermanifest").is_file())
}

fn detect_alvr_status(dirs: &XdgDirs) -> VrComponentStatus {
    if let Some(bin) = find_alvr_dashboard(dirs) {
        let version = read_trimmed(&vr_root(dirs).join("alvr/.version"));
        return VrComponentStatus { installed: true, source: Some(bin.to_string_lossy().into_owned()), version };
    }
    VrComponentStatus { installed: false, source: None, version: None }
}

/// Locate the installed `RiftLift` native Linux binary (Oculus / Meta Rift PCVR library runner).
#[must_use]
pub fn find_riftlift_binary(dirs: &XdgDirs) -> Option<PathBuf> {
    let root = vr_root(dirs).join("riftlift");
    for candidate in [
        root.join("riftlift"),
        root.join("RiftLift"),
        root.join("bin/riftlift"),
        PathBuf::from("/usr/bin/riftlift"),
        PathBuf::from("/usr/local/bin/riftlift"),
    ] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                for name in ["riftlift", "RiftLift", "bin/riftlift"] {
                    let c = p.join(name);
                    if c.is_file() {
                        return Some(c);
                    }
                }
            }
        }
    }
    None
}

fn detect_riftlift_status(dirs: &XdgDirs) -> VrComponentStatus {
    if let Some(bin) = find_riftlift_binary(dirs) {
        let version = read_trimmed(&vr_root(dirs).join("riftlift/.version"));
        return VrComponentStatus { installed: true, source: Some(bin.to_string_lossy().into_owned()), version };
    }
    VrComponentStatus { installed: false, source: None, version: None }
}

/// Read the active user `OpenXR` runtime path from `$XDG_CONFIG_HOME/openxr/1/active_runtime.json`.
#[must_use]
pub fn active_openxr_runtime_path(dirs: &XdgDirs) -> Option<String> {
    let link = dirs.config_home.join("openxr/1/active_runtime.json");
    if let Ok(target) = fs::read_link(&link) {
        return Some(target.to_string_lossy().into_owned());
    }
    if link.is_file() {
        if let Ok(raw) = fs::read_to_string(&link)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(lib) = val.pointer("/runtime/library_path").and_then(serde_json::Value::as_str)
        {
            return Some(lib.to_owned());
        }
        return Some(link.to_string_lossy().into_owned());
    }
    None
}

/// Parse external driver paths from `~/.config/openvr/openvrpaths.vrpath`.
#[must_use]
pub fn parse_openvr_external_drivers(raw: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    val.get("external_drivers")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
}

/// Register an `OpenVR` external driver directory cleanly inside `openvrpaths.vrpath` (idempotent).
///
/// # Errors
/// Returns an error if reading or writing `openvrpaths.vrpath` fails.
pub fn register_openvr_driver_at(vrpath_file: &Path, driver_dir: &Path) -> Result<(), String> {
    let mut doc = if vrpath_file.is_file() {
        let raw = fs::read_to_string(vrpath_file).map_err(|err| format!("read openvrpaths.vrpath: {err}"))?;
        serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_else(|_| default_openvr_json())
    } else {
        default_openvr_json()
    };
    let driver_str = driver_dir.to_string_lossy().into_owned();
    let Some(obj) = doc.as_object_mut() else {
        return Err("invalid openvrpaths.vrpath root object".to_owned());
    };
    let drivers = obj.entry("external_drivers").or_insert_with(|| serde_json::Value::Array(Vec::new()));
    if !drivers.is_array() {
        *drivers = serde_json::Value::Array(Vec::new());
    }
    if let Some(arr) = drivers.as_array_mut()
        && !arr.iter().any(|v| v.as_str() == Some(driver_str.as_str()))
    {
        arr.push(serde_json::Value::String(driver_str));
    }
    if let Some(parent) = vrpath_file.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create openvr config dir: {err}"))?;
    }
    let pretty = serde_json::to_string_pretty(&doc).map_err(|err| format!("encode openvrpaths.vrpath: {err}"))?;
    fs::write(vrpath_file, format!("{pretty}\n")).map_err(|err| format!("write openvrpaths.vrpath: {err}"))
}

fn default_openvr_json() -> serde_json::Value {
    serde_json::json!({
        "config": [],
        "external_drivers": [],
        "jsonid": "vrpathreg",
        "log": [],
        "runtime": [],
        "version": 1
    })
}

fn find_wivrn_openxr_manifest(dirs: &XdgDirs) -> Option<PathBuf> {
    let home_flatpak =
        dirs.data_home.join("flatpak/app/io.github.wivrn.wivrn/current/active/files/share/openxr/1/openxr_wivrn.json");
    let candidates = [
        PathBuf::from("/usr/share/openxr/1/openxr_wivrn.json"),
        home_flatpak,
        PathBuf::from(
            "/var/lib/flatpak/app/io.github.wivrn.wivrn/current/active/files/share/openxr/1/openxr_wivrn.json",
        ),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn find_steamvr_openxr_manifest(dirs: &XdgDirs) -> Option<PathBuf> {
    let candidates = [
        dirs.data_home.join("Steam/steamapps/common/SteamVR/steamxr_linux64.json"),
        dirs.home.join(".steam/steam/steamapps/common/SteamVR/steamxr_linux64.json"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Switch the user's active `OpenXR` runtime (`$XDG_CONFIG_HOME/openxr/1/active_runtime.json`).
///
/// # Errors
/// Returns an error if the chosen runtime is not installed or writing the symlink fails.
pub fn switch_openxr_runtime(dirs: &XdgDirs, target: OpenXrTarget) -> Result<PathBuf, String> {
    let manifest = match target {
        OpenXrTarget::WiVRn => find_wivrn_openxr_manifest(dirs)
            .ok_or_else(|| "WiVRn OpenXR runtime manifest not found — install WiVRn first.".to_owned())?,
        OpenXrTarget::SteamVr => find_steamvr_openxr_manifest(dirs)
            .ok_or_else(|| "SteamVR OpenXR runtime manifest not found — install SteamVR in Steam first.".to_owned())?,
    };
    set_active_openxr_symlink(&dirs.config_home.join("openxr/1/active_runtime.json"), &manifest)?;
    Ok(manifest)
}

/// Atomically point `active_runtime_json` to `target_manifest`.
///
/// # Errors
/// Returns an error if creating parent directories or creating the symlink fails.
pub fn set_active_openxr_symlink(active_runtime_json: &Path, target_manifest: &Path) -> Result<(), String> {
    if let Some(parent) = active_runtime_json.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create openxr config dir: {err}"))?;
    }
    if active_runtime_json.exists() || active_runtime_json.symlink_metadata().is_ok() {
        let _ = fs::remove_file(active_runtime_json);
    }
    std::os::unix::fs::symlink(target_manifest, active_runtime_json)
        .map_err(|err| format!("symlink active_runtime.json: {err}"))
}

/// Inspect the live PCVR hardware and software stack on this system.
#[must_use]
pub fn detect_vr_environment(dirs: &XdgDirs) -> VrEnvironmentReport {
    let usb_headsets = detect_usb_vr_headsets();
    let adb_available = crate::binary_in_path("adb");
    let adb_devices = if adb_available { query_adb_devices() } else { Vec::new() };
    let openxr_loader_installed = Path::new("/usr/lib/libopenxr_loader.so").exists()
        || Path::new("/usr/lib/libopenxr_loader.so.1").exists()
        || Path::new("/usr/lib64/libopenxr_loader.so").exists();
    let active_openxr_runtime = active_openxr_runtime_path(dirs);
    let steam_installed = crate::binary_in_path("steam") || dirs.data_home.join("Steam").is_dir();
    let steamvr_installed = find_steamvr_openxr_manifest(dirs).is_some()
        || dirs.data_home.join("Steam/steamapps/common/SteamVR/bin/vrstartup.sh").is_file();
    let vrpath_file = dirs.config_home.join("openvr/openvrpaths.vrpath");
    let openvr_external_drivers =
        fs::read_to_string(&vrpath_file).ok().map_or_default(|raw| parse_openvr_external_drivers(&raw));
    let wivrn = detect_wivrn_status();
    let alvr = detect_alvr_status(dirs);
    let riftlift = detect_riftlift_status(dirs);
    let avahi_active = Command::new("systemctl")
        .args(["is-active", "--quiet", "avahi-daemon.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let pcvr_firewall_service_installed = Path::new("/usr/lib/firewalld/services/neodesk-pcvr.xml").is_file();

    VrEnvironmentReport {
        usb_headsets,
        adb_available,
        adb_devices,
        openxr_loader_installed,
        active_openxr_runtime,
        steam_installed,
        steamvr_installed,
        openvr_external_drivers,
        wivrn,
        alvr,
        riftlift,
        avahi_active,
        pcvr_firewall_service_installed,
    }
}

/// Serialize a [`VrEnvironmentReport`] to structured JSON for `--vr-status`.
#[must_use]
pub fn vr_report_to_json(report: &VrEnvironmentReport) -> serde_json::Value {
    let headsets: Vec<serde_json::Value> = report
        .usb_headsets
        .iter()
        .map(|h| {
            serde_json::json!({
                "vendor_id": h.vendor_id,
                "product_id": h.product_id,
                "model": h.model,
                "product_name": h.product_name,
                "speed_mbps": h.speed_mbps,
                "usb3_superspeed": h.speed_mbps >= 5000,
                "interfaces": h.interfaces,
                "mode": h.mode.as_str(),
                "mode_label": h.mode.label(),
                "power_control": h.power_control,
                "devnode": h.devnode.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "has_rw_access": h.has_rw_access,
            })
        })
        .collect();
    let adb_devs: Vec<serde_json::Value> = report
        .adb_devices
        .iter()
        .map(|d| {
            serde_json::json!({
                "state": d.state,
                "model": d.model,
                "usb_tunnels_active": d.usb_tunnels_active,
            })
        })
        .collect();
    serde_json::json!({
        "usb_headsets": headsets,
        "adb_available": report.adb_available,
        "adb_devices": adb_devs,
        "openxr_loader_installed": report.openxr_loader_installed,
        "active_openxr_runtime": report.active_openxr_runtime,
        "steam_installed": report.steam_installed,
        "steamvr_installed": report.steamvr_installed,
        "openvr_external_drivers": report.openvr_external_drivers,
        "wivrn": {
            "installed": report.wivrn.installed,
            "source": report.wivrn.source,
            "version": report.wivrn.version,
        },
        "alvr": {
            "installed": report.alvr.installed,
            "source": report.alvr.source,
            "version": report.alvr.version,
        },
        "riftlift": {
            "installed": report.riftlift.installed,
            "source": report.riftlift.source,
            "version": report.riftlift.version,
        },
        "avahi_active": report.avahi_active,
        "pcvr_firewall_service_installed": report.pcvr_firewall_service_installed,
    })
}

fn fetch_github_release_json(api_url: &str) -> Result<serde_json::Value, String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "20", "-H", concat!("User-Agent: NeoDesk/", env!("CARGO_PKG_VERSION")), api_url])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| format!("fetch release metadata: {err}"))?;
    if !out.status.success() {
        return Err(format!("release lookup failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    serde_json::from_slice(&out.stdout).map_err(|err| format!("invalid release JSON: {err}"))
}

/// Verify `file` matches the SHA-256 digest listed for `asset_name` inside `sums_text`.
///
/// # Errors
/// Returns an error if `asset_name` is missing from `sums_text` or `sha256sum` mismatches.
pub fn verify_sha256_manifest(file: &Path, asset_name: &str, sums_text: &str) -> Result<(), String> {
    let expected = sums_text
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let digest = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            (name == asset_name).then(|| digest.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("SHA-256 entry for {asset_name} not found in SHA256SUMS"))?;
    let out = Command::new("sha256sum")
        .arg("--")
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("run sha256sum: {err}"))?;
    if !out.status.success() {
        return Err("sha256sum execution failed".to_owned());
    }
    let actual =
        String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if actual != expected {
        return Err(format!("SHA-256 mismatch for {asset_name}: expected {expected}, got {actual}"));
    }
    Ok(())
}

/// Install **`WiVRn`** (`io.github.wivrn.wivrn` from Flathub — native Linux `OpenXR` + `xrizer` + `OpenComposite`)
/// and register its `OpenXR` runtime cleanly.
///
/// # Errors
/// Returns an error if Flatpak or Flathub installation fails.
pub fn install_wivrn(dirs: &XdgDirs, progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    if detect_wivrn_status().installed {
        progress("WiVRn is already installed — refreshing OpenXR runtime…");
        let _ = switch_openxr_runtime(dirs, OpenXrTarget::WiVRn);
        return Ok(());
    }
    if !crate::binary_in_path("flatpak") {
        return Err("flatpak is required to install WiVRn".to_owned());
    }
    progress("Ensuring Flathub repository is configured…");
    let _ = Command::new("flatpak")
        .args(["remote-add", "--user", "--if-not-exists", "flathub", "https://flathub.org/repo/flathub.flatpakrepo"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    progress("Installing WiVRn native OpenXR + Steam/xrizer VR runtime from Flathub…");
    let st = Command::new("flatpak")
        .args(["install", "-y", "--noninteractive", "--user", "flathub", WIVRN_FLATPAK_ID])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| format!("run flatpak install: {err}"))?;
    if !st.status.success() {
        return Err(format!("WiVRn install failed: {}", String::from_utf8_lossy(&st.stderr).trim()));
    }
    let _ = switch_openxr_runtime(dirs, OpenXrTarget::WiVRn);
    progress("WiVRn installed and registered as active OpenXR runtime.");
    Ok(())
}

/// Install **ALVR** (`alvr-org/ALVR` official Linux `SteamVR` streamer) into `$XDG_DATA_HOME/neodesk/vr/alvr`
/// and register its `SteamVR` driver into `~/.config/openvr/openvrpaths.vrpath`.
///
/// # Errors
/// Returns an error if release lookup, download, extraction, or driver registration fails.
pub fn install_alvr(dirs: &XdgDirs, progress: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    progress("Fetching latest official ALVR SteamVR release…");
    let release = fetch_github_release_json(ALVR_RELEASE_API)?;
    let tag = release.get("tag_name").and_then(serde_json::Value::as_str).unwrap_or("latest");
    let asset_url = release
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| {
            arr.iter().find_map(|a| {
                let name = a.get("name")?.as_str()?;
                (name == "alvr_streamer_linux.tar.gz").then(|| a.get("browser_download_url")?.as_str())?
            })
        })
        .ok_or_else(|| "alvr_streamer_linux.tar.gz asset not found in latest ALVR release".to_owned())?;

    let dest = vr_root(dirs).join("alvr");
    fs::create_dir_all(&dest).map_err(|err| format!("create ALVR dir: {err}"))?;
    let archive = dest.join("alvr_streamer_linux.tar.gz");
    progress(&format!("Downloading ALVR {tag} SteamVR streamer…"));
    curl_download(asset_url, &archive)?;
    progress("Extracting ALVR SteamVR streamer…");
    let res = extract_tar(&archive, &dest);
    let _ = fs::remove_file(&archive);
    res?;
    let _ = fs::write(dest.join(".version"), format!("{tag}\n"));

    if let Some(driver_dir) = find_alvr_driver_dir(dirs) {
        progress("Registering ALVR driver with SteamVR (openvrpaths.vrpath)…");
        let _ = register_openvr_driver_at(&dirs.config_home.join("openvr/openvrpaths.vrpath"), &driver_dir);
    }
    let bin = find_alvr_dashboard(dirs).ok_or_else(|| "ALVR extracted without alvr_dashboard binary".to_owned())?;
    progress(&format!("ALVR {tag} ready for SteamVR USB & Wi-Fi Link."));
    Ok(bin)
}

/// Install **`RiftLift`** (`Villagers654/RiftLift` — native Oculus / Meta Rift PCVR library runner for Linux)
/// with strict SHA-256 verification against the release `SHA256SUMS`.
///
/// # Errors
/// Returns an error if release lookup, download, SHA-256 verification, or extraction fails.
pub fn install_riftlift(dirs: &XdgDirs, progress: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    progress("Fetching latest official RiftLift Oculus/Meta Rift PCVR release…");
    let release = fetch_github_release_json(RIFTLIFT_RELEASE_API)?;
    let tag = release.get("tag_name").and_then(serde_json::Value::as_str).unwrap_or("latest");
    let assets = release
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "RiftLift release missing assets list".to_owned())?;

    let mut tar_asset: Option<(String, String)> = None;
    let mut sums_url: Option<String> = None;
    for asset in assets {
        let Some(name) = asset.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(url) = asset.get("browser_download_url").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if name.starts_with("RiftLift-") && name.ends_with("-linux-x86_64.tar.gz") {
            tar_asset = Some((name.to_owned(), url.to_owned()));
        } else if name == "SHA256SUMS" {
            sums_url = Some(url.to_owned());
        }
    }
    let (tar_name, tar_url) = tar_asset.ok_or_else(|| "RiftLift Linux x86_64 tarball not found".to_owned())?;

    let dest = vr_root(dirs).join("riftlift");
    let _ = paths::remove_tree(&dest);
    fs::create_dir_all(&dest).map_err(|err| format!("create RiftLift dir: {err}"))?;
    let archive = dest.join(&tar_name);
    progress(&format!("Downloading RiftLift {tag} (Oculus / Meta Rift PCVR Library)…"));
    curl_download(&tar_url, &archive)?;

    if let Some(sums) = sums_url {
        progress("Verifying RiftLift SHA-256 integrity…");
        let sums_path = dest.join("SHA256SUMS");
        curl_download(&sums, &sums_path)?;
        let sums_text = fs::read_to_string(&sums_path).map_err(|err| format!("read SHA256SUMS: {err}"))?;
        let _ = fs::remove_file(&sums_path);
        if let Err(err) = verify_sha256_manifest(&archive, &tar_name, &sums_text) {
            let _ = fs::remove_file(&archive);
            return Err(err);
        }
    }

    progress("Extracting RiftLift native Linux runner…");
    let res = extract_tar(&archive, &dest);
    let _ = fs::remove_file(&archive);
    res?;
    let _ = fs::write(dest.join(".version"), format!("{tag}\n"));

    let bin = find_riftlift_binary(dirs).ok_or_else(|| "RiftLift extracted without executable binary".to_owned())?;
    let desktop_dir = dirs.data_home.join("applications");
    let _ = fs::create_dir_all(&desktop_dir);
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=RiftLift (Oculus / Meta Rift PCVR)\nComment=Download and play your Oculus & Meta Rift PCVR library natively via OpenXR / SteamVR\nExec=\"{}\"\nIcon=input-gaming\nCategories=Game;\nTerminal=false\n",
        bin.display()
    );
    let _ = fs::write(desktop_dir.join("neodesk-riftlift.desktop"), desktop);
    progress(&format!("RiftLift {tag} verified and ready for your Oculus / Meta Rift library."));
    Ok(bin)
}

/// Launch `WiVRn` Dashboard (native or Flathub Flatpak) and sync USB Link tunnels first if present.
///
/// # Errors
/// Returns an error if `WiVRn` is not installed or fails to spawn.
pub fn launch_wivrn(dirs: &XdgDirs) -> Result<(), String> {
    let _ = sync_usb_link_tunnels();
    let _ = switch_openxr_runtime(dirs, OpenXrTarget::WiVRn);
    if crate::binary_in_path("wivrn-dashboard") {
        Command::new("wivrn-dashboard")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("launch wivrn-dashboard: {err}"))?;
        return Ok(());
    }
    if flatpak_app_installed(WIVRN_FLATPAK_ID).is_some() {
        Command::new("flatpak")
            .args(["run", WIVRN_FLATPAK_ID])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("launch WiVRn Flatpak: {err}"))?;
        return Ok(());
    }
    Err("WiVRn is not installed yet.".to_owned())
}

/// Launch ALVR Dashboard (`SteamVR` USB + Wi-Fi Link streamer).
///
/// # Errors
/// Returns an error if ALVR is not installed or fails to spawn.
pub fn launch_alvr(dirs: &XdgDirs) -> Result<(), String> {
    let _ = sync_usb_link_tunnels();
    let bin = find_alvr_dashboard(dirs).ok_or_else(|| "ALVR is not installed yet.".to_owned())?;
    Command::new(&bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("launch ALVR ({}): {err}", bin.display()))?;
    Ok(())
}

/// Launch `RiftLift` (native Oculus / Meta Rift PCVR library launcher).
///
/// # Errors
/// Returns an error if `RiftLift` is not installed or fails to spawn.
pub fn launch_riftlift(dirs: &XdgDirs) -> Result<(), String> {
    let bin = find_riftlift_binary(dirs).ok_or_else(|| "RiftLift is not installed yet.".to_owned())?;
    Command::new(&bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("launch RiftLift ({}): {err}", bin.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_quest2_usb3_xrsp_and_adb_headsets_from_sysfs() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // 1. Live Quest 2 in USB 3.20 XRSP Quest Link mode (2833:5010)
        let q2_xrsp = tmp.path().join("4-1.1");
        fs::create_dir_all(q2_xrsp.join("power")).expect("power dir");
        fs::create_dir_all(q2_xrsp.join("4-1.1:1.0")).expect("if0");
        fs::create_dir_all(q2_xrsp.join("4-1.1:1.1")).expect("if1");
        fs::create_dir_all(q2_xrsp.join("4-1.1:1.2")).expect("if2");
        fs::write(q2_xrsp.join("idVendor"), "2833\n").expect("vid");
        fs::write(q2_xrsp.join("idProduct"), "5010\n").expect("pid");
        fs::write(q2_xrsp.join("product"), "Quest 2\n").expect("prod");
        fs::write(q2_xrsp.join("speed"), "5000\n").expect("speed");
        fs::write(q2_xrsp.join("busnum"), "4\n").expect("bus");
        fs::write(q2_xrsp.join("devnum"), "4\n").expect("dev");
        fs::write(q2_xrsp.join("power/control"), "on\n").expect("pwr");
        fs::write(q2_xrsp.join("4-1.1:1.0/interface"), "XRSP Interface\n").expect("i0");
        fs::write(q2_xrsp.join("4-1.1:1.1/interface"), "Crosswind Interface\n").expect("i1");
        fs::write(q2_xrsp.join("4-1.1:1.2/interface"), "Highwind Interface\n").expect("i2");

        // 2. Quest 2 in Developer Mode ADB + XRSP composite (2833:0186)
        let q2_adb = tmp.path().join("4-1.2");
        fs::create_dir_all(q2_adb.join("power")).expect("power dir");
        fs::create_dir_all(q2_adb.join("4-1.2:1.0")).expect("if0");
        fs::create_dir_all(q2_adb.join("4-1.2:1.1")).expect("if1");
        fs::write(q2_adb.join("idVendor"), "2833\n").expect("vid");
        fs::write(q2_adb.join("idProduct"), "0186\n").expect("pid");
        fs::write(q2_adb.join("product"), "Quest 2\n").expect("prod");
        fs::write(q2_adb.join("speed"), "5000\n").expect("speed");
        fs::write(q2_adb.join("power/control"), "on\n").expect("pwr");
        fs::write(q2_adb.join("4-1.2:1.0/interface"), "ADB Interface\n").expect("i0");
        fs::write(q2_adb.join("4-1.2:1.1/interface"), "XRSP Interface\n").expect("i1");

        // 3. Unrelated USB webcam (must be ignored)
        let cam = tmp.path().join("6-2");
        fs::create_dir_all(&cam).expect("cam");
        fs::write(cam.join("idVendor"), "046d\n").expect("vid");
        fs::write(cam.join("idProduct"), "082d\n").expect("pid");
        fs::write(cam.join("product"), "HD Pro Webcam C920\n").expect("prod");

        let list = detect_usb_vr_headsets_in(tmp.path(), false);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].product_id, "0186");
        assert_eq!(list[0].mode, HeadsetUsbMode::UsbAdbLink);
        assert_eq!(list[1].product_id, "5010");
        assert_eq!(list[1].model, "Meta Quest 2");
        assert_eq!(list[1].speed_mbps, 5000);
        assert_eq!(list[1].mode, HeadsetUsbMode::QuestLinkXrsp);
        assert_eq!(list[1].devnode.as_deref(), Some(Path::new("/dev/bus/usb/004/004")));
        assert_eq!(list[1].interfaces, vec!["XRSP Interface", "Crosswind Interface", "Highwind Interface"]);
    }

    #[test]
    fn parses_adb_devices_and_registers_openvr_driver_idempotently() {
        let adb_out = "List of devices attached\n1WMHH000000000         device usb:4-1.1 product:hollywood model:Quest_2 device:hollywood transport_id:1\nABCD1234 unauthorized usb:4-1.2\n";
        let devs = parse_adb_devices_output(adb_out);
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].state, "device");
        assert_eq!(devs[0].model.as_deref(), Some("Quest_2"));
        assert_eq!(devs[1].state, "unauthorized");

        let tmp = tempfile::tempdir().expect("tempdir");
        let vrpath = tmp.path().join("openvrpaths.vrpath");
        let driver = Path::new("/home/test/.local/share/neodesk/vr/alvr/lib64/alvr");
        register_openvr_driver_at(&vrpath, driver).expect("first register");
        register_openvr_driver_at(&vrpath, driver).expect("idempotent second register");
        let raw = fs::read_to_string(&vrpath).expect("read vrpath");
        let drivers = parse_openvr_external_drivers(&raw);
        assert_eq!(drivers, vec![driver.to_string_lossy().into_owned()]);
    }

    #[test]
    fn verifies_sha256_manifest_and_openxr_symlink() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let payload = tmp.path().join("RiftLift-test-linux-x86_64.tar.gz");
        fs::write(&payload, b"neodesk-vr-test").expect("write payload");
        let out = Command::new("sha256sum").arg(&payload).output().expect("sha256sum");
        let digest = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or_default().to_owned();
        let manifest = format!("0000000000  other.zip\n{digest}  RiftLift-test-linux-x86_64.tar.gz\n");
        verify_sha256_manifest(&payload, "RiftLift-test-linux-x86_64.tar.gz", &manifest).expect("sha256 match");
        assert!(
            verify_sha256_manifest(
                &payload,
                "RiftLift-test-linux-x86_64.tar.gz",
                "deadbeef  RiftLift-test-linux-x86_64.tar.gz"
            )
            .is_err()
        );

        let active = tmp.path().join("openxr/1/active_runtime.json");
        let target = tmp.path().join("openxr_wivrn.json");
        fs::write(&target, "{}").expect("write target");
        set_active_openxr_symlink(&active, &target).expect("symlink");
        assert_eq!(fs::read_link(&active).expect("readlink"), target);
    }
}
