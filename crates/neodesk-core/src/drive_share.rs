// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Universal Thunderbolt / USB-C Target Drive Sharing (`H178`).
//!
//! Exposes selected local drives and folders with full Read/Write access **strictly while the mode is
//! enabled**, appearing as native network/target drives on **Windows** (Explorer `\\ip\`), **macOS**
//! (Finder Bonjour `_smb._tcp` + `fruit:aapl` native SMB3), **iOS & iPadOS** (Files app Connect to Server
//! and scannable QR code), and **Linux** (File Explorer / `GVfs` `smb://`), plus hardware USB-C Direct Block
//! Mass Storage (`configfs` `usb_f_mass_storage`) whenever a hardware USB Device Controller (`/sys/class/udc`)
//! is present.
//!
//! All state, ephemeral `smb.conf`, and ephemeral one-time credentials live strictly in tmpfs under
//! [`RUNTIME_DIR`] (`/run/neodesk-drive-share`) and are completely removed the instant sharing stops.

use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Tmpfs directory holding ephemeral Target Drive Share config, private passdb, PIDs, and status.
pub const RUNTIME_DIR: &str = "/run/neodesk-drive-share";
/// Default SMB3 TCP port.
pub const DEFAULT_SMB_PORT: u16 = 445;
/// Dedicated peer-to-peer subnet host IP assigned to Thunderbolt / USB4 direct links when unaddressed.
pub const THUNDERBOLT_HOST_IP: &str = "10.99.42.1";
/// Prefix length for the Thunderbolt direct peer-to-peer subnet.
pub const THUNDERBOLT_PREFIX_LEN: u8 = 24;
/// Ephemeral username presented to Windows, macOS, iOS, iPadOS, and Linux clients.
pub const DEFAULT_SHARE_USER: &str = "neodesk";

/// One local drive or folder that the user can choose to expose in Target Drive Mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareableDrive {
    /// Stable display and SMB share name (`Home`, `Storage 4TB`, `System Root`, ...).
    pub name: String,
    /// Absolute canonical mount path (`/home/randy`, `/run/media/...`, `/`).
    pub path: PathBuf,
    /// Optional underlying block device node (`/dev/nvme0n1p2`, `/dev/sda1`).
    pub device: Option<String>,
    /// Filesystem type (`btrfs`, `ext4`, `exfat`, `ntfs3`, ...).
    pub fstype: String,
    /// Total capacity in bytes (0 if unknown).
    pub total_bytes: u64,
    /// Whether this entry is the full OS root `/` (opt-in with safety confirmation).
    pub is_system_root: bool,
    /// Whether this entry should be pre-selected by default when opening Target Drive Share.
    pub default_selected: bool,
}

/// Detected physical transports available for Target Drive Sharing on this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportCapabilities {
    /// Hardware USB Device Controllers (`/sys/class/udc/*`) supporting raw USB-C Mass Storage gadget mode.
    pub udc_controllers: Vec<String>,
    /// Active Thunderbolt / USB4 peer-to-peer network interfaces (`thunderbolt_net`).
    pub thunderbolt_ifaces: Vec<String>,
    /// USB-C / USB Ethernet interfaces (`usb*`, `en*u*`).
    pub usb_ifaces: Vec<String>,
    /// Standard LAN / Wi-Fi interfaces available for iOS / iPadOS / macOS / Windows reachability.
    pub lan_ifaces: Vec<String>,
    /// Whether `/usr/bin/smbd` (Samba) is installed.
    pub smbd_available: bool,
    /// Whether `/usr/bin/avahi-publish` (Bonjour/mDNS discovery) is installed.
    pub avahi_available: bool,
}

impl TransportCapabilities {
    /// Probe the running host's sysfs and binaries for Thunderbolt, USB-C UDC, LAN, Samba, and Avahi.
    #[must_use]
    pub fn detect() -> Self {
        Self::detect_in(Path::new("/sys/class/udc"), Path::new("/sys/class/net"), Path::new("/usr/bin"))
    }

