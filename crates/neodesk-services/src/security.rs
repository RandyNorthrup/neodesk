// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Enterprise Security & Firewall posture auditing.
//!
//! Pure on-demand checks (zero background daemons or polling) covering host firewall (`ufw` / `nftables`), UEFI
//! Secure Boot, Linux kernel lockdown, LUKS full-disk encryption, and SSH daemon exposure.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::disks;

const EFIVARS_DIR: &str = "/sys/firmware/efi/efivars";
const LOCKDOWN_PATH: &str = "/sys/kernel/security/lockdown";
const DNS_DROPIN_PATH: &str = "/etc/systemd/resolved.conf.d/10-neodesk-dns.conf";
const FIREWALLD_CONF_PATH: &str = "/etc/firewalld/firewalld.conf";
const FLATPAK: &str = "/usr/bin/flatpak";
const UFW: &str = "/usr/bin/ufw";
const NFT: &str = "/usr/bin/nft";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const EFI_VAR_HEADER_LEN: usize = 4;

/// System-wide encrypted Private DNS (DNS-over-TLS) mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateDnsMode {
    /// Automatic DNS provided by the connected network / router.
    Auto,
    /// Cloudflare 1.1.1.1 over TLS.
    Cloudflare,
    /// Quad9 9.9.9.9 malware-blocking DNS-over-TLS.
    Quad9,
    /// `AdGuard` privacy & tracker-blocking DNS-over-TLS.
    AdGuard,
}

impl PrivateDnsMode {
    /// Wire identifier passed to `neodesk-helper dns-mode`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cloudflare => "cloudflare",
            Self::Quad9 => "quad9",
            Self::AdGuard => "adguard",
        }
    }

    /// Parse a wire identifier into a [`PrivateDnsMode`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "auto" => Some(Self::Auto),
            "cloudflare" => Some(Self::Cloudflare),
            "quad9" => Some(Self::Quad9),
            "adguard" => Some(Self::AdGuard),
            _ => None,
        }
    }

    /// Plain-English label shown in Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic (network default)",
            Self::Cloudflare => "Cloudflare (1.1.1.1 DNS-over-TLS)",
            Self::Quad9 => "Quad9 Security (9.9.9.9 DNS-over-TLS)",
            Self::AdGuard => "AdGuard Privacy (DNS-over-TLS)",
        }
    }
}

/// Summary of one installed Flatpak application's sandbox permissions.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakAppPerm {
    /// Reverse-DNS application ID (`org.mozilla.firefox`).
    pub app_id: String,
    /// Human-readable application name (`Firefox`).
    pub name: String,
    /// Whether the app currently has access to home/host files.
    pub has_home: bool,
    /// Whether the app currently has network access.
    pub has_network: bool,
    /// Whether the app currently has access to all devices (webcam/USB/GPU).
    pub has_devices: bool,
    /// Whether a per-user override file currently exists for this app.
    pub has_overrides: bool,
}

const WEIGHT_FIREWALL: u8 = 35;
const WEIGHT_SECURE_BOOT: u8 = 20;
const WEIGHT_LOCKDOWN: u8 = 15;
const WEIGHT_LUKS: u8 = 25;
const WEIGHT_SSHD_OFF: u8 = 5;

/// Host firewall state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirewallState {
    /// An active host firewall backend was confirmed.
    Active {
        /// Backend name (`ufw`, `nftables`, `firewalld`).
        backend: String,
    },
    /// A firewall backend is installed but disabled or has no rules.
    Inactive {
        /// Backend name.
        backend: String,
    },
    /// Firewall state could not be determined without elevated privileges or installed tooling.
    Unknown,
}

/// UEFI Secure Boot state from `/sys/firmware/efi/efivars/SecureBoot-*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecureBootState {
    /// Secure Boot is enforcing signed boot binaries.
    Enabled,
    /// UEFI is present but Secure Boot is turned off.
    Disabled,
    /// Legacy BIOS or efivars not mounted.
    Unsupported,
}

/// Linux kernel lockdown mode from `/sys/kernel/security/lockdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockdownMode {
    /// Kernel lockdown is not active.
    None,
    /// Integrity lockdown mode is active.
    Integrity,
    /// Confidentiality lockdown mode is active.
    Confidentiality,
    /// Lockdown sysfs file missing or unreadable.
    Unknown,
}

