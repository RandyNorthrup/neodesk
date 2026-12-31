// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged host security actions for `neodesk-helper` (`H133`):
//! - `firewall-enable` — enables and starts `firewalld.service` with default `public` zone
//! - `firewall-default-zone <public|home>` — sets default `firewalld` zone for new networks
//! - `dns-mode <auto|cloudflare|quad9|adguard>` — configures system-wide DNS-over-TLS (`systemd-resolved`)
//! - `sshd-toggle <on|off>` — enables or disables the OpenSSH server (`sshd.service`)

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::{Environment, HelperError, SYSTEMCTL};

const FIREWALL_CMD: &str = "/usr/bin/firewall-cmd";
const DNS_DROPIN_NAME: &str = "10-neodesk-dns.conf";
const NM_DNS_DROPIN_NAME: &str = "20-neodesk-dns.conf";
const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
const RESOLVED: &str = "systemd-resolved.service";
/// The line in that file which says to stop `systemd-resolved` when it isn't needed any more.
const RESOLVED_WAS_OFF: &str = "# systemd-resolved was off before.\n";

const FIREWALL_ZONES: &[&str] = &["public", "home"];
const DNS_MODES: &[&str] = &["auto", "cloudflare", "quad9", "adguard"];
const SSHD_MODES: &[&str] = &["on", "off"];
const FIREWALL_MODES: &[&str] = &["on", "off"];

fn dns_dropin_body(mode: &str) -> Option<&'static str> {
    match mode {
        "cloudflare" => Some(
            "# Managed by NeoDesk Settings -> Security & Privacy (Encrypted DNS: Cloudflare DoT).\n\
             [Resolve]\n\
             DNS=1.1.1.1#cloudflare-dns.com 1.0.0.1#cloudflare-dns.com 2606:4700:4700::1111#cloudflare-dns.com 2606:4700:4700::1001#cloudflare-dns.com\n\
             FallbackDNS=9.9.9.9#dns.quad9.net\n\
             DNSOverTLS=yes\n",
        ),
        "quad9" => Some(
            "# Managed by NeoDesk Settings -> Security & Privacy (Encrypted DNS: Quad9 DoT).\n\
             [Resolve]\n\
             DNS=9.9.9.9#dns.quad9.net 149.112.112.112#dns.quad9.net 2620:fe::fe#dns.quad9.net 2620:fe::9#dns.quad9.net\n\
             FallbackDNS=1.1.1.1#cloudflare-dns.com\n\
             DNSOverTLS=yes\n",
        ),
        "adguard" => Some(
            "# Managed by NeoDesk Settings -> Security & Privacy (Encrypted DNS: AdGuard DoT).\n\
             [Resolve]\n\
             DNS=94.140.14.14#dns.adguard-dns.com 94.140.15.15#dns.adguard-dns.com 2a10:50c0::ad1:ff#dns.adguard-dns.com 2a10:50c0::ad2:ff#dns.adguard-dns.com\n\
             FallbackDNS=9.9.9.9#dns.quad9.net\n\
             DNSOverTLS=yes\n",
        ),
        _ => None,
    }
}

/// Enable and start `firewalld.service` so incoming unsolicited connections are blocked by default.
pub(crate) fn firewall_enable(env: &mut Environment<'_>) -> Result<(), HelperError> {
    firewall_toggle("on", env)
}

/// Enable or disable the host firewall (`firewalld.service`).
pub(crate) fn firewall_toggle(mode: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !FIREWALL_MODES.contains(&mode) {
        return Err(HelperError::Refused(format!("firewall-toggle mode must be 'on' or 'off', got {mode:?}")));
    }
    let verb = if mode == "on" { "enable" } else { "disable" };
    let code = (env.run)(&[SYSTEMCTL, verb, "--now", "firewalld.service"]);
    if code != 0 {
        return Err(HelperError::Failed(format!("systemctl {verb} --now firewalld.service exited with status {code}")));
    }
    let state = if mode == "on" { "enabled and active" } else { "disabled" };
    let _ = writeln!(std::io::stdout(), "Host firewall (firewalld) {state}.");
    Ok(())
}