    /// Testable sysfs/binary probe against explicit directories.
    #[must_use]
    pub fn detect_in(sys_udc: &Path, sys_net: &Path, bin_dir: &Path) -> Self {
        let mut caps = Self {
            smbd_available: bin_dir.join("smbd").is_file() || Path::new("/usr/sbin/smbd").is_file(),
            avahi_available: bin_dir.join("avahi-publish").is_file() || bin_dir.join("avahi-publish-service").is_file(),
            ..Self::default()
        };

        if let Ok(entries) = fs::read_dir(sys_udc) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && !name.is_empty()
                {
                    caps.udc_controllers.push(name.to_owned());
                }
            }
            caps.udc_controllers.sort();
        }

        if let Ok(entries) = fs::read_dir(sys_net) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                let Some(iface) = file_name.to_str() else { continue };
                if iface == "lo"
                    || iface.starts_with("virbr")
                    || iface.starts_with("docker")
                    || iface.starts_with("veth")
                {
                    continue;
                }
                let dev = entry.path().join("device");
                let driver = fs::read_link(dev.join("driver"))
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default();
                let subsystem = fs::read_link(dev.join("subsystem"))
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default();

                // Skip Apple T2 internal VHCI bridge (same guard as Internet Sharing H171).
                if driver.contains("t2bce") || driver.contains("apple-bce") {
                    continue;
                }

                if iface == "nd-cluster0" {
                    caps.thunderbolt_ifaces.push(iface.to_owned());
                } else if driver == "thunderbolt-net" || subsystem == "thunderbolt" || iface.starts_with("thunderbolt")
                {
                    // If this Thunderbolt port is enslaved to the `nd-cluster0` daisy-chain bridge,
                    // expose the bridge itself instead of trying to bind a slave port directly.
                    let enslaved_to_cluster = fs::read_link(entry.path().join("master"))
                        .ok()
                        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                        .is_some_and(|m| m == "nd-cluster0");
                    if !enslaved_to_cluster {
                        caps.thunderbolt_ifaces.push(iface.to_owned());
                    }
                } else if subsystem == "usb" || iface.starts_with("usb") {
                    caps.usb_ifaces.push(iface.to_owned());
                } else if dev.exists() {
                    caps.lan_ifaces.push(iface.to_owned());
                }
            }
            caps.thunderbolt_ifaces.sort();
            caps.usb_ifaces.sort();
            caps.lan_ifaces.sort();
        }

        caps
    }
}

/// Transport mode selected by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ShareTransport {
    /// Thunderbolt / USB4 direct link only (falls back to all direct USB/Thunderbolt interfaces).
    #[default]
    ThunderboltOnly,
    /// Thunderbolt / USB-C + Local Network (enables instant iPhone/iPad/macOS/Windows discovery over Wi-Fi or cable).
    ThunderboltAndLan,
    /// Loopback-only mode for automated local verification without exposing anything to the network.
    LoopbackOnly,
}

/// One validated share entry sent to `neodesk-helper drive-share-start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareSpec {
    /// SMB share name (`[A-Za-z0-9 _-]`, 1..=48 chars).
    pub name: String,
    /// Absolute directory path to export.
    pub path: String,
    /// Read/Write access (true = R/W, false = Read-Only).
    #[serde(default = "default_true")]
    pub writable: bool,
}

const fn default_true() -> bool {
    true
}