/// Snapshot of the host's security posture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityPosture {
    /// Host firewall status.
    pub firewall: FirewallState,
    /// UEFI Secure Boot status.
    pub secure_boot: SecureBootState,
    /// Linux kernel lockdown status.
    pub lockdown: LockdownMode,
    /// Whether any block device or mapper uses LUKS encryption.
    pub luks_encrypted: bool,
    /// Whether `sshd.service` is currently active.
    pub sshd_active: bool,
}

impl SecurityPosture {
    /// Compute a 0..=100 enterprise posture score from the individual controls.
    #[must_use]
    pub const fn score(&self) -> u8 {
        let mut pts = 0_u8;
        if matches!(self.firewall, FirewallState::Active { .. }) {
            pts += WEIGHT_FIREWALL;
        }
        if matches!(self.secure_boot, SecureBootState::Enabled) {
            pts += WEIGHT_SECURE_BOOT;
        }
        if matches!(self.lockdown, LockdownMode::Integrity | LockdownMode::Confidentiality) {
            pts += WEIGHT_LOCKDOWN;
        }
        if self.luks_encrypted {
            pts += WEIGHT_LUKS;
        }
        if !self.sshd_active {
            pts += WEIGHT_SSHD_OFF;
        }
        pts
    }

    /// Human-readable remediation hints for controls that are inactive or exposed.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        match &self.firewall {
            FirewallState::Active { .. } => {}
            FirewallState::Inactive { backend } => {
                out.push(format!("Host firewall ({backend}) is inactive"));
            }
            FirewallState::Unknown => {
                out.push("Host firewall status could not be confirmed".to_owned());
            }
        }
        if self.secure_boot == SecureBootState::Disabled {
            out.push("UEFI Secure Boot is disabled".to_owned());
        }
        if self.lockdown == LockdownMode::None {
            out.push("Kernel lockdown is disabled".to_owned());
        }
        if !self.luks_encrypted {
            out.push("No LUKS encrypted disk volume detected".to_owned());
        }
        if self.sshd_active {
            out.push("SSH server (sshd.service) is active".to_owned());
        }
        out
    }
}

/// Parse the raw bytes of `/sys/firmware/efi/efivars/SecureBoot-*` (4-byte EFI attributes + 1-byte flag).
#[must_use]
pub fn parse_secure_boot_efivar(bytes: &[u8]) -> SecureBootState {
    match bytes.get(EFI_VAR_HEADER_LEN) {
        Some(1) => SecureBootState::Enabled,
        Some(0) => SecureBootState::Disabled,
        _ => SecureBootState::Unsupported,
    }
}

/// Parse `/sys/kernel/security/lockdown` (e.g. `none [integrity] confidentiality`).
#[must_use]
pub fn parse_lockdown(text: &str) -> LockdownMode {
    for token in text.split_whitespace() {
        if let Some(active) = token.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            return match active {
                "none" => LockdownMode::None,
                "integrity" => LockdownMode::Integrity,
                "confidentiality" => LockdownMode::Confidentiality,
                _ => LockdownMode::Unknown,
            };
        }
    }
    LockdownMode::Unknown
}

/// Parse `ufw status` stdout.
#[must_use]
pub fn parse_ufw_status(stdout: &str) -> FirewallState {
    for line in stdout.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("status:") {
            let state = rest.trim();
            if state == "active" {
                return FirewallState::Active { backend: "ufw".to_owned() };
            }
            if state == "inactive" {
                return FirewallState::Inactive { backend: "ufw".to_owned() };
            }
        }
    }
    FirewallState::Unknown
}

/// Parse `nft list ruleset` stdout: non-empty table/chain definitions indicate an active ruleset.
#[must_use]
pub fn parse_nft_ruleset(stdout: &str) -> FirewallState {
    let has_table = stdout.lines().any(|line| line.trim_start().starts_with("table "));
    if has_table {
        FirewallState::Active { backend: "nftables".to_owned() }
    } else {
        FirewallState::Inactive { backend: "nftables".to_owned() }
    }
}

/// Whether any device or partition in `devices` uses LUKS disk encryption (`crypto_LUKS`).
#[must_use]
pub fn devices_have_luks(devices: &[disks::BlockDevice]) -> bool {
    devices.iter().any(|dev| {
        dev.fstype.as_deref().is_some_and(|fs| fs.eq_ignore_ascii_case("crypto_luks"))
            || devices_have_luks(&dev.children)
    })
}

fn read_secure_boot() -> SecureBootState {
    let Ok(entries) = fs::read_dir(EFIVARS_DIR) else {
        return SecureBootState::Unsupported;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with("SecureBoot-")
            && let Ok(bytes) = fs::read(entry.path())
        {
            return parse_secure_boot_efivar(&bytes);
        }
    }
    SecureBootState::Unsupported
}

