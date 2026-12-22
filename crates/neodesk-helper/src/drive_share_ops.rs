// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged Thunderbolt / USB-C Target Drive Sharing operations (`H178`).
//!
//! Runs strictly ephemeral `smbd` + optional `avahi-publish` + optional Thunderbolt peer IP/DHCP +
//! optional hardware USB-C `configfs` `usb_f_mass_storage` LUNs strictly while enabled, reading the
//! validated JSON request (including ephemeral one-time PIN) over stdin and tearing down every
//! process, firewall rule, UDC binding, and tmpfs file the instant `drive-share-stop` runs.

use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};

use neodesk_core::drive_share::{
    self, DEFAULT_SMB_PORT, DriveShareRequest, DriveShareStatus, ShareTransport, THUNDERBOLT_HOST_IP,
    THUNDERBOLT_PREFIX_LEN,
};

use crate::{Environment, HelperError, IP};

const SMBD: &str = "/usr/bin/smbd";
const SMBPASSWD: &str = "/usr/bin/smbpasswd";
const AVAHI_PUBLISH: &str = "/usr/bin/avahi-publish";
const DNSMASQ: &str = "/usr/bin/dnsmasq";
const FIREWALL_CMD: &str = "/usr/bin/firewall-cmd";
const MODPROBE: &str = "/usr/bin/modprobe";
const USB_GADGET_DIR: &str = "/sys/kernel/config/usb_gadget/neodesk-target";

fn read_stdin_payload(env: &mut Environment<'_>) -> Result<String, HelperError> {
    if let Some(preset) = env.pin_stdin.take() {
        return Ok(preset);
    }
    let mut buf = String::new();
    std::io::stdin().take(65_536).read_to_string(&mut buf)?;
    Ok(buf)
}

fn current_uid_from_proc() -> u32 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|num| num.parse::<u32>().ok())
        })
        .unwrap_or(0)
}

fn caller_uid(env: &Environment<'_>) -> u32 {
    if let Some(uid) = env.caller_uid_override {
        return uid;
    }
    std::env::var("PKEXEC_UID").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or_else(current_uid_from_proc)
}

fn verify_user_in_passwd(passwd_file: &Path, username: &str, expected_uid: u32) -> Result<(), HelperError> {
    let raw = fs::read_to_string(passwd_file)?;
    for line in raw.lines() {
        let cols: Vec<&str> = line.split(':').collect();
        if cols.len() >= 3
            && cols[0] == username
            && let Ok(uid) = cols[2].parse::<u32>()
            && uid >= 1000
            && (expected_uid == 0 || uid == expected_uid)
        {
            return Ok(());
        }
    }
    Err(HelperError::Refused(format!("unix_user {username:?} does not match an authorized human account")))
}

fn hostname_clean() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "neodesk".to_owned())
}

fn ipv4_addresses_for_iface(iface: &str) -> Vec<String> {
    let Ok(out) = Command::new(IP).args(["-4", "-o", "addr", "show", "dev", iface]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let inet = line.split_whitespace().skip_while(|t| *t != "inet").nth(1)?;
            Some(inet.split('/').next()?.to_owned())
        })
        .collect()
}

fn is_pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).is_dir()
}

fn pgid_has_processes(pgid: u32) -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return is_pid_alive(pgid);
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else { continue };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else { continue };
        // Format: "<pid> (<comm>) <state> <ppid> <pgrp> ..." — split on the LAST ')' because comm can contain ')'.
        let Some((_, rest)) = stat.rsplit_once(')') else { continue };
        let mut fields = rest.split_whitespace();
        // fields: 0=state, 1=ppid, 2=pgrp
        if let Some(pgrp) = fields.nth(2).and_then(|s| s.parse::<u32>().ok())
            && pgrp == pgid
        {
            return true;
        }
    }
    false
}

fn self_pgid() -> u32 {
    fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| s.rsplit_once(')').and_then(|(_, r)| r.split_whitespace().nth(2)?.parse::<u32>().ok()))
        .unwrap_or(0)
}