/// Start payload passed over stdin to `neodesk-helper drive-share-start` (never on argv!).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveShareRequest {
    /// Local Linux username whose UID/GID owns file writes (`force user`).
    pub unix_user: String,
    /// Ephemeral session password/PIN (8..=32 ASCII chars; never persisted outside root-only tmpfs passdb).
    pub pin: String,
    /// Network interfaces to bind (`["thunderbolt0"]`, `["wlan0"]`, or `["lo"]`).
    pub interfaces: Vec<String>,
    /// Transport policy.
    #[serde(default)]
    pub transport: ShareTransport,
    /// SMB TCP port (`445` in production; `1024..=65535` allowed for isolated verification).
    #[serde(default = "default_smb_port")]
    pub port: u16,
    /// Advertise `_smb._tcp` via Avahi/Bonjour so macOS Finder & iOS/iPadOS Files discover it automatically.
    #[serde(default = "default_true")]
    pub advertise_mdns: bool,
    /// Optional raw block device to bind via hardware USB-C `configfs` `usb_f_mass_storage` (when UDC exists).
    #[serde(default)]
    pub gadget_block_device: Option<String>,
    /// Selected drives/directories to share while active.
    pub shares: Vec<ShareSpec>,
}

const fn default_smb_port() -> u16 {
    DEFAULT_SMB_PORT
}

impl DriveShareRequest {
    /// Serialize to compact JSON for piping to `neodesk-helper drive-share-start` over stdin.
    ///
    /// # Errors
    /// Returns an error if serialization fails.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|err| format!("serialize drive share request: {err}"))
    }

    /// Deserialize from JSON read from stdin.
    ///
    /// # Errors
    /// Returns an error if the payload is malformed.
    pub fn from_json(raw: &str) -> Result<Self, String> {
        serde_json::from_str(raw).map_err(|err| format!("parse drive share request: {err}"))
    }
}

/// Live status stored in `/run/neodesk-drive-share/state.json` (NEVER stores the session PIN!).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveShareStatus {
    /// Whether Target Drive Sharing is currently active.
    pub active: bool,
    /// Hostname advertised via Bonjour/mDNS (`<hostname>.local`).
    #[serde(default)]
    pub hostname: String,
    /// Primary reachable IPv4 addresses (Thunderbolt peer IP first, then LAN).
    #[serde(default)]
    pub addresses: Vec<String>,
    /// Active SMB TCP port.
    #[serde(default)]
    pub port: u16,
    /// Bound network interfaces.
    #[serde(default)]
    pub interfaces: Vec<String>,
    /// Active share names (`["Home", "Storage 4TB"]`).
    #[serde(default)]
    pub shares: Vec<String>,
    /// Active `smbd` PID (if running).
    #[serde(default)]
    pub smbd_pid: Option<u32>,
    /// Active `avahi-publish` PID (if running).
    #[serde(default)]
    pub avahi_pid: Option<u32>,
    /// Active `dnsmasq` PID for Thunderbolt direct DHCP (if running).
    #[serde(default)]
    pub dnsmasq_pid: Option<u32>,
    /// Active USB-C hardware UDC gadget name (if bound).
    #[serde(default)]
    pub gadget_udc: Option<String>,
}

impl DriveShareStatus {
    /// Serialize to pretty JSON.
    ///
    /// # Errors
    /// Returns an error if serialization fails.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|err| format!("serialize drive share status: {err}"))
    }

    /// Parse status JSON.
    ///
    /// # Errors
    /// Returns an error if the JSON is invalid.
    pub fn from_json(raw: &str) -> Result<Self, String> {
        serde_json::from_str(raw).map_err(|err| format!("parse drive share status: {err}"))
    }

    /// Primary `smb://` URI for macOS Finder (`⌘K`), iOS/iPadOS Files, Linux Files, and QR codes.
    #[must_use]
    pub fn primary_smb_uri(&self) -> Option<String> {
        let host = self
            .addresses
            .first()
            .cloned()
            .or_else(|| (!self.hostname.is_empty()).then(|| format!("{}.local", self.hostname)))?;
        if self.port == 0 || self.port == DEFAULT_SMB_PORT {
            Some(format!("smb://{host}"))
        } else {
            Some(format!("smb://{host}:{}", self.port))
        }
    }

    /// Primary Windows UNC path (`\\<ip>\`) for Windows File Explorer.
    #[must_use]
    pub fn primary_windows_unc(&self) -> Option<String> {
        let host = self.addresses.first()?;
        Some(format!(r"\\{host}\"))
    }
}

/// Generate a cryptographically random 8-character human-readable one-time session PIN (omitting ambiguous `0/O/1/I/l`).
#[must_use]
pub fn generate_ephemeral_pin() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0_u8; 8];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut bytes);
    }
    bytes.into_iter().map(|b| char::from(ALPHABET[usize::from(b) % ALPHABET.len()])).collect()
}