fn read_lockdown() -> LockdownMode {
    fs::read_to_string(LOCKDOWN_PATH).map_or(LockdownMode::Unknown, |s| parse_lockdown(&s))
}

fn read_systemd_active(unit: &str) -> bool {
    Command::new(SYSTEMCTL).args(["is-active", "--quiet", unit]).status().is_ok_and(|st| st.success())
}

fn read_firewall() -> FirewallState {
    if read_systemd_active("firewalld.service") {
        return FirewallState::Active { backend: "firewalld".to_owned() };
    }
    if read_systemd_active("ufw.service") {
        if Path::new(UFW).is_file()
            && let Ok(out) = Command::new(UFW).arg("status").output()
            && out.status.success()
        {
            let state = parse_ufw_status(&String::from_utf8_lossy(&out.stdout));
            if !matches!(state, FirewallState::Unknown) {
                return state;
            }
        }
        return FirewallState::Active { backend: "ufw".to_owned() };
    }
    if read_systemd_active("nftables.service") {
        return FirewallState::Active { backend: "nftables".to_owned() };
    }
    if Path::new(NFT).is_file()
        && let Ok(out) = Command::new(NFT).args(["list", "ruleset"]).output()
        && out.status.success()
    {
        return parse_nft_ruleset(&String::from_utf8_lossy(&out.stdout));
    }
    FirewallState::Unknown
}

/// Parse `/etc/systemd/resolved.conf.d/10-neodesk-dns.conf` to detect active encrypted DNS mode.
#[must_use]
pub fn parse_dns_dropin(text: &str) -> PrivateDnsMode {
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(val) = line.strip_prefix("DNS=") {
            if val.contains("cloudflare-dns.com") {
                return PrivateDnsMode::Cloudflare;
            }
            if val.contains("dns.quad9.net") {
                return PrivateDnsMode::Quad9;
            }
            if val.contains("dns.adguard-dns.com") {
                return PrivateDnsMode::AdGuard;
            }
        }
    }
    PrivateDnsMode::Auto
}

/// Read the currently configured system-wide encrypted DNS mode.
#[must_use]
pub fn current_dns_mode() -> PrivateDnsMode {
    fs::read_to_string(DNS_DROPIN_PATH).map_or(PrivateDnsMode::Auto, |s| parse_dns_dropin(&s))
}

/// Parse `DefaultZone=<zone>` from `/etc/firewalld/firewalld.conf`.
#[must_use]
pub fn parse_firewalld_default_zone(conf: &str) -> Option<String> {
    for raw in conf.lines() {
        let line = raw.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "DefaultZone"
        {
            let zone = v.trim();
            if !zone.is_empty() {
                return Some(zone.to_owned());
            }
        }
    }
    None
}

/// Read the active default `firewalld` zone (`"public"` or `"home"`) directly from `/etc/firewalld/firewalld.conf`
/// without blocking on D-Bus or Polkit, defaulting to `"public"`.
#[must_use]
pub fn current_firewall_default_zone() -> String {
    fs::read_to_string(FIREWALLD_CONF_PATH)
        .ok()
        .and_then(|s| parse_firewalld_default_zone(&s))
        .unwrap_or_else(|| "public".to_owned())
}

/// Validate a Flatpak reverse-DNS app ID before passing it to `flatpak`.
#[must_use]
pub fn valid_flatpak_app_id(app_id: &str) -> bool {
    !app_id.is_empty()
        && app_id.len() <= 128
        && !app_id.starts_with('-')
        && app_id.contains('.')
        && !app_id.contains("..")
        && app_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Parse `flatpak list --app --columns=application,name` TSV lines into `(app_id, name)` pairs.
#[must_use]
pub fn parse_flatpak_list(stdout: &str) -> Vec<(String, String)> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(2, '\t');
            let app_id = parts.next()?.trim();
            if !valid_flatpak_app_id(app_id) {
                return None;
            }
            let name = parts.next().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(app_id);
            Some((app_id.to_owned(), name.to_owned()))
        })
        .collect()
}