fn terminate_pid(pid: u32) {
    if pid <= 1 {
        return;
    }
    // Every Target Drive Share daemon (`smbd`, `avahi-publish`, `dnsmasq`) is spawned in its own
    // isolated process group (`.process_group(0)` so PGID == PID). Signal the entire process group
    // (`-{pid}`) so helper children such as `samba-dcerpcd`, `rpcd_classic`, and `rpcd_winreg`
    // are torn down cleanly with zero leaked background daemons.
    let signal_group = pid != self_pgid() && pgid_has_processes(pid);
    let target_alive = || if signal_group { pgid_has_processes(pid) } else { is_pid_alive(pid) };
    if !target_alive() {
        return;
    }
    let pid_str = pid.to_string();
    let group_arg = format!("-{pid}");
    if signal_group {
        let _ = Command::new("/usr/bin/kill").args(["-TERM", "--", &group_arg]).stderr(Stdio::null()).status();
    } else if is_pid_alive(pid) {
        let _ = Command::new("/usr/bin/kill").args(["-TERM", &pid_str]).stderr(Stdio::null()).status();
    }
    for _ in 0..20 {
        if !target_alive() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    if signal_group {
        let _ = Command::new("/usr/bin/kill").args(["-KILL", "--", &group_arg]).stderr(Stdio::null()).status();
    } else if is_pid_alive(pid) {
        let _ = Command::new("/usr/bin/kill").args(["-KILL", &pid_str]).stderr(Stdio::null()).status();
    }
}

fn teardown_usb_gadget(gadget_root: &Path) {
    if !gadget_root.exists() {
        return;
    }
    let _ = fs::write(gadget_root.join("UDC"), "\n");
    let _ = fs::remove_file(gadget_root.join("configs/c.1/mass_storage.0"));
    let _ = fs::remove_dir(gadget_root.join("configs/c.1/strings/0x409"));
    let _ = fs::remove_dir(gadget_root.join("configs/c.1"));
    let _ = fs::remove_dir(gadget_root.join("functions/mass_storage.0"));
    let _ = fs::remove_dir(gadget_root.join("strings/0x409"));
    let _ = fs::remove_dir(gadget_root);
}

fn setup_usb_gadget(block_dev: &str, udc_name: &str, gadget_root: &Path) -> Result<(), HelperError> {
    if !block_dev.starts_with("/dev/") || block_dev.contains("..") {
        return Err(HelperError::Refused(format!("invalid gadget block device {block_dev:?}")));
    }
    fs::create_dir_all(gadget_root.join("strings/0x409"))?;
    fs::create_dir_all(gadget_root.join("configs/c.1/strings/0x409"))?;
    fs::create_dir_all(gadget_root.join("functions/mass_storage.0/lun.0"))?;
    fs::write(gadget_root.join("idVendor"), "0x1d6b\n")?;
    fs::write(gadget_root.join("idProduct"), "0x0104\n")?;
    fs::write(gadget_root.join("bcdDevice"), "0x0100\n")?;
    fs::write(gadget_root.join("bcdUSB"), "0x0200\n")?;
    fs::write(gadget_root.join("strings/0x409/manufacturer"), "NeoDesk OS\n")?;
    fs::write(gadget_root.join("strings/0x409/product"), "NeoDesk Target Drive\n")?;
    fs::write(gadget_root.join("configs/c.1/strings/0x409/configuration"), "Target Mass Storage\n")?;
    fs::write(gadget_root.join("functions/mass_storage.0/lun.0/removable"), "1\n")?;
    fs::write(gadget_root.join("functions/mass_storage.0/lun.0/ro"), "0\n")?;
    fs::write(gadget_root.join("functions/mass_storage.0/lun.0/file"), format!("{block_dev}\n"))?;
    let link = gadget_root.join("configs/c.1/mass_storage.0");
    if !link.exists() {
        std::os::unix::fs::symlink(gadget_root.join("functions/mass_storage.0"), &link)?;
    }
    fs::write(gadget_root.join("UDC"), format!("{udc_name}\n"))?;
    Ok(())
}

/// Start ephemeral Target Drive Sharing (`drive-share-start`), reading validated JSON request from stdin.
#[allow(clippy::too_many_lines)] // sequential lifecycle setup with clean rollback on failure
pub(crate) fn drive_share_start(env: &mut Environment<'_>) -> Result<DriveShareStatus, HelperError> {
    let raw = read_stdin_payload(env)?;
    let mut req = DriveShareRequest::from_json(raw.trim()).map_err(HelperError::Refused)?;

    let uid = caller_uid(env);
    verify_user_in_passwd(&env.passwd_file, &req.unix_user, uid)?;

    // Canonicalize and validate every share path.
    for share in &mut req.shares {
        if !drive_share::is_valid_share_name(&share.name) {
            return Err(HelperError::Refused(format!("invalid share name {:?}", share.name)));
        }
        let path = Path::new(&share.path);
        if !path.is_absolute() || share.path.contains("..") || !path.is_dir() {
            return Err(HelperError::Refused(format!("share path must be an existing directory: {:?}", share.path)));
        }
        let canon = fs::canonicalize(path)?;
        share.path = canon.display().to_string();
    }

    // Validate requested interfaces exist in sys_net (or `lo`).
    if req.interfaces.is_empty() {
        return Err(HelperError::Refused("no network interfaces supplied".to_owned()));
    }
    for iface in &req.interfaces {
        if !drive_share::is_valid_interface(iface) {
            return Err(HelperError::Refused(format!("invalid interface {iface:?}")));
        }
        if iface != "lo" && !env.sys_net.join(iface).exists() {
            return Err(HelperError::Refused(format!("interface {iface:?} does not exist")));
        }
    }

    // Clean any prior ephemeral session before starting fresh.
    let _ = drive_share_stop(env);

    // Load thunderbolt_net module when Thunderbolt transport is requested (non-fatal if built-in/absent).
    if matches!(req.transport, ShareTransport::ThunderboltOnly | ShareTransport::ThunderboltAndLan) {
        let _ = (env.run)(&[MODPROBE, "thunderbolt_net"]);
    }

    let rt = env.drive_share_root.clone();
    for sub in ["private", "locks", "state", "cache", "pid", "ncalrpc", "logs"] {
        let dir = rt.join(sub);
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    fs::set_permissions(&rt, fs::Permissions::from_mode(0o755))?;

    let host = hostname_clean();
    let conf_text = drive_share::render_ephemeral_smb_conf(&req, &rt, &host).map_err(HelperError::Refused)?;
    let smb_conf = rt.join("smb.conf");
    fs::write(&smb_conf, &conf_text)?;
    fs::set_permissions(&smb_conf, fs::Permissions::from_mode(0o600))?;

    let mut addresses = Vec::new();
    let mut dnsmasq_pid = None;
    for iface in &req.interfaces {
        if iface == "lo" {
            if !addresses.iter().any(|a| a == "127.0.0.1") {
                addresses.push("127.0.0.1".to_owned());
            }
            continue;
        }
        let mut ips = ipv4_addresses_for_iface(iface);
        let enslaved_to_bridge = env.sys_net.join(iface).join("master").exists();
        if iface.starts_with("thunderbolt") && !enslaved_to_bridge {
            // Tune standalone Thunderbolt peer-to-peer links to 65 KB jumbo frames (2.2x faster SMB3).
            let _ = (env.run)(&[IP, "link", "set", "dev", iface, "mtu", "65520"]);
        }
        if ips.is_empty() && iface.starts_with("thunderbolt") && !enslaved_to_bridge {
            let cidr = format!("{THUNDERBOLT_HOST_IP}/{THUNDERBOLT_PREFIX_LEN}");
            let _ = (env.run)(&[IP, "link", "set", "dev", iface, "up"]);
            let _ = (env.run)(&[IP, "addr", "replace", &cidr, "dev", iface]);
            ips.push(THUNDERBOLT_HOST_IP.to_owned());
            if !env.use_mock_stdin_exec && Path::new(DNSMASQ).is_file() {
                let dhcp_pidfile = rt.join("dnsmasq.pid");
                let dhcp_lease = rt.join("dnsmasq.leases");
                let child = Command::new(DNSMASQ)
                    .args([
                        "--no-daemon",
                        "--port=0",
                        "--bind-interfaces",
                        &format!("--interface={iface}"),
                        "--dhcp-range=10.99.42.10,10.99.42.200,255.255.255.0,12h",
                        &format!("--dhcp-leasefile={}", dhcp_lease.display()),
                        &format!("--pid-file={}", dhcp_pidfile.display()),
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0)
                    .spawn();
                if let Ok(c) = child {
                    dnsmasq_pid = Some(c.id());
                }
            }
        }
        for ip in ips {
            if !addresses.contains(&ip) {
                addresses.push(ip);
            }
        }
    }

    let mut avahi_pid = None;

    let smbd_pid = if env.use_mock_stdin_exec {
        let smb_conf_str = smb_conf.display().to_string();
        let rc = (env.run)(&[SMBPASSWD, "-a", "-s", "-c", &smb_conf_str, &req.unix_user]);
        if rc != 0 {
            return Err(HelperError::Failed(format!("smbpasswd exited with {rc}")));
        }
        let rc2 = (env.run)(&[SMBD, "--configfile", &smb_conf_str, "--daemon"]);
        if rc2 != 0 {
            return Err(HelperError::Failed(format!("smbd exited with {rc2}")));
        }
        Some(42_420)
    } else {
        if !Path::new(SMBD).is_file() || !Path::new(SMBPASSWD).is_file() {
            return Err(HelperError::Failed(
                "Samba (`smbd` / `smbpasswd`) is not installed; install `samba` first".to_owned(),
            ));
        }
        // Register ephemeral one-time PIN in isolated tmpfs passdb.tdb (never touches /etc/samba).
        let mut pw_child = Command::new(SMBPASSWD)
            .args(["-a", "-s", "-c"])
            .arg(&smb_conf)
            .arg(&req.unix_user)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = pw_child.stdin.take() {
            writeln!(stdin, "{}", req.pin)?;
            writeln!(stdin, "{}", req.pin)?;
        }
        let pw_out = pw_child.wait_with_output()?;
        if !pw_out.status.success() {
            let msg = String::from_utf8_lossy(&pw_out.stderr);
            let _ = fs::remove_dir_all(&rt);
            return Err(HelperError::Failed(format!("smbpasswd failed: {}", msg.trim())));
        }

        // Open temporary (non-permanent!) runtime firewalld rule only when sharing beyond loopback.
        if req.interfaces.iter().any(|i| i != "lo")
            && Path::new(FIREWALL_CMD).is_file()
            && Command::new("/usr/bin/systemctl")
                .args(["is-active", "--quiet", "firewalld"])
                .status()
                .is_ok_and(|s| s.success())
        {
            let port_spec = format!("{}/tcp", req.port);
            let _ = (env.run)(&[FIREWALL_CMD, "--add-port", &port_spec]);
        }

        // Launch isolated ephemeral smbd in its own process group (`.process_group(0)`) so
        // Samba's SIGTERM shutdown (`kill(0, SIGTERM)`) only signals its own worker children and
        // never terminates the caller's process group (e.g. `neodesk-settings` or an SSH session).
        let child = Command::new(SMBD)
            .args(["--foreground", "--no-process-group", "--configfile"])
            .arg(&smb_conf)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_millis(250));
        if !is_pid_alive(pid) {
            let log_tail = fs::read_to_string(rt.join("logs/smbd.log")).unwrap_or_default();
            let _ = fs::remove_dir_all(&rt);
            return Err(HelperError::Failed(format!("smbd exited immediately: {}", log_tail.trim())));
        }

        // Publish Bonjour/mDNS `_smb._tcp` so macOS Finder & iOS/iPadOS Files discover NeoDesk natively.
        if req.advertise_mdns && req.interfaces.iter().any(|i| i != "lo") && Path::new(AVAHI_PUBLISH).is_file() {
            let svc_name = format!("{host} (NeoDesk Drive)");
            let port_str = req.port.to_string();
            if let Ok(pub_child) = Command::new(AVAHI_PUBLISH)
                .args(["-s", &svc_name, "_smb._tcp", &port_str])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
            {
                avahi_pid = Some(pub_child.id());
            }
        }
        Some(pid)
    };

    // Optional hardware USB-C Direct Block Mass Storage UDC gadget.
    let mut gadget_udc = None;
    if let Some(block_dev) = &req.gadget_block_device
        && !env.use_mock_stdin_exec
        && let Ok(mut udcs) = fs::read_dir("/sys/class/udc")
        && let Some(Ok(first)) = udcs.next()
    {
        let udc_name = first.file_name().to_string_lossy().into_owned();
        let _ = (env.run)(&[MODPROBE, "libcomposite"]);
        let _ = (env.run)(&[MODPROBE, "usb_f_mass_storage"]);
        if setup_usb_gadget(block_dev, &udc_name, Path::new(USB_GADGET_DIR)).is_ok() {
            gadget_udc = Some(udc_name);
        }
    }

    let status = DriveShareStatus {
        active: true,
        hostname: host,
        addresses,
        port: req.port,
        interfaces: req.interfaces,
        shares: req.shares.into_iter().map(|s| s.name).collect(),
        smbd_pid,
        avahi_pid,
        dnsmasq_pid,
        gadget_udc,
    };
    let state_json = status.to_json().map_err(HelperError::Failed)?;
    let state_path = rt.join("state.json");
    fs::write(&state_path, &state_json)?;
    fs::set_permissions(&state_path, fs::Permissions::from_mode(0o644))?;
    Ok(status)
}

/// Immediately tear down every Target Drive Share daemon, firewall rule, UDC binding, and tmpfs credential.
pub(crate) fn drive_share_stop(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let rt = &env.drive_share_root;
    let state_path = rt.join("state.json");
    if let Ok(raw) = fs::read_to_string(&state_path)
        && let Ok(status) = DriveShareStatus::from_json(&raw)
        && !env.use_mock_stdin_exec
    {
        if let Some(pid) = status.avahi_pid {
            terminate_pid(pid);
        }
        if let Some(pid) = status.dnsmasq_pid {
            terminate_pid(pid);
        }
        if let Some(pid) = status.smbd_pid {
            terminate_pid(pid);
        }
        if status.gadget_udc.is_some() {
            teardown_usb_gadget(Path::new(USB_GADGET_DIR));
        }
        if status.interfaces.iter().any(|i| i != "lo")
            && Path::new(FIREWALL_CMD).is_file()
            && Command::new("/usr/bin/systemctl")
                .args(["is-active", "--quiet", "firewalld"])
                .status()
                .is_ok_and(|s| s.success())
        {
            let port = if status.port == 0 { DEFAULT_SMB_PORT } else { status.port };
            let port_spec = format!("{port}/tcp");
            let _ = (env.run)(&[FIREWALL_CMD, "--remove-port", &port_spec]);
        }
    }
    if rt.exists() {
        fs::remove_dir_all(rt)?;
    }
    Ok(())
}

/// Read live Target Drive Share status (pruning stale state if `smbd` exited).
pub(crate) fn drive_share_status(env: &Environment<'_>) -> DriveShareStatus {
    let state_path = env.drive_share_root.join("state.json");
    let Ok(raw) = fs::read_to_string(&state_path) else {
        return DriveShareStatus::default();
    };
    let Ok(mut status) = DriveShareStatus::from_json(&raw) else {
        return DriveShareStatus::default();
    };
    if !env.use_mock_stdin_exec
        && let Some(pid) = status.smbd_pid
        && !is_pid_alive(pid)
    {
        status.active = false;
        return DriveShareStatus::default();
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EXIT_OK, EXIT_REFUSED, run_with};
    use neodesk_core::drive_share::ShareSpec;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn drive_share_validates_user_paths_generates_isolated_conf_and_tears_down_completely() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env(dir.path(), &mut run);
        let home = dir.path().join("home/randy");
        fs::create_dir_all(&home).expect("mkdir home");
        fs::write(
            &env.passwd_file,
            format!("root:x:0:0:root:/root:/bin/bash\nrandy:x:1000:1000:Randy:{}:/bin/bash\n", home.display()),
        )
        .expect("passwd");
        env.caller_uid_override = Some(1000);

        // Reject root or mismatched user or path traversal.
        let bad_req = DriveShareRequest {
            unix_user: "root".to_owned(),
            pin: "ABCD2345".to_owned(),
            interfaces: vec!["lo".to_owned()],
            transport: ShareTransport::LoopbackOnly,
            port: 4445,
            advertise_mdns: false,
            gadget_block_device: None,
            shares: vec![ShareSpec { name: "Home".to_owned(), path: home.display().to_string(), writable: true }],
        };
        env.pin_stdin = Some(bad_req.to_json().expect("json"));
        assert_eq!(run_with(&words(&["drive-share-start"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        // Valid loopback start writes isolated smb.conf + state.json without leaking PIN!
        let good_req = DriveShareRequest {
            unix_user: "randy".to_owned(),
            pin: "X7K9P2M4".to_owned(),
            interfaces: vec!["lo".to_owned()],
            transport: ShareTransport::LoopbackOnly,
            port: 4445,
            advertise_mdns: false,
            gadget_block_device: None,
            shares: vec![ShareSpec { name: "Home".to_owned(), path: home.display().to_string(), writable: true }],
        };
        env.pin_stdin = Some(good_req.to_json().expect("json"));
        assert_eq!(run_with(&words(&["drive-share-start"]), &mut env), EXIT_OK);
        assert!(env.drive_share_root.join("smb.conf").is_file());
        let state_raw = fs::read_to_string(env.drive_share_root.join("state.json")).expect("state");
        assert!(state_raw.contains("\"active\": true"));
        assert!(!state_raw.contains("X7K9P2M4"), "state.json must NEVER leak ephemeral session PIN");

        // Stop deletes entire runtime directory cleanly.
        assert_eq!(run_with(&words(&["drive-share-stop"]), &mut env), EXIT_OK);
        assert!(!env.drive_share_root.exists());
    }
}