/// Validate an SMB share name (`1..=48` ASCII `[A-Za-z0-9 _-]`, no brackets or reserved Samba section names).
#[must_use]
pub fn is_valid_share_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 48 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "global" | "homes" | "printers" | "ipc$" | "print$") {
        return false;
    }
    trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'_'))
}

/// Validate a Linux interface name (`1..=15` ASCII `[A-Za-z0-9._-]`).
#[must_use]
pub fn is_valid_interface(iface: &str) -> bool {
    !iface.is_empty()
        && iface.len() <= 15
        && iface.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Validate a Unix account name (`[a-z_][a-z0-9_-]{0,31}`).
#[must_use]
pub fn is_valid_unix_user(user: &str) -> bool {
    let mut bytes = user.bytes();
    let Some(first) = bytes.next() else { return false };
    (first.is_ascii_lowercase() || first == b'_')
        && user.len() <= 32
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// Validate an ephemeral session PIN (`6..=32` printable non-control ASCII characters).
#[must_use]
pub fn is_valid_pin(pin: &str) -> bool {
    (6..=32).contains(&pin.len()) && pin.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// Render an ephemeral, self-contained `smb.conf` tuned for universal Read/Write compatibility across
/// **Windows** (SMB3), **macOS Finder** (`fruit:aapl = yes`), **iOS & iPadOS Files**, and **Linux**.
///
/// All runtime directories (`private dir`, `lock directory`, `state directory`, `cache directory`, `pid directory`,
/// `log file`, `ncalrpc dir`) are isolated inside `runtime_dir` so system `/etc/samba` and `/var/lib/samba` are
/// never touched.
///
/// # Errors
/// Returns an error if any field fails strict validation.
pub fn render_ephemeral_smb_conf(
    req: &DriveShareRequest,
    runtime_dir: &Path,
    hostname: &str,
) -> Result<String, String> {
    if !is_valid_unix_user(&req.unix_user) {
        return Err(format!("invalid unix user {:?}", req.unix_user));
    }
    if !is_valid_pin(&req.pin) {
        return Err("invalid session PIN (must be 6..=32 printable ASCII characters)".to_owned());
    }
    if req.shares.is_empty() {
        return Err("at least one drive or folder must be selected".to_owned());
    }
    if req.interfaces.is_empty() || !req.interfaces.iter().all(|i| is_valid_interface(i)) {
        return Err("invalid interface list".to_owned());
    }
    if req.port != DEFAULT_SMB_PORT && req.port < 1024 {
        return Err(format!("unsupported SMB port {}", req.port));
    }
    let safe_host: String = hostname.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(15).collect();
    let netbios = if safe_host.is_empty() { "NEODESK".to_owned() } else { safe_host.to_ascii_uppercase() };

    let mut ifaces = req.interfaces.clone();
    if !ifaces.iter().any(|i| i == "lo") {
        ifaces.push("lo".to_owned());
    }
    let iface_list = ifaces.join(" ");
    let rt = runtime_dir.display();

    let mut out = String::new();
    let _ = writeln!(out, "# Ephemeral NeoDesk Target Drive Share configuration (deleted on stop)");
    let _ = writeln!(out, "[global]");
    let _ = writeln!(out, "    workgroup = WORKGROUP");
    let _ = writeln!(out, "    netbios name = {netbios}");
    let _ = writeln!(out, "    server string = NeoDesk Target Drive");
    let _ = writeln!(out, "    server role = standalone server");
    let _ = writeln!(out, "    security = user");
    let _ = writeln!(out, "    map to guest = Never");
    let _ = writeln!(out, "    passdb backend = tdbsam:{rt}/private/passdb.tdb");
    let _ = writeln!(out, "    private dir = {rt}/private");
    let _ = writeln!(out, "    lock directory = {rt}/locks");
    let _ = writeln!(out, "    state directory = {rt}/state");
    let _ = writeln!(out, "    cache directory = {rt}/cache");
    let _ = writeln!(out, "    pid directory = {rt}/pid");
    let _ = writeln!(out, "    ncalrpc dir = {rt}/ncalrpc");
    let _ = writeln!(out, "    log file = {rt}/logs/smbd.log");
    let _ = writeln!(out, "    max log size = 512");
    let _ = writeln!(out, "    logging = file");
    let _ = writeln!(out, "    interfaces = {iface_list}");
    let _ = writeln!(out, "    bind interfaces only = yes");
    let _ = writeln!(out, "    smb ports = {}", req.port);
    let _ = writeln!(out, "    disable netbios = yes");
    let _ = writeln!(out, "    load printers = no");
    let _ = writeln!(out, "    printing = bsd");
    let _ = writeln!(out, "    printcap name = /dev/null");
    let _ = writeln!(out, "    disable spoolss = yes");
    let _ = writeln!(out, "    server min protocol = SMB2");
    let _ = writeln!(out, "    server max protocol = SMB3");
    let _ = writeln!(out, "    min receivefile size = 16384");
    let _ = writeln!(out, "    use sendfile = yes");
    let _ = writeln!(out, "    aio read size = 16384");
    let _ = writeln!(out, "    aio write size = 16384");
    // Universal macOS Finder + iOS / iPadOS Files native Apple SMB2/3 extensions:
    let _ = writeln!(out, "    ea support = yes");
    let _ = writeln!(out, "    vfs objects = catia fruit streams_xattr");
    let _ = writeln!(out, "    fruit:aapl = yes");
    let _ = writeln!(out, "    fruit:metadata = stream");
    let _ = writeln!(out, "    fruit:model = MacSamba");
    let _ = writeln!(out, "    fruit:posix_rename = yes");
    let _ = writeln!(out, "    fruit:veto_appledouble = no");
    let _ = writeln!(out, "    fruit:nfs_aces = no");
    let _ = writeln!(out, "    fruit:wipe_intentionally_left_blank_rfork = yes");
    let _ = writeln!(out, "    fruit:delete_empty_adfiles = yes");
    let _ = writeln!(out);

    for share in &req.shares {
        if !is_valid_share_name(&share.name) {
            return Err(format!("invalid share name {:?}", share.name));
        }
        if share.path.contains('\n') || share.path.contains('\r') || !share.path.starts_with('/') {
            return Err(format!("invalid share path {:?}", share.path));
        }
        let ro = if share.writable { "no" } else { "yes" };
        let _ = writeln!(out, "[{}]", share.name.trim());
        let _ = writeln!(out, "    path = {}", share.path);
        let _ = writeln!(out, "    browseable = yes");
        let _ = writeln!(out, "    read only = {ro}");
        let _ = writeln!(out, "    guest ok = no");
        let _ = writeln!(out, "    valid users = {}", req.unix_user);
        let _ = writeln!(out, "    force user = {}", req.unix_user);
        let _ = writeln!(out, "    create mask = 0664");
        let _ = writeln!(out, "    directory mask = 0775");
        let _ = writeln!(out, "    inherit permissions = yes");
        let _ = writeln!(out);
    }

    Ok(out)
}

/// Discover user-relevant mounted drives and folders on this machine (`Home`, external/secondary drives,
/// and opt-in `System Root`).
#[must_use]
pub fn discover_shareable_drives(home: &Path) -> Vec<ShareableDrive> {
    let mut drives = Vec::new();
    let mut seen_paths: Vec<PathBuf> = Vec::new();

    if home.is_dir() {
        drives.push(ShareableDrive {
            name: "Home".to_owned(),
            path: home.to_path_buf(),
            device: None,
            fstype: "user-home".to_owned(),
            total_bytes: fs_total_bytes(home),
            is_system_root: false,
            default_selected: true,
        });
        seen_paths.push(home.to_path_buf());
    }

    // Parse /proc/self/mountinfo for real external & secondary mounted drives.
    if let Ok(raw) = fs::read_to_string("/proc/self/mountinfo") {
        let mut used_names: Vec<String> = vec!["home".to_owned(), "system root".to_owned()];
        for line in raw.lines() {
            let Some((left, right)) = line.split_once(" - ") else { continue };
            let left_parts: Vec<&str> = left.split(' ').collect();
            let right_parts: Vec<&str> = right.split(' ').collect();
            if left_parts.len() < 5 || right_parts.len() < 2 {
                continue;
            }
            let mount_point = unescape_mount_path(left_parts[4]);
            let fstype = right_parts[0];
            let source = right_parts[1];
            let path = PathBuf::from(&mount_point);

            if !source.starts_with("/dev/") || seen_paths.contains(&path) {
                continue;
            }
            if mount_point == "/" || mount_point.starts_with("/boot") || mount_point.starts_with("/efi") {
                continue;
            }
            if !(mount_point.starts_with("/run/media/")
                || mount_point.starts_with("/media/")
                || mount_point.starts_with("/mnt/"))
            {
                continue;
            }
            let base = path
                .file_name()
                .map(|n| sanitize_share_name(&n.to_string_lossy()))
                .filter(|n| is_valid_share_name(n))
                .unwrap_or_else(|| "Drive".to_owned());
            let mut candidate = base.clone();
            let mut idx = 2_u32;
            while used_names.contains(&candidate.to_ascii_lowercase()) {
                candidate = format!("{base} {idx}");
                idx += 1;
            }
            used_names.push(candidate.to_ascii_lowercase());
            seen_paths.push(path.clone());
            drives.push(ShareableDrive {
                name: candidate,
                path: path.clone(),
                device: Some(source.to_owned()),
                fstype: fstype.to_owned(),
                total_bytes: fs_total_bytes(&path),
                is_system_root: false,
                default_selected: true,
            });
        }
    }

    // Opt-in full system root drive (unchecked by default for safety, toggleable for full R/W access).
    drives.push(ShareableDrive {
        name: "System Root".to_owned(),
        path: PathBuf::from("/"),
        device: None,
        fstype: "system".to_owned(),
        total_bytes: fs_total_bytes(Path::new("/")),
        is_system_root: true,
        default_selected: false,
    });

    drives
}

fn sanitize_share_name(raw: &str) -> String {
    let cleaned: String =
        raw.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { ' ' }).collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(44).collect()
}

fn unescape_mount_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let oct = &raw[i + 1..i + 4];
            if let Ok(val) = u8::from_str_radix(oct, 8) {
                out.push(char::from(val));
                i += 4;
                continue;
            }
        }
        out.push(char::from(bytes[i]));
        i += 1;
    }
    out
}