/// Parse `flatpak info --show-permissions <app_id>` metadata into `(has_home, has_network, has_devices)`.
#[must_use]
pub fn parse_flatpak_permissions(text: &str) -> (bool, bool, bool) {
    let mut has_home = false;
    let mut has_network = false;
    let mut has_devices = false;
    let mut in_context = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_context = line == "[Context]";
            continue;
        }
        if !in_context {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let items: Vec<&str> = val.split(';').map(str::trim).filter(|s| !s.is_empty()).collect();
            match key.trim() {
                "filesystems" => {
                    for item in items {
                        if item == "!home" || item == "!host" {
                            has_home = false;
                        } else if matches!(item, "home" | "home:rw" | "home:ro" | "host" | "host:rw" | "host:ro") {
                            has_home = true;
                        }
                    }
                }
                "shared" => {
                    for item in items {
                        if item == "!network" {
                            has_network = false;
                        } else if item == "network" {
                            has_network = true;
                        }
                    }
                }
                "devices" => {
                    for item in items {
                        if item == "!all" {
                            has_devices = false;
                        } else if item == "all" {
                            has_devices = true;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    (has_home, has_network, has_devices)
}

/// List installed Flatpak applications and their effective sandbox permissions on demand.
#[must_use]
pub fn list_flatpak_app_permissions() -> Vec<FlatpakAppPerm> {
    if !Path::new(FLATPAK).is_file() {
        return Vec::new();
    }
    let Ok(out) = Command::new(FLATPAK).args(["list", "--app", "--columns=application,name"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let overrides_dir =
        std::env::var_os("HOME").map(std::path::PathBuf::from).map(|h| h.join(".local/share/flatpak/overrides"));

    parse_flatpak_list(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .map(|(app_id, name)| {
            let perms_text = Command::new(FLATPAK)
                .args(["info", "--show-permissions", "--", &app_id])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            let (has_home, has_network, has_devices) = parse_flatpak_permissions(&perms_text);
            let has_overrides = overrides_dir.as_ref().is_some_and(|d| d.join(&app_id).is_file());
            FlatpakAppPerm { app_id, name, has_home, has_network, has_devices, has_overrides }
        })
        .collect()
}

/// Toggle one per-user Flatpak sandbox permission (`"home"`, `"network"`, or `"devices"`).
///
/// # Errors
/// Returns an error if `app_id` or `perm` is invalid or `flatpak override` fails.
pub fn toggle_flatpak_permission(app_id: &str, perm: &str, enable: bool) -> Result<String, String> {
    if !valid_flatpak_app_id(app_id) {
        return Err(format!("invalid Flatpak application ID '{app_id}'"));
    }
    let (flag, label) = match (perm, enable) {
        ("home", true) => ("--filesystem=home", "Home folder access granted"),
        ("home", false) => ("--nofilesystem=home", "Home folder access revoked"),
        ("network", true) => ("--share=network", "Network access granted"),
        ("network", false) => ("--unshare=network", "Network access revoked"),
        ("devices", true) => ("--device=all", "Device & camera access granted"),
        ("devices", false) => ("--nodevice=all", "Device & camera access revoked"),
        _ => return Err(format!("unsupported Flatpak permission '{perm}'")),
    };
    let out = Command::new(FLATPAK)
        .args(["override", "--user", flag, "--", app_id])
        .output()
        .map_err(|err| format!("could not run flatpak: {err}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "flatpak override failed".to_owned() } else { msg });
    }
    Ok(format!("{label} for {app_id} (relaunch app to apply)"))
}

/// Reset all per-user Flatpak sandbox overrides for `app_id`.
///
/// # Errors
/// Returns an error if `app_id` is invalid or `flatpak override --reset` fails.
pub fn reset_flatpak_overrides(app_id: &str) -> Result<String, String> {
    if !valid_flatpak_app_id(app_id) {
        return Err(format!("invalid Flatpak application ID '{app_id}'"));
    }
    let out = Command::new(FLATPAK)
        .args(["override", "--user", "--reset", "--", app_id])
        .output()
        .map_err(|err| format!("could not run flatpak: {err}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "flatpak override --reset failed".to_owned() } else { msg });
    }
    Ok(format!("Reset sandbox permissions to defaults for {app_id}"))
}

/// Run a complete on-demand host security posture audit.
#[must_use]
pub fn audit_posture() -> SecurityPosture {
    let luks_encrypted = disks::list_block_devices().is_ok_and(|devs| devices_have_luks(&devs));
    SecurityPosture {
        firewall: read_firewall(),
        secure_boot: read_secure_boot(),
        lockdown: read_lockdown(),
        luks_encrypted,
        sshd_active: read_systemd_active("sshd.service"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_secure_boot_and_lockdown_sysfs_values() {
        assert_eq!(parse_secure_boot_efivar(&[6, 0, 0, 0, 1]), SecureBootState::Enabled);
        assert_eq!(parse_secure_boot_efivar(&[6, 0, 0, 0, 0]), SecureBootState::Disabled);
        assert_eq!(parse_secure_boot_efivar(&[6, 0]), SecureBootState::Unsupported);

        assert_eq!(parse_lockdown("[none] integrity confidentiality\n"), LockdownMode::None);
        assert_eq!(parse_lockdown("none [integrity] confidentiality\n"), LockdownMode::Integrity);
        assert_eq!(parse_lockdown("none integrity [confidentiality]\n"), LockdownMode::Confidentiality);
        assert_eq!(parse_lockdown(""), LockdownMode::Unknown);
    }

    #[test]
    fn parses_ufw_and_nftables_output() {
        assert_eq!(parse_ufw_status("Status: active\n"), FirewallState::Active { backend: "ufw".to_owned() });
        assert_eq!(parse_ufw_status("Status: inactive\n"), FirewallState::Inactive { backend: "ufw".to_owned() });
        assert_eq!(parse_ufw_status("ERROR: need root"), FirewallState::Unknown);

        assert_eq!(
            parse_nft_ruleset("table inet filter {\n  chain input {}\n}\n"),
            FirewallState::Active { backend: "nftables".to_owned() }
        );
        assert_eq!(parse_nft_ruleset(""), FirewallState::Inactive { backend: "nftables".to_owned() });
    }

    #[test]
    fn posture_score_and_warnings_reflect_hardening() {
        let hardened = SecurityPosture {
            firewall: FirewallState::Active { backend: "nftables".to_owned() },
            secure_boot: SecureBootState::Enabled,
            lockdown: LockdownMode::Integrity,
            luks_encrypted: true,
            sshd_active: false,
        };
        assert_eq!(hardened.score(), 100);
        assert_eq!(hardened.warnings(), Vec::<String>::new());

        let exposed = SecurityPosture {
            firewall: FirewallState::Inactive { backend: "ufw".to_owned() },
            secure_boot: SecureBootState::Disabled,
            lockdown: LockdownMode::None,
            luks_encrypted: false,
            sshd_active: true,
        };
        assert_eq!(exposed.score(), 0);
        assert_eq!(exposed.warnings().len(), 5);
    }

    #[test]
    fn detects_luks_in_nested_block_devices() {
        let devs = disks::parse_lsblk_json(
            r#"{"blockdevices":[{"name":"nvme0n1","children":[{"name":"nvme0n1p2","fstype":"crypto_LUKS"}]}]}"#,
        )
        .expect("parse");
        assert!(devices_have_luks(&devs));
        let plain =
            disks::parse_lsblk_json(r#"{"blockdevices":[{"name":"sda","fstype":"ext4"}]}"#).expect("parse plain");
        assert!(!devices_have_luks(&plain));
    }

    #[test]
    fn parses_dns_dropin_and_flatpak_permissions() {
        assert_eq!(parse_dns_dropin("DNS=1.1.1.1#cloudflare-dns.com\nDNSOverTLS=yes\n"), PrivateDnsMode::Cloudflare);
        assert_eq!(
            parse_dns_dropin("DNS=9.9.9.9#dns.quad9.net\nFallbackDNS=1.1.1.1#cloudflare-dns.com\n"),
            PrivateDnsMode::Quad9
        );
        assert_eq!(parse_dns_dropin("DNS=94.140.14.14#dns.adguard-dns.com\n"), PrivateDnsMode::AdGuard);
        assert_eq!(parse_dns_dropin(""), PrivateDnsMode::Auto);
        assert_eq!(parse_firewalld_default_zone("# comment\nDefaultZone=home\n").as_deref(), Some("home"));
        assert_eq!(parse_firewalld_default_zone("DefaultZone=public\n").as_deref(), Some("public"));

        assert!(valid_flatpak_app_id("org.mozilla.firefox"));
        assert!(!valid_flatpak_app_id("-evil"));
        assert!(!valid_flatpak_app_id("no_dots"));
        assert!(!valid_flatpak_app_id("../org.evil.App"));

        let list = parse_flatpak_list("org.mozilla.firefox\tFirefox\ncom.spotify.Client\tSpotify\n");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], ("org.mozilla.firefox".to_owned(), "Firefox".to_owned()));

        let perms = "[Context]\nshared=network;ipc;\nfilesystems=home;xdg-download;\ndevices=dri;all;\n";
        assert_eq!(parse_flatpak_permissions(perms), (true, true, true));
        let restricted = "[Context]\nshared=network;!network;\nfilesystems=home;!home;\ndevices=all;!all;\n";
        assert_eq!(parse_flatpak_permissions(restricted), (false, false, false));
    }
}
