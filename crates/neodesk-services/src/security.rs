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
const UFW: &str = "/usr/bin/ufw";
const NFT: &str = "/usr/bin/nft";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const EFI_VAR_HEADER_LEN: usize = 4;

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
}