/// Set the default `firewalld` zone applied to newly connected networks (`public` or `home`).
pub(crate) fn firewall_default_zone(zone: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !FIREWALL_ZONES.contains(&zone) {
        return Err(HelperError::Refused(format!("firewall zone must be one of {FIREWALL_ZONES:?}, got {zone:?}")));
    }
    let arg = format!("--set-default-zone={zone}");
    let code = (env.run)(&[FIREWALL_CMD, &arg]);
    if code != 0 {
        return Err(HelperError::Failed(format!("firewall-cmd {arg} exited with status {code}")));
    }
    let _ = writeln!(std::io::stdout(), "Default firewall zone set to {zone}.");
    Ok(())
}

/// Write a configuration file for everyone to read, whole or not at all.
fn write_conf(folder: &Path, name: &str, body: &str) -> Result<(), HelperError> {
    fs::create_dir_all(folder)?;
    let path = folder.join(name);
    let tmp = path.with_extension("conf.neodesk-tmp");
    fs::write(&tmp, body)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Whether an encrypted DNS provider is chosen.
pub(crate) fn private_dns_is_on(env: &Environment<'_>) -> bool {
    env.resolved_dropin_dir.join(DNS_DROPIN_NAME).exists()
}

/// Run systemctl without its remarks about links it makes and units it should read again. The user sees them otherwise,
/// in front of the reason why something failed.
pub(crate) fn quiet_systemctl(env: &mut Environment<'_>, args: &[&str]) -> i32 {
    let command: Vec<&str> =
        std::iter::once(SYSTEMCTL).chain(args.iter().copied()).chain(["--quiet", "--no-warn"]).collect();
    (env.run)(&command)
}

/// Let systemd read its units again without waiting for it: that takes up to a second, and nothing that was started or
/// stopped before depends on it.
pub(crate) fn reload_units_later(env: &mut Environment<'_>) {
    let _ = (env.run)(&[SYSTEMD_RUN, "--quiet", "--no-block", "--collect", SYSTEMCTL, "daemon-reload"]);
}

/// Send every lookup through `systemd-resolved`, which encrypted DNS and the ad blocker need. The network's own DNS
/// servers stay in use.
pub(crate) fn use_resolved(env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !env.nm_conf_dir.join(NM_DNS_DROPIN_NAME).exists() {
        let ran_before = quiet_systemctl(env, &["is-enabled", RESOLVED]) == 0;
        let note = if ran_before { "" } else { RESOLVED_WAS_OFF };
        let body =
            format!("# Managed by NeoDesk Settings (encrypted DNS, ad blocker).\n{note}[main]\ndns=systemd-resolved\n");
        write_conf(&env.nm_conf_dir, NM_DNS_DROPIN_NAME, &body)?;
    }
    let code = quiet_systemctl(env, &["enable", "--now", "--no-reload", RESOLVED]);
    if code != 0 {
        return Err(HelperError::Failed(format!("systemd-resolved failed to start (exit {code})")));
    }
    let _ = quiet_systemctl(env, &["try-reload-or-restart", "NetworkManager.service"]);
    Ok(())
}

/// Let `NetworkManager` handle lookups again as before [`use_resolved`].
pub(crate) fn release_resolved(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let conf = env.nm_conf_dir.join(NM_DNS_DROPIN_NAME);
    let Ok(body) = fs::read_to_string(&conf) else { return Ok(()) };
    fs::remove_file(&conf)?;
    let _ = quiet_systemctl(env, &["try-reload-or-restart", "NetworkManager.service"]);
    if body.contains(RESOLVED_WAS_OFF) {
        // Its sockets would start it again at the next lookup.
        let _ = quiet_systemctl(env, &["stop", "systemd-resolved*.socket"]);
        let _ = quiet_systemctl(env, &["disable", "--now", "--no-reload", RESOLVED]);
    }
    Ok(())
}

/// Configure system-wide encrypted DNS-over-TLS (`cloudflare`, `quad9`, `adguard`) or restore `auto` DHCP DNS.
pub(crate) fn dns_mode(mode: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !DNS_MODES.contains(&mode) {
        return Err(HelperError::Refused(format!("DNS mode must be one of {DNS_MODES:?}, got {mode:?}")));
    }
    if let Some(body) = dns_dropin_body(mode) {
        write_conf(&env.resolved_dropin_dir, DNS_DROPIN_NAME, body)?;
        let used = use_resolved(env);
        if used.is_ok() {
            let _ = quiet_systemctl(env, &["restart", RESOLVED]);
        }
        reload_units_later(env);
        used?;
        let _ = writeln!(std::io::stdout(), "Encrypted Private DNS ({mode} DNS-over-TLS) enabled.");
    } else {
        if private_dns_is_on(env) {
            fs::remove_file(env.resolved_dropin_dir.join(DNS_DROPIN_NAME))?;
        }
        if !env.adblock_files.status().on {
            release_resolved(env)?;
        }
        let _ = quiet_systemctl(env, &["try-restart", RESOLVED]);
        reload_units_later(env);
        let _ = writeln!(std::io::stdout(), "DNS restored to automatic (network / DHCP default).");
    }
    Ok(())
}

/// Enable or disable the OpenSSH daemon (`sshd.service`).
pub(crate) fn sshd_toggle(mode: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !SSHD_MODES.contains(&mode) {
        return Err(HelperError::Refused(format!("sshd-toggle mode must be 'on' or 'off', got {mode:?}")));
    }
    let verb = if mode == "on" { "enable" } else { "disable" };
    let code = (env.run)(&[SYSTEMCTL, verb, "--now", "sshd.service"]);
    if code != 0 {
        return Err(HelperError::Failed(format!("systemctl {verb} --now sshd.service exited with status {code}")));
    }
    let state = if mode == "on" { "enabled" } else { "disabled" };
    let _ = writeln!(std::io::stdout(), "SSH server (sshd.service) {state}.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_mode_firewall_and_sshd_validate_inputs_and_write_dropins() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env_with_security(dir.path(), &mut run);

        // Hostile inputs refused without invoking system tools.
        assert_eq!(crate::run_with(&["dns-mode".into(), "evil;rm".into()], &mut env), crate::EXIT_REFUSED);
        assert_eq!(crate::run_with(&["firewall-default-zone".into(), "trusted".into()], &mut env), crate::EXIT_REFUSED);
        assert_eq!(crate::run_with(&["sshd-toggle".into(), "restart".into()], &mut env), crate::EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        // Enable Cloudflare DoT.
        assert_eq!(crate::run_with(&["dns-mode".into(), "cloudflare".into()], &mut env), crate::EXIT_OK);
        let dropin = fs::read_to_string(env.resolved_dropin_dir.join(DNS_DROPIN_NAME)).expect("dropin");
        assert!(dropin.contains("1.1.1.1#cloudflare-dns.com"));
        assert!(dropin.contains("DNSOverTLS=yes"));
        assert!(env.nm_conf_dir.join(NM_DNS_DROPIN_NAME).is_file());

        // Switch back to automatic removes drop-ins cleanly.
        assert_eq!(crate::run_with(&["dns-mode".into(), "auto".into()], &mut env), crate::EXIT_OK);
        assert!(!env.resolved_dropin_dir.join(DNS_DROPIN_NAME).exists());
        assert!(!env.nm_conf_dir.join(NM_DNS_DROPIN_NAME).exists());

        // Firewall enable + default zone + sshd toggle.
        assert_eq!(crate::run_with(&["firewall-enable".into()], &mut env), crate::EXIT_OK);
        assert_eq!(crate::run_with(&["firewall-toggle".into(), "off".into()], &mut env), crate::EXIT_OK);
        assert_eq!(crate::run_with(&["firewall-toggle".into(), "bad".into()], &mut env), crate::EXIT_REFUSED);
        assert_eq!(crate::run_with(&["firewall-default-zone".into(), "public".into()], &mut env), crate::EXIT_OK);
        assert_eq!(crate::run_with(&["sshd-toggle".into(), "off".into()], &mut env), crate::EXIT_OK);
        assert!(calls.borrow().iter().any(|c| c == &[FIREWALL_CMD, "--set-default-zone=public"]));
        assert!(calls.borrow().iter().any(|c| c == &[SYSTEMCTL, "disable", "--now", "sshd.service"]));
    }
}