fn fs_total_bytes(path: &Path) -> u64 {
    use gio::prelude::FileExt as _;

    gio::File::for_path(path)
        .query_filesystem_info("filesystem::size", gio::Cancellable::NONE)
        .ok()
        .map_or(0, |info| info.attribute_uint64("filesystem::size"))
}

/// Format bytes cleanly as `"512 GB"`, `"4.0 TB"`, etc.
#[must_use]
pub fn format_capacity(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    if bytes == 0 {
        return String::new();
    }
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b >= TB {
        format!("{:.1} TB", b / TB)
    } else if b >= GB {
        format!("{:.0} GB", b / GB)
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else {
        format!("{:.0} KB", b / KB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ephemeral_smb_conf_enables_apple_fruit_windows_smb3_and_strict_interface_binding() {
        let req = DriveShareRequest {
            unix_user: "randy".to_owned(),
            pin: "ABCD2345".to_owned(),
            interfaces: vec!["thunderbolt0".to_owned()],
            transport: ShareTransport::ThunderboltOnly,
            port: DEFAULT_SMB_PORT,
            advertise_mdns: true,
            gadget_block_device: None,
            shares: vec![
                ShareSpec { name: "Home".to_owned(), path: "/home/randy".to_owned(), writable: true },
                ShareSpec {
                    name: "Storage 4TB".to_owned(),
                    path: "/run/media/randy/Storage 4TB".to_owned(),
                    writable: true,
                },
            ],
        };
        let conf = render_ephemeral_smb_conf(&req, Path::new(RUNTIME_DIR), "randys-air").unwrap();
        assert!(conf.contains("interfaces = thunderbolt0 lo"));
        assert!(conf.contains("bind interfaces only = yes"));
        assert!(conf.contains("server min protocol = SMB2"));
        assert!(conf.contains("fruit:aapl = yes"));
        assert!(conf.contains("vfs objects = catia fruit streams_xattr"));
        assert!(conf.contains("read only = no"));
        assert!(conf.contains("valid users = randy"));
        assert!(conf.contains("[Home]"));
        assert!(conf.contains("[Storage 4TB]"));
        assert!(conf.contains("passdb backend = tdbsam:/run/neodesk-drive-share/private/passdb.tdb"));
    }

    #[test]
    fn validation_rejects_reserved_share_names_traversal_and_bad_pins() {
        assert!(!is_valid_share_name("global"));
        assert!(!is_valid_share_name("IPC$"));
        assert!(!is_valid_share_name("bad[name]"));
        assert!(is_valid_share_name("Storage 4TB"));
        assert!(!is_valid_interface("eth0;rm -rf"));
        assert!(is_valid_interface("thunderbolt0"));
        assert!(!is_valid_pin("123"));
        assert!(!is_valid_pin("bad\npin"));
        let pin = generate_ephemeral_pin();
        assert_eq!(pin.len(), 8);
        assert!(is_valid_pin(&pin));
    }

    #[test]
    fn unescapes_octal_spaces_in_mountinfo() {
        assert_eq!(unescape_mount_path(r"/run/media/randy/Storage\0404TB"), "/run/media/randy/Storage 4TB");
    }

    #[test]
    fn transport_detection_classifies_udc_thunderbolt_and_lan() {
        let dir = tempfile::tempdir().unwrap();
        let udc = dir.path().join("udc");
        let net = dir.path().join("net");
        let bin = dir.path().join("bin");
        fs::create_dir_all(udc.join("dwc3.0")).unwrap();
        fs::create_dir_all(net.join("thunderbolt0/device")).unwrap();
        fs::create_dir_all(net.join("wlan0/device")).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("smbd"), b"").unwrap();
        fs::write(bin.join("avahi-publish"), b"").unwrap();

        let caps = TransportCapabilities::detect_in(&udc, &net, &bin);
        assert_eq!(caps.udc_controllers, vec!["dwc3.0"]);
        assert_eq!(caps.thunderbolt_ifaces, vec!["thunderbolt0"]);
        assert_eq!(caps.lan_ifaces, vec!["wlan0"]);
        assert!(caps.smbd_available);
        assert!(caps.avahi_available);
    }

    #[test]
    fn request_status_uris_capacity_and_validation_edge_cases() {
        let req = DriveShareRequest {
            unix_user: "randy".to_owned(),
            pin: "ABCD2345".to_owned(),
            interfaces: vec!["nd-cluster0".to_owned()],
            transport: ShareTransport::ThunderboltAndLan,
            port: 4445,
            advertise_mdns: false,
            gadget_block_device: Some("/dev/sdb1".to_owned()),
            shares: vec![ShareSpec { name: "ReadOnly".to_owned(), path: "/tmp".to_owned(), writable: false }],
        };
        let json = req.to_json().expect("serialize req");
        assert_eq!(DriveShareRequest::from_json(&json).expect("parse req"), req);
        assert!(DriveShareRequest::from_json("not-json").is_err());

        let conf = render_ephemeral_smb_conf(&req, Path::new("/run/test-ds"), "!!!").expect("render conf");
        assert!(conf.contains("netbios name = NEODESK"));
        assert!(conf.contains("smb ports = 4445"));
        assert!(conf.contains("read only = yes"));

        // Invalid request paths must all be rejected cleanly.
        let mut bad = req.clone();
        bad.unix_user = "Root;bad".to_owned();
        assert!(render_ephemeral_smb_conf(&bad, Path::new("/run/t"), "h").is_err());
        let mut bad = req.clone();
        bad.pin = "12".to_owned();
        assert!(render_ephemeral_smb_conf(&bad, Path::new("/run/t"), "h").is_err());
        let mut bad = req.clone();
        bad.shares.clear();
        assert!(render_ephemeral_smb_conf(&bad, Path::new("/run/t"), "h").is_err());
        let mut bad = req.clone();
        bad.interfaces.clear();
        assert!(render_ephemeral_smb_conf(&bad, Path::new("/run/t"), "h").is_err());
        let mut bad = req.clone();
        bad.port = 80;
        assert!(render_ephemeral_smb_conf(&bad, Path::new("/run/t"), "h").is_err());
        let mut bad = req.clone();
        bad.shares[0].name = "global".to_owned();
        assert!(render_ephemeral_smb_conf(&bad, Path::new("/run/t"), "h").is_err());
        let mut bad = req.clone();
        bad.shares[0].path = "relative/path".to_owned();
        assert!(render_ephemeral_smb_conf(&bad, Path::new("/run/t"), "h").is_err());

        // DriveShareStatus serialization, SMB URIs, and Windows UNC paths.
        let st = DriveShareStatus {
            active: true,
            hostname: "neodesk".to_owned(),
            addresses: vec!["10.99.42.1".to_owned()],
            port: DEFAULT_SMB_PORT,
            interfaces: vec!["thunderbolt0".to_owned()],
            shares: vec!["Home".to_owned()],
            smbd_pid: Some(1234),
            avahi_pid: None,
            dnsmasq_pid: None,
            gadget_udc: None,
        };
        let sjson = st.to_json().expect("serialize status");
        assert_eq!(DriveShareStatus::from_json(&sjson).expect("parse status"), st);
        assert!(DriveShareStatus::from_json("{").is_err());
        assert_eq!(st.primary_smb_uri().as_deref(), Some("smb://10.99.42.1"));
        assert_eq!(st.primary_windows_unc().as_deref(), Some(r"\\10.99.42.1\"));

        let st_alt = DriveShareStatus { addresses: vec![], port: 4445, ..st.clone() };
        assert_eq!(st_alt.primary_smb_uri().as_deref(), Some("smb://neodesk.local:4445"));
        assert_eq!(st_alt.primary_windows_unc(), None);
        assert_eq!(DriveShareStatus::default().primary_smb_uri(), None);

        // Capacity formatting, share-name sanitization & drive discovery.
        assert_eq!(format_capacity(0), "");
        assert_eq!(format_capacity(512 * 1024), "512 KB");
        assert_eq!(format_capacity(256 * 1024 * 1024), "256 MB");
        assert_eq!(format_capacity(512 * 1024 * 1024 * 1024), "512 GB");
        assert_eq!(format_capacity(4 * 1024 * 1024 * 1024 * 1024), "4.0 TB");
        assert_eq!(sanitize_share_name("My/Drive: 4TB!"), "My Drive 4TB");
        assert!(!is_valid_unix_user(""));
        assert!(is_valid_unix_user("_neodesk-1"));

        let td = tempfile::tempdir().unwrap();
        let drives = discover_shareable_drives(td.path());
        assert!(drives.iter().any(|d| d.name == "Home" && d.default_selected));
        assert!(drives.iter().any(|d| d.is_system_root && !d.default_selected));
    }
}
